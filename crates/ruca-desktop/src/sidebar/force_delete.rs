//! Orca's Force delete for one worktree, inside the dialog that deletes it: what it would
//! lose, read off the UI thread, then a confirmation bound to exactly that.
use super::{
    along::{Along, Branch, Watch},
    *,
};
use crate::job::Job;
use ruca_sessions::{State, Uuid, chat::archive_script::Failed};
pub(super) use ruca_workspace::lineage::force::some_of as names;
use ruca_workspace::lineage::{
    force::{ForcePlan, Lost, MADE},
    submodules::Submodule,
};
use std::sync::Arc;

const TOAST: &str = "worktree-force-deleted";

enum Step {
    Reading(Job<ForcePlan>),
    Ready(Arc<ForcePlan>),
    /// Not offered, and why.
    Refused(String),
    Deleting(Job<Gone>, Arc<ForcePlan>, Arc<Watch>),
}

/// What there is to say of a worktree that is gone: why Ruca could not record it, and what
/// became of its branch.
type Gone = (Option<String>, Option<Branch>);

pub(crate) struct ForceDelete {
    store: crate::Store,
    sessions: ruca_sessions::Store,
    project: Project,
    path: PathBuf,
    step: Step,
    /// Why the last try deleted nothing, or not everything.
    failed: Option<String>,
}

/// What the window holds in a worktree that the store cannot see.
#[derive(Default)]
pub(super) struct Held {
    /// Files with unsaved edits in open tabs.
    pub unsaved: Vec<String>,
    /// The sessions of its terminal tabs, which stop with the worktree as they do today.
    pub terminals: Vec<Uuid>,
}

/// Whether a session runs, or may.
pub(super) fn live(session: &ruca_sessions::Info) -> bool {
    matches!(
        session.state,
        State::Starting | State::Running | State::Lost
    )
}

/// Refuses while a run the worktree's own terminal tabs do not show, as a chat's, uses it.
pub(super) fn check_runs(
    sessions: &ruca_sessions::Store,
    path: &Path,
    shown: &[Uuid],
) -> io::Result<()> {
    let rows = sessions.list()?;
    let mut hidden = rows.iter().filter(|s| !shown.contains(&s.id));
    if let Some(why) = hidden.find_map(ruca_sessions::Info::unplaced_reason) {
        return Err(io::Error::other(why));
    }
    let busy = rows.iter().any(|s| {
        live(s)
            // Windows spells a session's folder in its long form.
            && ruca_workspace::simplified_path(&s.cwd).starts_with(path)
            && !shown.contains(&s.id)
    });
    if busy {
        return Err(io::Error::other(
            "an agent or terminal outside its terminal tabs is still running in it. Stop that first",
        ));
    }
    if sessions.chats()?.sets_up_in(path)? {
        return Err(io::Error::other(
            "the setup script of an automation is still running in it. Stop its run in Automations first",
        ));
    }
    Ok(())
}

/// Keeps sessions out of the worktree while the result lives, if no run uses it now.
pub(super) fn close(
    store: &crate::Store,
    sessions: &ruca_sessions::Store,
    path: &Path,
    shown: &[Uuid],
) -> io::Result<ruca_workspace::index::activity::Closed> {
    let closed = ruca_workspace::index::activity::close(store.profile_dir(), path)?;
    // One that starts first is seen here, and a later one finds the folder closed. Starts
    // elsewhere wait for this look only, not for the deletion.
    sessions.with_starts_paused(|| check_runs(sessions, path, shown))?;
    Ok(closed)
}

/// Windows keeps a folder that a program runs in. So there the terminals that go with a worktree
/// stop before its files do, if it `goes`. Elsewhere they stop once it is gone.
pub(super) fn stop_first(
    sessions: &ruca_sessions::Store,
    shown: &[Uuid],
    goes: impl FnOnce() -> io::Result<bool>,
) -> io::Result<()> {
    if !cfg!(windows) || shown.is_empty() || !goes()? {
        return Ok(());
    }
    let open = shown.iter().map(|id| sessions.open(*id));
    let open = open.collect::<io::Result<Vec<_>>>()?;
    for session in &open {
        session.stop()?;
    }
    let until = std::time::Instant::now() + std::time::Duration::from_secs(15);
    for session in &open {
        session.wait_stopped(until).map_err(|e| match e.kind() {
            io::ErrorKind::TimedOut => {
                io::Error::other("a terminal in it has not stopped yet. Try again in a moment")
            }
            _ => e,
        })?;
    }
    Ok(())
}

/// The lines that say what goes and what stays.
pub(super) fn summary(plan: &ForcePlan, held: &Held) -> Vec<String> {
    let lost = plan.lost.iter().filter(|lost| lost.kind != MADE);
    let mut lines: Vec<_> = lost.map(Lost::line).collect();
    if !held.unsaved.is_empty() {
        lines.push(format!(
            "{} with unsaved edits in open tabs: {}",
            plural(held.unsaved.len(), "file", "files"),
            names(&held.unsaved)
        ));
    }
    if let Some(operation) = plan.unfinished {
        lines.push(format!("An unfinished {operation}"));
    }
    lines.extend(plan.submodules.iter().flat_map(Submodule::losses));
    lines.extend(own_log(plan.only_logged));
    if !held.terminals.is_empty() {
        lines.push(format!(
            "{}, which will be stopped",
            plural(held.terminals.len(), "open terminal", "open terminals")
        ));
    }
    lines
}

/// The line that names what goes, too, and that a build makes again. No file in it is told apart.
pub(super) fn made(plan: &ForcePlan) -> Option<String> {
    let own = plan.lost.iter().filter(|lost| lost.kind == MADE);
    let mut made: Vec<_> = own.flat_map(|lost| lost.files.clone()).collect();
    made.extend(plan.submodules.iter().flat_map(Submodule::made));
    (!made.is_empty()).then(|| {
        format!(
            "Build output goes too, with every file in it: {}",
            names(&made)
        )
    })
}

/// The line that names the submodules that go. What is lost with one has a line of its own.
pub(super) fn modules(submodules: &[Submodule]) -> Option<String> {
    let all: Vec<_> = submodules.iter().map(|module| &*module.name).collect();
    (!all.is_empty()).then(|| {
        format!(
            "{} with it, Git data included: {}.",
            plural(all.len(), "submodule goes", "submodules go"),
            all.join(", ")
        )
    })
}

pub(super) fn rescue(plan: &ForcePlan) -> Option<String> {
    (plan.branch.is_none() && plan.only_here > 0)
        .then(|| format!("git branch rescued {}", plan.head))
}

pub(super) fn unrecorded(path: &Path, why: &str) -> String {
    format!(
        "{} is deleted, but Ruca could not record it: {why}",
        path.display()
    )
}

/// Commits that only the log of a workspace still has.
pub(super) fn own_log(commits: u64) -> Option<String> {
    let what = plural(commits as usize, "commit is", "commits are");
    let how = "Run git log -g in its folder to see them";
    (commits > 0).then(|| format!("{what} only in its own log, which goes with it. {how}."))
}

/// The command stays on screen until it is closed, as the dialog that showed it is gone.
pub(super) fn tell_rescue(ctx: &egui::Context, title: &str, commits: u64, command: &str) {
    crate::toast::card(
        ctx,
        TOAST,
        title,
        format!(
            "{} on no branch. To keep them, run in the repository: {command}",
            plural(commits as usize, "commit is", "commits are")
        ),
        None,
        Default::default(),
        f64::INFINITY,
    );
}

/// Commits that no branch keeps.
pub(super) fn loose(commits: u64) -> String {
    format!(
        "{} on no branch, and Git removes such commits after a while.",
        plural(commits as usize, "commit is", "commits are")
    )
}

/// The lines that say what stays, and which submodules do not. The first is the branch's, for a
/// worktree that is on one.
pub(super) fn stays(plan: &ForcePlan) -> Vec<String> {
    let mut lines = vec![];
    match (&plan.branch, plan.only_here) {
        (Some(branch), 0) => lines.push(format!("The branch {branch} stays in the repository.")),
        (Some(branch), n) => lines.push(format!(
            "The branch {branch} stays in the repository, with {} found nowhere else.",
            plural(n as usize, "commit", "commits")
        )),
        (None, 0) => lines.push("Its commits stay: other branches or tags hold them.".into()),
        (None, _) => (),
    }
    lines.extend(modules(&plan.submodules));
    if !plan.children.is_empty() {
        lines.push(format!(
            "{} no longer nested under it.",
            plural(
                plan.children.len(),
                "child workspace stays,",
                "child workspaces stay,"
            )
        ));
    }
    lines
}

impl ForceDelete {
    pub(super) fn open(
        ctx: &egui::Context,
        app: &Desktop,
        path: &Path,
        held: &Held,
    ) -> Option<Box<Self>> {
        let project = app.project.clone()?;
        let (store, sessions) = (app.store.clone(), app.sessions.clone());
        let mut this = Box::new(Self {
            store,
            sessions,
            project,
            path: path.to_owned(),
            step: Step::Refused(String::new()),
            failed: None,
        });
        this.read(ctx, held);
        Some(this)
    }

    fn read(&mut self, ctx: &egui::Context, held: &Held) {
        let (store, sessions) = (self.store.clone(), self.sessions.clone());
        let (project, path) = (self.project.clone(), self.path.clone());
        let shown = held.terminals.clone();
        self.step = Step::Reading(Job::start(ctx, move || {
            check_runs(&sessions, &path, &shown)?;
            store.preview_force_removal(&project, &path)
        }));
    }

    pub(super) fn deleting(&self) -> bool {
        matches!(self.step, Step::Deleting(..))
    }

    /// Lets a deletion that has begun end, when no frame will come any more. Whether the
    /// worktree is gone.
    pub(super) fn finish(&self, worktree: &Path) -> bool {
        matches!(&self.step, Step::Deleting(job, ..)
            if matches!(job.settle_on(worktree), Some(Ok(_))))
    }

    pub(super) fn stop_script(&self) {
        if let Step::Deleting(.., watch) = &self.step {
            watch.stop();
        }
    }

    /// Whether the button has its place. It has from the start, or it would appear under a
    /// pointer that is about to press Close.
    pub(super) fn offered(&self) -> bool {
        !matches!(self.step, Step::Refused(_))
    }

    pub(super) fn ready(&self) -> bool {
        matches!(self.step, Step::Ready(_))
    }

    /// Takes in what a job reported. Ends once the worktree is gone, or its script failed.
    pub(super) fn poll(
        &mut self,
        ctx: &egui::Context,
        held: &Held,
        along: &mut Along,
    ) -> Option<Result<Gone, Failed>> {
        match &self.step {
            Step::Reading(job) => match job.poll() {
                Some(Ok(plan)) => {
                    along.keep_branch_of(&plan);
                    self.step = Step::Ready(Arc::new(plan));
                }
                Some(Err(e)) => self.step = Step::Refused(e.to_string()),
                None => (),
            },
            Step::Deleting(job, plan, _) => match job.poll() {
                Some(Ok((why, branch))) => {
                    if let Some(command) = rescue(plan) {
                        tell_rescue(ctx, "Worktree deleted", plan.only_here, &command);
                    }
                    let why = why.map(|why| unrecorded(&plan.path, &why));
                    return Some(Ok((why, branch)));
                }
                Some(Err(e)) => match e.downcast() {
                    Ok(failed) => return Some(Err(failed)),
                    Err(e) => {
                        // What is there now is read again, for a new confirmation.
                        self.failed = Some(e.to_string());
                        self.read(ctx, held);
                    }
                },
                None => (),
            },
            _ => (),
        }
        None
    }

    /// Deletes what was shown, and nothing else.
    pub(super) fn confirm(
        &mut self,
        ctx: &egui::Context,
        held: &Held,
        along: &Along,
        settings: &mut crate::state::Settings,
    ) {
        let step = std::mem::replace(&mut self.step, Step::Refused(String::new()));
        let Step::Ready(plan) = step else {
            self.step = step;
            return;
        };
        self.failed = None;
        let (store, sessions) = (self.store.clone(), self.sessions.clone());
        let (project, path) = (self.project.clone(), self.path.clone());
        let (shown, approved) = (held.terminals.clone(), plan.clone());
        let agreed = along.agreed(settings, &project);
        let watch = Watch::new(ctx);
        let told = watch.clone();
        self.step = Step::Deleting(
            Job::start(ctx, move || {
                let untouched =
                    |e: io::Error| io::Error::other(format!("Nothing was deleted: {e}."));
                let _closed = close(&store, &sessions, &path, &shown).map_err(untouched)?;
                let mut now = None;
                if let Some(script) = &agreed.script {
                    let left = told.run_forced(script, &store, &project, &approved);
                    now = Some(left.map_err(|e| match e.downcast::<Failed>() {
                        Ok(failed) => io::Error::other(failed),
                        Err(e) => io::Error::other(format!("Nothing was deleted: {e}")),
                    })?);
                }
                let approved = now.as_ref().unwrap_or(&approved);
                let why = store.force_remove_worktree(&project, approved, || {
                    stop_first(&sessions, &shown, || {
                        Ok(store.preview_force_removal(&project, &path)? == *approved)
                    })
                    .map_err(|e| io::Error::other(format!("{e}.")))
                })?;
                Ok((why, agreed.branch(&store, &project)))
            }),
            plan,
            watch,
        );
    }

    pub(super) fn show(&self, ui: &mut Ui, held: &Held, along: &mut Along) {
        let p = theme::palette(ui.ctx());
        let quiet = |ui: &mut Ui, text: &str| {
            ui.label(RichText::new(text).size(13.0).color(p.muted_foreground));
        };
        let busy = |ui: &mut Ui, text: &str| {
            ui.horizontal(|ui| {
                ui.add(crate::motion::Spinner::new().size(12.0));
                quiet(ui, text);
            });
        };
        if let Some(failed) = &self.failed {
            ui.colored_label(p.destructive, failed);
        }
        let plan = match &self.step {
            Step::Reading(_) => return busy(ui, "Checking what force delete would lose…"),
            Step::Refused(why) => {
                return quiet(ui, &format!("Force delete is not available: {why}."));
            }
            Step::Deleting(.., watch) => {
                if !watch.show(ui) {
                    busy(ui, "Force deleting…");
                }
                return;
            }
            Step::Ready(plan) => plan,
        };
        let lines = summary(plan, held);
        if !lines.is_empty() {
            ui.label("Force delete removes this for good:");
            for line in lines {
                ui.label(
                    RichText::new(format!("•  {line}"))
                        .size(13.0)
                        .color(p.destructive),
                );
            }
        }
        if let Some(command) = rescue(plan) {
            ui.colored_label(
                p.destructive,
                format!(
                    "{} To keep them, run this in the repository:",
                    loose(plan.only_here)
                ),
            );
            ui.add(Label::new(RichText::new(&command).monospace().size(12.0)).wrap());
            if ui.button("Copy command").clicked() {
                crate::toast::copy(ui.ctx(), command, "command");
            }
        }
        if let Some(line) = made(plan) {
            quiet(ui, &line);
        }
        let also = usize::from(along.also().is_some());
        for line in &stays(plan)[also..] {
            quiet(ui, line);
        }
        along.show(ui);
    }
}

impl Desktop {
    /// What the window holds in the worktree at `path`.
    pub(super) fn held_in(&self, path: &Path) -> Held {
        let mut unsaved = match &self.explorer {
            Some(e) if self.unsaved_in(path) => e
                .documents
                .iter()
                .filter(|d| d.dirty())
                .map(|d| d.path.display().to_string())
                .collect(),
            _ => vec![],
        };
        unsaved.extend(self.unsaved_files.left_in(path).map(str::to_owned));
        let terminals = self
            .benches
            .get(path)
            .into_iter()
            .flat_map(|tabs| tabs.terminals())
            .flat_map(|split| split.leaves())
            .filter(|t| !t.ended)
            .map(|t| t.id())
            .collect();
        Held { unsaved, terminals }
    }

    /// After a forced deletion: the edits it was confirmed to lose go with the worktree.
    pub(super) fn force_deleted(&mut self, ctx: &egui::Context, path: &Path, gone: Gone) {
        let (error, branch) = gone;
        self.error = error;
        if let (Some(branch), Some(project)) = (branch, self.project.clone()) {
            self.tell_branch(ctx, &project, branch);
        }
        self.lose_edits(path);
        self.card_notices.remove(path);
        self.forget_worktree(path);
    }

    /// Gives up the unsaved edits in a worktree that is gone, open or kept from before.
    pub(super) fn lose_edits(&mut self, path: &Path) {
        if self.unsaved_in(path)
            && let Some(explorer) = &mut self.explorer
        {
            for document in &mut explorer.documents {
                document.discard();
            }
        }
        self.unsaved_files.forget(path);
    }
}

#[cfg(test)]
pub(super) mod tests;
