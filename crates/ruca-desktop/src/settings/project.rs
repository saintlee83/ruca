//! Saves a project's settings page. The other pages save each change at once; this one waits
//! for Save, or for being left, as its fields are checked together.
use crate::{Desktop, Page, Project, egui, job::Job, sidebar::ProjectPage, state::Settings};
use std::{
    io,
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;

/// The name, the base, the formatter's fields and the presets.
pub(crate) type Fields = (String, String, [String; 3], Vec<(String, String)>);

impl ProjectPage {
    pub(crate) fn fields(&self) -> Fields {
        let f = &self.formatter;
        (
            self.name.clone(),
            self.base.clone(),
            [&f.program, &f.arguments, &f.include].map(String::clone),
            self.presets.clone(),
        )
    }

    fn changed(&self, settings: &Settings) -> bool {
        self.saved.as_ref().is_some_and(|s| *s != self.fields())
            || self.setup.dirty
            || self.icon.changed(settings, &self.project)
    }
}

/// A save that runs off the UI thread.
pub(crate) struct Saving {
    project: Project,
    /// What it saves, and whether that chooses the formatter.
    fields: Fields,
    chosen: bool,
    /// The page, when it was left meanwhile.
    page: Option<ProjectPage>,
    job: Job<()>,
}

impl Saving {
    pub(super) fn of(&self, project: &Project) -> bool {
        self.project.path == project.path
    }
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
        let Some(page) = self.settings_project.take() else {
            return;
        };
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

    /// Checks what is on the page and starts to save it.
    pub(super) fn save_project_page(
        &mut self,
        ctx: &egui::Context,
        page: &mut ProjectPage,
        asked: bool,
    ) -> io::Result<()> {
        page.icon.validate()?;
        page.setup.validate()?;
        let fields = page.fields();
        // Only Save itself, or another command typed, trusts a program that changed on disk.
        let edited = |saved: &Fields| saved.2 != fields.2;
        let chosen = asked || page.saved.as_ref().is_none_or(edited);
        page.setup.apply(&mut self.settings, &page.project);
        page.icon.apply(&mut self.settings, &page.project);
        let formatter = chosen.then(|| page.formatter.clone());
        let (store, project) = (self.store.clone(), page.project.clone());
        let (of, (name, base, _, presets)) = (project.clone(), fields.clone());
        self.saving_projects.push(Saving {
            project,
            fields,
            chosen,
            page: None,
            job: Job::start(ctx, move || {
                Self::save_project(
                    &store,
                    &of,
                    &name,
                    base.trim(),
                    formatter.as_ref(),
                    &presets,
                )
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

    fn finish_project_save(&mut self, ctx: &egui::Context, saving: Saving, result: io::Result<()>) {
        let path = &saving.project.path;
        if !self.projects.iter().any(|p| p.path == *path) {
            return;
        }
        let mut left = saving.page;
        if let Err(e) = result {
            match left {
                Some(page) => self.keep_refused(page, &e),
                None => self.error = Some(e.to_string()),
            }
            return;
        }
        // Not a refresh, which opens the workspace again and asks about unsaved files.
        let name = saving.fields.0.trim();
        let known = self.project.iter_mut().chain(&mut self.projects);
        for known in known.filter(|p| p.path == *path && name != saving.project.name) {
            known.name = name.to_owned();
        }
        self.listings_stale = true;
        let open = self.settings_project.as_mut();
        if let Some(page) = left.as_mut().or(open.filter(|p| p.project.path == *path)) {
            page.formatter.changed &= !saving.chosen;
            page.project.name = name.to_owned();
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
