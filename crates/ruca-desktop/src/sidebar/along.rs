//! What a deletion takes along besides the worktree: the project's archive script, which runs in
//! it first, and its merged branch, which goes once the worktree is gone. Each only when the
//! dialog that shows it was confirmed with its box ticked.
use super::*;
use crate::{state::Settings, toast};
use ruca_sessions::chat::archive_script::{self, Failed};
use ruca_workspace::lineage::{branch::MergedBranch, force::ForcePlan};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};

const KEPT: &str = "worktree-branch-kept";

/// The archive script of a project as a dialog shows it.
pub(crate) struct Script {
    text: String,
    source: &'static str,
    /// Ticked by the user, now or by Always trust for this very script.
    pub run: bool,
    trust: bool,
}

/// What the settings hold about the project's archive script.
pub(crate) struct Known {
    /// It runs instead of the one in the repository.
    local: Option<String>,
    /// The script the user trusts for the project's deletions.
    trusted: Option<String>,
}

impl Known {
    pub fn of(settings: &Settings, project: &Project) -> Self {
        let key = project.path.to_string_lossy();
        Self {
            local: settings.local_archive.get(key.as_ref()).cloned(),
            trusted: settings.archive_scripts.get(key.as_ref()).cloned(),
        }
    }
}

impl Script {
    /// Off the UI thread. An error says why the project's scripts cannot be read.
    pub fn read(
        store: &crate::Store,
        project: &Project,
        known: &Known,
    ) -> Result<Option<Self>, String> {
        let script = match &known.local {
            Some(local) => Some((local.clone(), "local settings")),
            None => store
                .repo_hooks(project, None)
                .map_err(|e| format!("The archive script could not be read and does not run: {e}"))?
                .archive
                .map(|script| (script.content, script.source)),
        };
        Ok(script.map(|(text, source)| {
            let trust = cfg!(unix) && known.trusted.as_ref() == Some(&text);
            Self {
                run: trust,
                trust,
                text,
                source,
            }
        }))
    }

    /// Whole, as it runs with the user's rights.
    pub fn show(&mut self, ui: &mut Ui, title: &str) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).size(13.0).strong());
            quiet(ui, self.source);
        });
        let script = crate::chat::hidden::reveal(&self.text);
        monospaced(ui, (title, "script"), &script);
        if !cfg!(unix) {
            quiet(ui, "It needs a POSIX shell and does not run on Windows.");
            return;
        }
        ui.checkbox(&mut self.run, "Run archive script first");
        if self.run {
            ui.checkbox(&mut self.trust, "Always trust")
                .on_hover_text("Trust this exact archive script for future deletions.");
            quiet(
                ui,
                "It runs in each workspace before that is deleted, for 2 minutes at most. If it fails, the workspace stays.",
            );
        }
    }

    pub fn chosen(&self) -> Option<&str> {
        self.run.then_some(&self.text)
    }

    /// Always trust is kept, or taken back, when the dialog is confirmed.
    pub fn remember(&self, settings: &mut Settings, project: &Project) {
        let key = project.path.to_string_lossy().into_owned();
        settings.archive_scripts.remove(&key);
        if self.run && self.trust {
            settings.archive_scripts.insert(key, self.text.clone());
        }
    }
}

fn quiet(ui: &mut Ui, text: impl Into<String>) {
    let p = theme::palette(ui.ctx());
    ui.label(RichText::new(text).size(13.0).color(p.muted_foreground));
}

fn monospaced(ui: &mut Ui, id: impl std::hash::Hash, text: &str) {
    egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(96.0)
        .show(ui, |ui| {
            let text = RichText::new(text).font(theme::mono(12.0)).weak();
            ui.add(Label::new(text).wrap());
        });
}

/// What the window and a worker that may run a script tell each other.
#[derive(Default)]
pub(crate) struct Watch {
    ctx: egui::Context,
    running: AtomicBool,
    stop: AtomicBool,
}

impl Watch {
    pub fn new(ctx: &egui::Context) -> Arc<Self> {
        Arc::new(Self {
            ctx: ctx.clone(),
            ..Default::default()
        })
    }

    /// Ends a script that runs, and keeps one that waits from running. Its worktree stays.
    pub fn stop(&self) {
        self.stop.store(true, Relaxed);
    }

    /// The error of a script that did not end well is a [`Failed`].
    pub fn run(&self, script: &str, project: &Project, path: &Path) -> io::Result<()> {
        self.running.store(true, Relaxed);
        self.ctx.request_repaint();
        let given = project.script_variables(path);
        let ended = archive_script::run(script, path, &given, archive_script::LIMIT, &self.stop);
        self.running.store(false, Relaxed);
        self.ctx.request_repaint();
        ended.map_err(io::Error::other)
    }

    /// Runs the script in a worktree that goes with the work in it, if that is still as it was
    /// `shown`. Whatever is there afterwards must have been shown too.
    pub fn run_forced(
        &self,
        script: &str,
        store: &crate::Store,
        project: &Project,
        shown: &ForcePlan,
    ) -> io::Result<ForcePlan> {
        let read = || store.preview_force_removal(project, &shown.path);
        let changed = |when: &str| {
            let what = "something in this worktree was added or changed";
            io::Error::other(format!("{what} {when}. Review it again."))
        };
        if read()? != *shown {
            return Err(changed("since"));
        }
        self.run(script, project, &shown.path)?;
        let now = read()?;
        if !now.within(shown) {
            return Err(changed("while the archive script ran"));
        }
        Ok(now)
    }

    /// Says that the script runs, with a way to stop it. Whether it does.
    pub fn show(&self, ui: &mut Ui) -> bool {
        let running = self.running.load(Relaxed);
        if running {
            ui.horizontal(|ui| {
                quiet(ui, "Running the archive script…");
                let stopping = self.stop.load(Relaxed);
                let stop = egui::Button::new("Stop script").small();
                if ui.add_enabled(!stopping, stop).clicked() {
                    self.stop();
                }
            });
        }
        running
    }
}

/// An error of a deletion, with what a failed script printed.
pub(super) fn told(error: io::Error) -> String {
    match error.downcast::<Failed>() {
        Ok(failed) => format!(
            "{failed}. Review it again to delete it without the script.\n{}",
            failed.output
        )
        .trim_end()
        .to_owned(),
        Err(e) => e.to_string(),
    }
}

/// Why the dialog comes back by itself.
pub(crate) enum Back {
    /// The script did not end well.
    Script(Failed),
    /// Something else is there than what was confirmed.
    Changed(String),
}

/// What the dialog for one workspace offers to take along.
#[derive(Default)]
pub(crate) struct Along {
    /// How many workspaces are below it.
    pub(super) nested: usize,
    /// These, if Delete all is offered, each before the one it is nested under. It takes no
    /// others.
    pub(super) below: Vec<Removal>,
    /// The saved output of its terminals first, then of those below it.
    pub(super) records: records::Found,
    script: Option<Script>,
    /// Why there may be one that is not shown.
    unread: Option<String>,
    branch: Option<MergedBranch>,
    /// Starts unticked each time.
    also: bool,
    /// What became of the last try.
    back: Option<Back>,
}

impl Along {
    /// Off the UI thread.
    pub fn look(
        store: &crate::Store,
        project: &Project,
        plan: &Removal,
        known: &Known,
        back: Option<Back>,
    ) -> Self {
        let (mut script, unread) = match Script::read(store, project, known) {
            Ok(script) => (script, None),
            Err(why) => (None, Some(why)),
        };
        if let (Some(script), Some(Back::Script(_))) = (&mut script, &back) {
            script.run = false;
        }
        let at = &plan.workspace;
        Self {
            nested: 0,
            below: vec![],
            records: vec![],
            script,
            unread,
            branch: merged(
                store,
                project,
                &at.path,
                at.branch.as_deref(),
                at.head.as_deref(),
            ),
            also: false,
            back,
        }
    }

    /// The branch is no longer the one shown when the worktree was read again since.
    pub fn keep_branch_of(&mut self, plan: &ForcePlan) {
        self.branch
            .take_if(|b| b.head != plan.head || Some(&b.name) != plan.branch.as_ref());
    }

    /// The branch that goes too.
    pub fn also(&self) -> Option<&MergedBranch> {
        let offered = self.branch.as_ref().filter(|b| b.first.is_none());
        offered.filter(|_| self.also)
    }

    /// Why the dialog is there again.
    pub fn show_back(&self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        match &self.back {
            Some(Back::Script(failed)) => {
                let folder = failed.folder.display();
                ui.colored_label(p.destructive, format!("{failed} in {folder}."));
                if !failed.output.trim().is_empty() {
                    monospaced(ui, "archive-output", failed.output.trim());
                }
                quiet(
                    ui,
                    "The workspace is still there. Delete it without the script, or tick the script to try again.",
                );
            }
            Some(Back::Changed(why)) => {
                ui.colored_label(p.destructive, why);
                quiet(ui, "This is what is there now.");
            }
            None => (),
        }
    }

    /// The folders that Delete all takes along.
    pub fn show_below(&self, ui: &mut Ui) {
        let folders = self.below.iter().map(|w| w.workspace.path.display());
        let folders: Vec<_> = folders.map(|path| path.to_string()).collect();
        monospaced(ui, "below", &folders.join("\n"));
        let records = self.records.iter().skip(1).map(|(_, records)| records);
        if let Some(line) = records::named("their", records) {
            quiet(ui, line);
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let records = self.records.iter().take(1).map(|(_, records)| records);
        if let Some(line) = records::named("its", records) {
            quiet(ui, line);
        }
        if let Some(why) = &self.unread {
            quiet(ui, why);
        }
        if let Some(script) = &mut self.script {
            script.show(ui, "Archive script");
        }
        if let Some(branch) = &self.branch {
            also_delete(ui, branch, &mut self.also);
        }
    }

    pub fn agreed(&self, settings: &mut Settings, project: &Project) -> Agreed {
        if let Some(script) = &self.script {
            script.remember(settings, project);
        }
        Agreed {
            script: self
                .script
                .as_ref()
                .and_then(Script::chosen)
                .map(Into::into),
            branch: self.branch.clone(),
            also: self.also,
        }
    }
}

/// The branch of the worktree at `path` when nothing is lost with it. Off the UI thread.
pub(super) fn merged(
    store: &crate::Store,
    project: &Project,
    path: &Path,
    branch: Option<&str>,
    head: Option<&str>,
) -> Option<MergedBranch> {
    // What Git cannot tell is not offered.
    let found = store.merged_branch(project, branch?, head?, Some(path));
    found.ok().flatten()
}

/// The box for the branch, or why Git would keep it.
pub(super) fn also_delete(ui: &mut Ui, branch: &MergedBranch, also: &mut bool) {
    let MergedBranch { name, base, .. } = branch;
    if let Some(first) = &branch.first {
        let but = "but Git does not delete it yet";
        quiet(
            ui,
            format!("{base} has all commits of the branch {name}, {but}: {first}."),
        );
        return;
    }
    ui.checkbox(also, format!("Also delete the branch {name}"));
    quiet(ui, has_all(branch));
}

fn has_all(branch: &MergedBranch) -> String {
    let MergedBranch { name, head, .. } = branch;
    let last = &head[..head.len().min(7)];
    let mut text = format!(
        "{} has all its commits. The last one is {last}.",
        branch.base
    );
    if branch.logged > 0 {
        let commits = plural(
            branch.logged as usize,
            "commit that was amended, rebased or reset away is",
            "commits that were amended, rebased or reset away are",
        );
        text += &format!(
            " {commits} only in its log, which goes with it. git log -g {name} shows that."
        );
    }
    text
}

/// What was confirmed.
pub(crate) struct Agreed {
    pub script: Option<String>,
    pub branch: Option<MergedBranch>,
    pub also: bool,
}

/// What became of the branch of a worktree that is gone.
#[derive(Debug, PartialEq)]
pub(crate) enum Branch {
    /// It stays, and nothing would be lost with it.
    Kept(MergedBranch),
    Deleted(String),
    /// Why it stays although it was to go.
    Refused(String),
}

impl Agreed {
    /// For a worktree that is gone.
    pub fn branch(self, store: &crate::Store, project: &Project) -> Option<Branch> {
        let branch = self.branch.filter(|b| b.first.is_none())?;
        Some(if self.also {
            delete_branch(store, project, &branch)
        } else {
            Branch::Kept(branch)
        })
    }
}

pub(super) fn delete_branch(
    store: &crate::Store,
    project: &Project,
    branch: &MergedBranch,
) -> Branch {
    match store.delete_merged_branch(project, branch) {
        Ok(()) => Branch::Deleted(branch.name.clone()),
        Err(e) => Branch::Refused(format!("The branch {} stays: {e}.", branch.name)),
    }
}

/// A branch that a deletion kept, and that may still go.
pub(crate) struct KeptBranch {
    project: Project,
    branch: MergedBranch,
    /// The worktree it was of, in the list of a review.
    listed: Option<PathBuf>,
    step: Step,
}

enum Step {
    /// In a toast.
    Offered,
    Asking,
    Deleting(Job<Branch>),
}

impl KeptBranch {
    pub fn ask(project: Project, branch: MergedBranch, listed: PathBuf) -> Self {
        Self {
            project,
            branch,
            listed: Some(listed),
            step: Step::Asking,
        }
    }

    pub fn deleting(&self) -> bool {
        matches!(self.step, Step::Deleting(_))
    }
}

impl Desktop {
    /// Says what became of a branch, and offers one that stayed as Orca does.
    pub(super) fn tell_branch(&mut self, ctx: &egui::Context, project: &Project, branch: Branch) {
        match branch {
            Branch::Deleted(name) => toast::info(ctx, format!("Branch {name} deleted")),
            Branch::Refused(why) => toast::warning(ctx, why),
            Branch::Kept(branch) => {
                let MergedBranch { name, base, .. } = &branch;
                let card = toast::Card {
                    dismissible: true,
                    ..Default::default()
                };
                toast::card(
                    ctx,
                    KEPT,
                    "Worktree deleted, branch kept",
                    format!("{base} has all commits of the branch {name}."),
                    Some(("Delete branch…".into(), KEPT)),
                    card,
                    10.0,
                );
                self.kept_branch = Some(KeptBranch {
                    project: project.clone(),
                    branch,
                    listed: None,
                    step: Step::Offered,
                });
            }
        }
    }

    pub(super) fn poll_kept_branch(&mut self, ctx: &egui::Context) {
        let clicked = toast::acted(ctx, KEPT);
        let Some(kept) = &mut self.kept_branch else {
            return;
        };
        match &kept.step {
            Step::Offered if clicked => kept.step = Step::Asking,
            Step::Offered => (),
            // The toast can come up under the pointer, so its click alone deletes nothing.
            Step::Asking => {
                let title = format!("Delete the branch {}?", kept.branch.name);
                let body = has_all(&kept.branch);
                match controls::confirm_always(ctx, KEPT, &title, &body, "Delete branch") {
                    Some(controls::Answer::Confirm { .. }) => {
                        let store = self.store.clone();
                        let (project, branch) = (kept.project.clone(), kept.branch.clone());
                        kept.step = Step::Deleting(Job::start(ctx, move || {
                            Ok(delete_branch(&store, &project, &branch))
                        }));
                    }
                    Some(controls::Answer::Cancel) => self.kept_branch = None,
                    None => (),
                }
            }
            Step::Deleting(job) => {
                if let Some(result) = job.poll()
                    && let Some(kept) = self.kept_branch.take()
                {
                    let branch = result.unwrap_or_else(|e| Branch::Refused(e.to_string()));
                    let untold = match kept.listed {
                        Some(path) => self.cleanup.branch_ended(path, branch),
                        None => Some(branch),
                    };
                    if let Some(branch) = untold {
                        self.tell_branch(ctx, &kept.project, branch);
                    }
                }
            }
        }
    }

    /// Lets the deletion of a branch end, when no frame will come any more.
    pub(super) fn finish_kept_branch(&self) {
        if let Some(KeptBranch {
            step: Step::Deleting(job),
            ..
        }) = &self.kept_branch
        {
            job.settle(Duration::MAX);
        }
    }

    /// Ruca closes or starts again: a script that runs ends, and its workspace stays.
    pub(crate) fn stop_archive_scripts(&self) {
        if let Some(deletion) = &self.deletion {
            deletion.watch.stop();
        }
        if let Some(Prompt::Delete(_, Some(force), _)) = &self.prompt {
            force.stop_script();
        }
        self.cleanup.stop_script();
    }

    /// The workspace is still there: its card says so, and the dialog comes back with what the
    /// script printed.
    pub(super) fn script_failed(&mut self, ctx: &egui::Context, path: PathBuf, failed: Failed) {
        let notice = format!("{failed}. The workspace stays.");
        self.card_notices.insert(path.clone(), notice);
        self.look(ctx, path, Some(Back::Script(failed)));
    }
}

#[cfg(all(test, unix))]
mod tests;
