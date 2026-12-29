//! The ordinary deletion of a worktree, off the UI thread: by itself, with its children, or
//! after its children were detached.
use super::along::{Along, Back, Branch, Watch};
use super::force_delete::{check_runs, close, modules, own_log, stop_first};
use super::*;
use ruca_sessions::{Uuid, chat::archive_script::Failed};
use std::{collections::BTreeSet, sync::Arc};

/// What the dialog opens with.
pub(crate) type Look = (Removal, Box<Along>);

/// A deletion that goes on. The window waits for it.
pub(crate) struct Deletion {
    project: Project,
    path: PathBuf,
    pub(super) watch: Arc<Watch>,
    records: records::Found,
    job: Job<Done>,
}

/// The worktrees that are gone, also when it ended early, and what became of the branch of the
/// one that was chosen.
type Done = (Vec<PathBuf>, io::Result<Option<Branch>>);

/// What Delete all takes besides the worktree itself, with the open terminals in there.
pub(super) fn go_too(along: &Along, terminals: usize) -> String {
    let mut text = format!(
        "Delete all also removes {} from disk",
        plural(along.below.len(), "child workspace", "child workspaces")
    );
    if terminals > 0 {
        let terminals = plural(terminals, "open terminal", "open terminals");
        text += &format!(" and stops {terminals} in there");
    }
    let stay = match along.also() {
        Some(_) => ". Their branches and commits stay in the repository. These go:",
        None => ". The branches and commits stay in the repository. These go:",
    };
    text + stay
}

/// Commits that go with the log of a worktree or, with Delete all, of one below it.
pub(super) fn logs(plan: &Removal, below: &[Removal]) -> Vec<String> {
    let mut lines = Vec::from_iter(own_log(plan.only_logged));
    lines.extend(below.iter().filter_map(|child| {
        let line = own_log(child.only_logged)?;
        Some(format!("{}: {line}", child.workspace.path.display()))
    }));
    lines
}

/// The submodules that go with a worktree or, with Delete all, with one below it.
pub(super) fn submodules(plan: &Removal, below: &[Removal]) -> Vec<String> {
    let mut lines = Vec::from_iter(modules(&plan.submodules));
    lines.extend(below.iter().filter_map(|child| {
        let line = modules(&child.submodules)?;
        Some(format!("{}: {line}", child.workspace.path.display()))
    }));
    lines
}

/// The worktrees below the one at `path`, each before the one it is nested under.
fn below(store: &crate::Store, project: &Project, path: &Path) -> io::Result<Vec<PathBuf>> {
    let parents = store.lineage(project)?;
    let mut found = vec![path.to_owned()];
    let mut at = 0;
    while let Some(parent) = found.get(at).cloned() {
        let children = parents.iter().filter(|(_, of)| **of == parent);
        let children = children.map(|(child, _)| child);
        let children = children.filter(|child| !found.contains(child)).cloned();
        let children: Vec<_> = children.collect();
        found.extend(children);
        at += 1;
    }
    found.remove(0);
    found.reverse();
    Ok(found)
}

pub(super) fn stopped(terminals: usize) -> String {
    let what = plural(terminals, "open terminal", "open terminals");
    format!("{what} in it will be stopped.")
}

struct Worker {
    store: crate::Store,
    sessions: ruca_sessions::Store,
    project: Project,
    /// The sessions of each workspace's terminal tabs, which stop with it.
    shown: BTreeMap<PathBuf, Vec<Uuid>>,
    /// The worktrees with unsaved edits, in the editor or kept from an earlier visit.
    unsaved: Vec<PathBuf>,
    /// The archive script to run in each worktree before it goes.
    script: Option<String>,
    watch: Arc<Watch>,
    /// With Delete all, the chosen worktree and what is to go before it.
    below: Option<(PathBuf, BTreeSet<PathBuf>)>,
    gone: Vec<PathBuf>,
}

const CHANGED: &str = "it changed since it was chosen";

/// Why nothing more was deleted: something else is there than what was confirmed.
#[derive(Debug)]
struct Changed(String);

impl std::fmt::Display for Changed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Changed {}

fn changed(path: &Path, what: &str) -> io::Error {
    let path = path.display();
    io::Error::other(Changed(format!("{path} was not deleted: {what}.")))
}

/// Whether nothing goes with a worktree as it is `now` that was not `shown`.
fn same(now: &Removal, shown: &Removal) -> bool {
    now.workspace == shown.workspace
        && now.only_logged <= shown.only_logged
        && now.submodules == shown.submodules
}

impl Worker {
    /// Deletes a worktree that has children: with `delete_all` those `below` it go first, each as
    /// it would be deleted alone, else they are detached and stay as workspaces of their own.
    fn with_children(
        &mut self,
        plan: Removal,
        below: Vec<Removal>,
        delete_all: bool,
    ) -> io::Result<()> {
        let path = &plan.workspace.path;
        if delete_all {
            let below = below.iter().map(|child| child.workspace.path.clone());
            self.below = Some((path.clone(), below.collect()));
        }
        // Every worktree is checked before any is touched.
        let checked = || {
            self.still_chosen(&plan)?;
            if delete_all {
                self.check_below(&below)?;
            }
            io::Result::Ok(())
        };
        checked()?;
        // Before its children are touched, too: if it fails, all of them stay.
        if let Some(script) = &self.script {
            let closed = close(&self.store, &self.sessions, path, self.shown(path))
                .map_err(|e| kept(path, &e))?;
            self.watch.run(script, &self.project, path)?;
            drop(closed);
            checked()?;
        }
        if delete_all {
            for child in &below {
                self.delete(child, self.script.clone())?;
            }
        } else {
            for child in &plan.children {
                self.store.set_parent(&self.project, child, None)?;
            }
        }
        // With its children gone or detached, it can go as any other.
        self.delete(&plan, None)
    }

    /// Refuses unless the worktree is still the one chosen, with the same children, and nothing
    /// but them holding it, unsaved edits included.
    fn still_chosen(&self, plan: &Removal) -> io::Result<()> {
        let path = &plan.workspace.path;
        let mut now = self.store.preview_removal(&self.project, path)?;
        let mut was = plan.children.clone();
        was.sort();
        now.children.sort();
        if !same(&now, plan) || was != now.children {
            return Err(changed(path, CHANGED));
        }
        if !now.removable_without_children || self.unsaved.contains(path) {
            return Err(io::Error::other(
                "It cannot go as it is: it holds uncommitted, ignored or unsaved work, has work in a submodule, is locked, pinned or on no branch, or holds other checkouts. Resolve it, then delete again.",
            ));
        }
        self.unused(path)
    }

    /// Refuses when a worktree below holds what deleting it would lose, or is otherwise held:
    /// as the store judges, and with unsaved edits in the editor.
    fn check_below(&self, below: &[Removal]) -> io::Result<()> {
        self.same_below()?;
        for shown in below {
            let child = &shown.workspace.path;
            let now = self.store.preview_removal(&self.project, child)?;
            if !now.removable_without_children || self.unsaved.contains(child) {
                return Err(io::Error::other(format!(
                    "{} cannot go as it is: it holds uncommitted, ignored or unsaved work, has work in a submodule, is locked, pinned or on no branch, or holds other checkouts. Resolve it, then delete again.",
                    child.display()
                )));
            }
            if !same(&now, shown) {
                return Err(changed(child, CHANGED));
            }
            self.unused(child)?;
        }
        Ok(())
    }

    /// Refuses when Delete all would leave behind, or take along, a worktree that was not shown.
    fn same_below(&self) -> io::Result<()> {
        let Some((chosen, left)) = &self.below else {
            return Ok(());
        };
        let now = below(&self.store, &self.project, chosen)?;
        if BTreeSet::from_iter(now) == *left {
            return Ok(());
        }
        let what = "the workspaces below it are not the ones you confirmed any more";
        Err(changed(chosen, what))
    }

    fn shown(&self, path: &Path) -> &[Uuid] {
        self.shown.get(path).map_or(&[], |ids| ids)
    }

    fn unused(&self, path: &Path) -> io::Result<()> {
        check_runs(&self.sessions, path, self.shown(path)).map_err(|e| kept(path, &e))
    }

    fn delete(&mut self, plan: &Removal, script: Option<String>) -> io::Result<()> {
        let path = &plan.workspace.path;
        let Some(head) = &plan.workspace.head else {
            return Err(io::Error::other(
                "The worktree has no commit to check against.",
            ));
        };
        // A chat or a terminal elsewhere may work in it, and none starts while it goes.
        let _closed = close(&self.store, &self.sessions, path, self.shown(path))
            .map_err(|e| kept(path, &e))?;
        let still = |what: &str| -> io::Result<()> {
            self.same_below()?;
            let now = self.store.preview_removal(&self.project, path)?;
            if now.removable && same(&now, plan) {
                return Ok(());
            }
            Err(changed(path, what))
        };
        // The script does not run for a deletion that is refused.
        still(CHANGED)?;
        if let Some(script) = script {
            self.watch.run(&script, &self.project, path)?;
            still("it changed while the archive script ran")?;
        }
        stop_first(&self.sessions, self.shown(path), || {
            Ok(still(CHANGED).is_ok())
        })
        .map_err(|e| kept(path, &e))?;
        self.store
            .remove_linked_worktree(&self.project, path, head, plan.only_logged)?;
        if let Some((_, left)) = &mut self.below {
            left.remove(path);
        }
        self.gone.push(path.clone());
        Ok(())
    }
}

fn kept(path: &Path, why: &io::Error) -> io::Error {
    io::Error::other(format!("{} was not deleted: {why}.", path.display()))
}

impl Desktop {
    /// `workspace.delete`: asks about the workspace that the list's keyboard is on.
    pub(crate) fn delete_listed(&mut self, ctx: &egui::Context) {
        if Self::mark_moves(ctx) {
            return;
        }
        let Some((project, path)) = self.marked_in_sight() else {
            return;
        };
        if self.project.as_ref() == Some(&project) {
            self.error = None;
            self.look_before_deleting(ctx, path);
        } else {
            let first = format!("Open a workspace of {} before deleting one.", project.name);
            crate::toast::info(ctx, first);
        }
    }

    /// Looks up what a worktree chosen for deletion holds. The dialog opens with the answer.
    pub(crate) fn look_before_deleting(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.look(ctx, path, None);
    }

    /// The same for a dialog that comes `back`.
    pub(super) fn look(&mut self, ctx: &egui::Context, path: PathBuf, back: Option<Back>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let store = self.store.clone();
        let known = along::Known::of(&self.settings, &project);
        let asker = ctx.clone();
        let finder = self.record_finder();
        // In place of the look at another worktree.
        self.removal = Some((
            project.clone(),
            Job::start(ctx, move || {
                let plan = store.preview_removal(&project, &path)?;
                let below = below(&store, &project, &path)?;
                let mut along = Along::look(&asker, &store, &project, &plan, &known, back);
                along.nested = below.len();
                if plan.removable_without_children {
                    let below = below.iter();
                    let below = below.map(|path| store.preview_removal(&project, path));
                    along.below = below.collect::<io::Result<_>>()?;
                }
                let all = std::iter::once(&plan).chain(&along.below);
                let all = all.map(|shown| &shown.workspace.path);
                along.records = all.map(|path| (path.clone(), finder.of(path))).collect();
                Ok((plan, Box::new(along)))
            }),
        ));
    }

    /// Asks about the worktree that was looked at.
    pub(super) fn ask_deletion(&mut self, ctx: &egui::Context) {
        let Some((project, job)) = &self.removal else {
            return;
        };
        let Some(result) = job.poll() else {
            ctx.set_cursor_icon(egui::CursorIcon::Progress);
            return;
        };
        // The dialog deletes in the open project, and does not take the place of another one.
        let asks =
            self.project.as_ref() == Some(project) && self.prompt.is_none() && self.form.is_none();
        self.removal = None;
        match result {
            Ok((plan, along)) if asks => self.prompt = Some(Prompt::Delete(plan, None, along)),
            Err(e) if asks => self.error = Some(e.to_string()),
            _ => (),
        }
    }

    /// Deletes a worktree that was confirmed. `children` is for one that has some: whether
    /// they go too, or stay detached.
    pub(super) fn delete_worktree(
        &mut self,
        ctx: &egui::Context,
        plan: Removal,
        children: Option<bool>,
        mut along: Box<Along>,
    ) -> io::Result<()> {
        let path = plan.workspace.path.clone();
        if children.is_none() && self.unsaved_workspaces().contains(&path) {
            self.prompt = Some(Prompt::Delete(plan, None, along));
            return Err(io::Error::other(
                "Save or discard your edits in this worktree first.",
            ));
        }
        let Some(project) = self.project.clone() else {
            return Err(io::Error::other("No project is open."));
        };
        let agreed = along.agreed(&mut self.settings, &project);
        let below = std::mem::take(&mut along.below);
        let records = std::mem::take(&mut along.records);
        let watch = Watch::new(ctx);
        let mut worker = Worker {
            store: self.store.clone(),
            sessions: self.sessions.clone(),
            project: project.clone(),
            script: agreed.script.clone(),
            watch: watch.clone(),
            shown: self
                .benches
                .keys()
                .map(|path| (path.clone(), self.held_in(path).terminals))
                .collect(),
            unsaved: self.unsaved_workspaces(),
            below: None,
            gone: vec![],
        };
        let job = Job::start(ctx, move || {
            let result = match children {
                Some(delete_all) => worker.with_children(plan, below, delete_all),
                None => worker.delete(&plan, worker.script.clone()),
            };
            let result = result.map(|()| agreed.branch(&worker.store, &worker.project));
            Ok((worker.gone, result))
        });
        self.deletion = Some(Deletion {
            project,
            path,
            watch,
            records,
            job,
        });
        Ok(())
    }

    /// Shows a deletion that goes on, over everything else: its worktree may be the open one.
    /// Takes in one that ended.
    pub(super) fn deletion_dialog(&mut self, ctx: &egui::Context) -> bool {
        self.poll_kept_branch(ctx);
        self.poll_record_deletions(ctx);
        let Some(deletion) = &self.deletion else {
            return false;
        };
        let Some(result) = deletion.job.poll() else {
            egui::Modal::new("worktree-deletion".into())
                .frame(controls::dialog_frame(ctx))
                .show(ctx, |ui| {
                    controls::dialog_width(ui, 420.0);
                    ui.horizontal(|ui| {
                        ui.add(crate::motion::Spinner::new().size(14.0));
                        ui.heading("Deleting worktree…");
                    });
                    ui.monospace(deletion.path.display().to_string());
                    deletion.watch.show(ui);
                });
            return true;
        };
        let (project, path) = (deletion.project.clone(), deletion.path.clone());
        let records = self.deletion.take().map(|deletion| deletion.records);
        let (gone, result) = result.unwrap_or_else(|e| (vec![], Err(e)));
        for path in &gone {
            self.let_go(path);
            self.card_notices.remove(path);
        }
        self.delete_records(ctx, &gone, records.unwrap_or_default());
        match result.map_err(|e| e.downcast::<Failed>()) {
            Ok(None) => (),
            Ok(Some(branch)) => self.tell_branch(ctx, &project, branch),
            Err(Ok(failed)) => self.script_failed(ctx, path, failed),
            // A failure is told on its card, as Orca's.
            Err(Err(e)) => {
                self.card_notices.insert(path.clone(), e.to_string());
                if let Ok(Changed(why)) = e.downcast() {
                    self.look(ctx, path, Some(Back::Changed(why)));
                }
            }
        }
        if let Some(project) = self.project.clone() {
            self.reload_metadata(&project);
        }
        // What waits for the deletion, such as closing, stays.
        if !gone.is_empty() {
            self.next.get_or_insert(Navigation::Refresh);
        }
        self.listings_stale = true;
        false
    }

    /// Whether this worktree is being deleted. Its files go one by one.
    pub(crate) fn deletes(&self, path: &Path) -> bool {
        self.cleanup.deletes(path) || self.deletion.as_ref().is_some_and(|d| d.path == path)
    }

    /// Whether a deletion from the dialog goes on, which a closing window would leave half done.
    pub(crate) fn deleting_worktree(&self) -> bool {
        self.deletion.is_some()
            || self.trashing.is_some()
            || matches!(&self.prompt, Some(Prompt::Delete(_, Some(force), _)) if force.deleting())
            || matches!(&self.prompt, Some(Prompt::Missing(missing)) if missing.forgetting())
            || self.kept_branch.as_ref().is_some_and(KeptBranch::deleting)
    }

    /// Lets every kind of deletion end when no frame will come any more, and lets go of what
    /// is gone, for the last save.
    pub(crate) fn finish_deletion(&mut self) {
        self.stop_archive_scripts();
        self.finish_kept_branch();
        if let Some(trashing) = &self.trashing {
            trashing.finish();
        }
        let mut records = self.cleanup.records();
        let mut gone = Vec::from_iter(self.cleanup.finish());
        if let Some(deletion) = self.deletion.take()
            && let Some(Ok((paths, _))) = deletion.job.settle_on(&deletion.path)
        {
            gone.extend(paths);
            records.extend(deletion.records);
        }
        if let Some(Prompt::Delete(plan, Some(force), along)) = &mut self.prompt
            && force.finish(&plan.workspace.path)
        {
            let path = plan.workspace.path.clone();
            records.append(&mut along.records);
            self.lose_edits(&path);
            gone.push(path);
        }
        if let Some(Prompt::Missing(missing)) = &self.prompt
            && missing.finish()
        {
            gone.push(missing.path().to_owned());
        }
        for path in &gone {
            self.let_go(path);
        }
        // No frame will show anything any more.
        self.delete_records(&egui::Context::default(), &gone, records);
        self.finish_record_deletions();
    }
}

#[cfg(test)]
mod tests;
