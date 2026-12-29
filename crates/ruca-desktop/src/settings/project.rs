//! Saves a project's settings page. The other pages save each change at once; this one waits
//! for Save, or for being left, as its fields are checked together.
use crate::{
    Desktop, Page, Project, Store, egui,
    job::Job,
    sidebar::{AfterSave, FormatterFields, ProjectPage, marks},
    state::Settings,
};
use ruca_workspace::formatter::Formatter;
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;

/// The name, the base, the formatter's fields, the presets and the worktree location.
pub(crate) type Fields = (String, String, [String; 3], Vec<(String, String)>, String);

/// Whether the formatter's program is still the one that was chosen, found out on a worker while
/// its page is open: the program can be large.
#[derive(Default)]
pub(crate) struct Check {
    chosen: Option<Formatter>,
    job: Option<Job<bool>>,
    /// When the page began to say that the program changed.
    pub(super) told: Option<f64>,
}

/// What the refusal of a program that changed says, by which the page knows it too.
const REPLACED: &str =
    "The formatter's program is not the one that was chosen. Press Save to choose it as it is now.";

impl Check {
    pub(crate) fn of(chosen: Option<Formatter>) -> Self {
        Self {
            chosen,
            ..Self::default()
        }
    }

    pub(crate) fn pending(&self) -> bool {
        self.chosen.is_some() || self.job.is_some()
    }

    /// Notes in `changed` what was found.
    pub(super) fn poll(&mut self, ctx: &egui::Context, changed: &mut bool) {
        if let Some(chosen) = self.chosen.take() {
            self.job = Some(Job::start(ctx, move || {
                let now = std::fs::File::open(&chosen.program).and_then(|f| Formatter::hash(&f));
                Ok(now.ok().as_ref() != Some(&chosen.sha256))
            }));
        }
        if let Some(found) = self.job.as_ref().and_then(Job::poll) {
            self.job = None;
            *changed = found.unwrap_or(true);
        }
    }
}

impl ProjectPage {
    pub(crate) fn fields(&self) -> Fields {
        let f = &self.formatter;
        (
            self.name.clone(),
            self.base.clone(),
            [&f.program, &f.arguments, &f.include].map(String::clone),
            self.presets.clone(),
            self.location.clone(),
        )
    }

    fn changed(&self, settings: &Settings) -> bool {
        self.saved.as_ref().is_some_and(|s| *s != self.fields())
            || self.setup.dirty
            || self.own.dirty()
            || self.icon.changed(settings, &self.project)
    }
}

/// A save that runs off the UI thread.
pub(crate) struct Saving {
    project: Project,
    /// What it saves, and whether that chooses the formatter.
    fields: Fields,
    chosen: bool,
    /// Set in the window once the rest is saved.
    setup: super::setup::Editor,
    own: super::rules::Editor,
    icon: marks::Editor,
    /// The page, when it was left meanwhile.
    page: Option<ProjectPage>,
    job: Job<()>,
}

impl Saving {
    pub(super) fn of(&self, project: &Project) -> bool {
        self.project.path == project.path
    }
}

/// The formatter to store, its program read once: what is compared here is what is stored.
/// Unless `trusted`, a program chosen `before` must still be the one that was chosen.
fn chosen_formatter(
    store: &Store,
    project: &Project,
    fields: &FormatterFields,
    trusted: bool,
    before: Option<&str>,
) -> io::Result<Option<Formatter>> {
    let chosen = fields.chosen()?;
    if !trusted && let Some(now) = &chosen {
        // The same words can mean another program by now.
        let stored = store.formatter(&project.path)?;
        let same = |f: &Formatter| (&f.program, &f.sha256) == (&now.program, &now.sha256);
        let typed = fields.program.trim();
        let kept = before.is_some_and(|before| before.trim() == typed)
            || stored
                .as_ref()
                .is_some_and(|f| f.program == Path::new(typed));
        if kept && !stored.as_ref().is_some_and(same) {
            return Err(io::Error::other(REPLACED));
        }
    }
    Ok(chosen)
}

impl Desktop {
    pub(crate) fn open_project_page(&mut self, ctx: &egui::Context, project: Project) {
        let shown = self.settings_project.as_ref();
        if shown.is_some_and(|page| page.project.path == project.path) {
            return;
        }
        self.leave_project_page(ctx);
        let mut saving = self.saving_projects.iter_mut();
        let left = saving.find_map(|s| s.page.take_if(|p| p.project.path == project.path));
        let kept = &mut self.unsaved_projects;
        let page = left.or_else(|| {
            let at = kept.iter().position(|p| p.project.path == project.path)?;
            Some(kept.remove(at))
        });
        self.settings_project = Some(page.unwrap_or_else(|| self.project_page(project)));
    }

    /// Saves what was changed on the page and closes it. What is refused comes back with it.
    pub(crate) fn leave_project_page(&mut self, ctx: &egui::Context) {
        let Some(mut page) = self.settings_project.take() else {
            return;
        };
        // Nobody would hear of a branch that could not be saved, and quitting waits for this one.
        if let Some(base) = page.base_picker.left() {
            let saved = move |_: &Store| base.settle(Duration::MAX).transpose().map(drop);
            self.save_change(AfterSave::Base(page.project.path.clone()), saved);
        }
        let mut saving = self.saving_projects.iter_mut();
        match saving.find(|s| s.of(&page.project)) {
            // Its end tells what is left to save.
            Some(saving) => saving.page = Some(page),
            None => self.save_left_page(ctx, page),
        }
    }

    fn save_left_page(&mut self, ctx: &egui::Context, mut page: ProjectPage) {
        let there = self.projects.iter().any(|p| p.path == page.project.path);
        if !there || !page.changed(&self.settings) {
            return;
        }
        match self.save_project_page(ctx, &mut page, false) {
            Ok(()) => {
                if let Some(saving) = self.saving_projects.last_mut() {
                    saving.page = Some(page);
                }
            }
            Err(e) => self.keep_refused(page, &e),
        }
    }

    /// The branch that new worktrees start from is another one now, also on a page that shows it.
    pub(crate) fn base_saved(&mut self, project: &Path) {
        let Ok(settings) = self.store.repo_settings(project) else {
            return;
        };
        let base = settings.base_ref.unwrap_or_default();
        let left = (self.saving_projects.iter_mut()).filter_map(|s| s.page.as_mut());
        let pages = self.settings_project.iter_mut().chain(left);
        let pages = pages.chain(&mut self.unsaved_projects);
        for page in pages.filter(|page| page.project.path == project) {
            page.base.clone_from(&base);
            if let Some(saved) = &mut page.saved {
                saved.1.clone_from(&base);
            }
        }
    }

    fn keep_refused(&mut self, page: ProjectPage, e: &io::Error) {
        self.error = Some(format!(
            "The settings of {} were not saved. Open them again to correct this: {e}",
            page.project.name
        ));
        self.unsaved_projects.push(page);
    }

    /// However the settings page was left.
    pub(super) fn close_left_project(&mut self, ctx: &egui::Context) {
        if self.page != Page::Settings {
            self.leave_project_page(ctx);
        }
    }

    /// Checks what is on the page and starts to save it. A program that changed on disk is
    /// `trusted` only by Save itself, on a page that had said so before it was pressed, or when
    /// another command was typed.
    pub(super) fn save_project_page(
        &mut self,
        ctx: &egui::Context,
        page: &mut ProjectPage,
        trusted: bool,
    ) -> io::Result<()> {
        page.icon.validate()?;
        page.setup.validate()?;
        page.own.validate()?;
        let fields = page.fields();
        let edited = |saved: &Fields| saved.2 != fields.2;
        let chosen = trusted || page.saved.as_ref().is_none_or(edited);
        let formatter = chosen.then(|| page.formatter.clone());
        let before = page.saved.as_ref().map(|saved| saved.2[0].clone());
        let (store, project) = (self.store.clone(), page.project.clone());
        let (of, (name, base, _, presets, location)) = (project.clone(), fields.clone());
        // Another window or the CLI can have chosen a folder since the page was opened.
        let moved = page.saved.as_ref().is_none_or(|saved| saved.4 != location);
        let location = moved.then_some(location);
        // The base too, and it is saved by itself when it is chosen here.
        let based = page.saved.as_ref().is_none_or(|saved| saved.1 != base);
        let base = based.then(|| base.trim().to_owned());
        let own = page.own.submit();
        let stored = own.clone();
        self.saving_projects.push(Saving {
            project,
            fields,
            chosen,
            setup: page.setup.submit(),
            own,
            icon: page.icon.submit(),
            page: None,
            job: Job::start(ctx, move || {
                let formatter = formatter
                    .map(|fields| {
                        chosen_formatter(&store, &of, &fields, trusted, before.as_deref())
                    })
                    .transpose()?;
                let location = location.as_deref();
                Self::save_project(
                    &store,
                    &of,
                    &name,
                    base.as_deref(),
                    formatter,
                    &presets,
                    location,
                )?;
                stored.save(&store, &of.path)
            }),
        });
        Ok(())
    }

    pub(super) fn poll_project_saves(&mut self, ctx: &egui::Context) {
        let mut at = 0;
        while let Some(saving) = self.saving_projects.get(at) {
            if let Some(result) = saving.job.poll() {
                let saving = self.saving_projects.remove(at);
                self.finish_project_save(ctx, saving, result);
            } else {
                at += 1;
            }
        }
    }

    fn finish_project_save(
        &mut self,
        ctx: &egui::Context,
        mut saving: Saving,
        result: io::Result<()>,
    ) {
        let path = &saving.project.path;
        if !self.projects.iter().any(|p| p.path == *path) {
            return;
        }
        let mut left = saving.page;
        let open = self.settings_project.as_mut();
        let shown = left.as_mut().or(open.filter(|p| p.project.path == *path));
        if let Err(e) = result {
            if let Some(page) = shown {
                page.setup.dirty |= saving.setup.dirty;
                page.own.take_back(&saving.own);
                page.formatter.changed |= e.to_string() == REPLACED;
            }
            match left {
                Some(page) => self.keep_refused(page, &e),
                None => self.error = Some(e.to_string()),
            }
            return;
        }
        saving.setup.apply(&mut self.settings, &saving.project);
        saving.own.apply(&mut self.settings, &saving.project);
        saving.icon.apply(&mut self.settings, &saving.project);
        // Not a refresh, which opens the workspace again and asks about unsaved files.
        let name = saving.fields.0.trim();
        let known = self.project.iter_mut().chain(&mut self.projects);
        for known in known.filter(|p| p.path == *path && name != saving.project.name) {
            known.name = name.to_owned();
        }
        self.listings_stale = true;
        if let Some(page) = shown {
            if saving.chosen {
                page.formatter.changed = false;
                page.check = Check::default();
            }
            page.project.name = name.to_owned();
            // The base is saved by itself, and can be another one since.
            saving.fields.1.clone_from(&page.base);
            page.saved = Some(saving.fields);
        }
        // Edited further before it was left.
        if let Some(page) = left {
            self.save_left_page(ctx, page);
        }
    }

    /// Before Ruca quits, for a while: nothing polls the saves any more.
    pub(crate) fn finish_project_saves(&mut self) {
        let ctx = egui::Context::default();
        self.leave_project_page(&ctx);
        let until = Instant::now() + Duration::from_secs(10);
        while !self.saving_projects.is_empty() && Instant::now() < until {
            self.poll_project_saves(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
