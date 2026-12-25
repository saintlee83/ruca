//! The ordinary deletion of a worktree, off the UI thread: by itself, with its children, or
//! after its children were detached.
use super::along::{Along, Branch, Watch};
use super::force_delete::{check_runs, close, stop_first};
use super::*;
use ruca_sessions::{Uuid, chat::archive_script::Failed};
use std::sync::Arc;

/// What the dialog opens with.
pub(crate) type Look = (Removal, Box<Along>);

/// A deletion that goes on. The window waits for it.
pub(crate) struct Deletion {
    project: Project,
    path: PathBuf,
    pub(super) watch: Arc<Watch>,
    job: Job<Done>,
}

/// The worktrees that are gone, also when it ended early, and what became of the branch of the
/// one that was chosen.
type Done = (Vec<PathBuf>, io::Result<Option<Branch>>);

/// What Delete all takes besides the worktree itself.
#[derive(Default)]
pub(super) struct Below {
    pub worktrees: usize,
    terminals: usize,
}

impl Below {
    pub(super) fn go_too(&self, along: &Along) -> String {
        let mut text = format!(
            "Delete all also removes {} from disk",
            plural(self.worktrees, "child workspace", "child workspaces")
        );
        if self.terminals > 0 {
            let terminals = plural(self.terminals, "open terminal", "open terminals");
            text += &format!(" and stops {terminals} in there");
        }
        let stay = match along.also() {
            Some(_) => ". Their branches and all commits stay in the repository.",
            None => ". The branches and commits stay in the repository.",
        };
        text + stay
    }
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
    /// The worktree whose editor holds unsaved edits.
    unsaved: Option<PathBuf>,
    /// The archive script to run in each worktree before it goes.
    script: Option<String>,
    watch: Arc<Watch>,
    gone: Vec<PathBuf>,
}

const CHANGED: &str = "It changed since it was chosen for deletion: open the dialog again.";

impl Worker {
    /// Deletes a worktree that has children: with `delete_all` they go first, each as it
    /// would be deleted alone, else they are detached and stay as workspaces of their own.
    fn with_children(&mut self, plan: Removal, delete_all: bool) -> io::Result<()> {
        let path = &plan.workspace.path;
        // Every worktree is checked before any is touched.
        let checked = || {
            self.still_chosen(&plan)?;
            if delete_all {
                self.check_below(&plan.children)?;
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
            // They go deepest first.
            self.delete_below(&plan.children)?;
        } else {
            for child in &plan.children {
                self.store.set_parent(&self.project, child, None)?;
            }
        }
        // Read again: with its children gone or detached, it can go as any other, as long as
        // it is still the checkout that was chosen.
        let again = self.store.preview_removal(&self.project, path)?;
        if again.workspace != plan.workspace {
            return Err(io::Error::other(CHANGED));
        }
        if !again.removable {
            return Err(io::Error::other(
                "It still cannot be deleted: resolve what holds it.",
            ));
        }
        self.delete(&again, None)
    }

    /// Refuses unless the worktree is still the one chosen, with the same children, and nothing
    /// but them holding it, unsaved edits included.
    fn still_chosen(&self, plan: &Removal) -> io::Result<()> {
        let path = &plan.workspace.path;
        let now = self.store.preview_removal(&self.project, path)?;
        let (mut was, mut is) = (plan.children.clone(), now.children);
        was.sort();
        is.sort();
        if now.workspace != plan.workspace || was != is {
            return Err(io::Error::other(CHANGED));
        }
        if !now.removable_without_children || self.unsaved.as_ref() == Some(path) {
            return Err(io::Error::other(
                "It cannot go as it is: it holds uncommitted, ignored or unsaved work, is locked, pinned or on no branch, or holds submodules or other checkouts. Resolve it, then delete again.",
            ));
        }
        self.unused(path)
    }

    /// Refuses when a worktree below holds what deleting it would lose, or is otherwise held:
    /// as the store judges, and with unsaved edits in the editor.
    fn check_below(&self, children: &[PathBuf]) -> io::Result<()> {
        for child in children {
            let plan = self.store.preview_removal(&self.project, child)?;
            if !plan.removable_without_children || self.unsaved.as_ref() == Some(child) {
                return Err(io::Error::other(format!(
                    "{} cannot go as it is: it holds uncommitted, ignored or unsaved work, is locked, pinned or on no branch, or holds submodules or other checkouts. Resolve it, then delete again.",
                    child.display()
                )));
            }
            self.unused(child)?;
            self.check_below(&plan.children)?;
        }
        Ok(())
    }

    /// Deletes the worktrees below, each after its own children.
    fn delete_below(&mut self, children: &[PathBuf]) -> io::Result<()> {
        for child in children {
            let plan = self.store.preview_removal(&self.project, child)?;
            self.delete_below(&plan.children)?;
            let plan = self.store.preview_removal(&self.project, child)?;
            if !plan.removable {
                return Err(io::Error::other(format!(
                    "{} cannot be deleted: resolve what holds it, then delete again.",
                    child.display()
                )));
            }
            self.delete(&plan, self.script.clone())?;
        }
        Ok(())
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
        if let Some(script) = script {
            let still = |when: &str| -> io::Result<()> {
                let now = self.store.preview_removal(&self.project, path)?;
                if now.removable && now.workspace == plan.workspace {
                    return Ok(());
                }
                let why = format!("it changed {when}. Open the dialog again to see what is there");
                Err(kept(path, &io::Error::other(why)))
            };
            // It does not run for a deletion that is refused.
            still("since it was chosen")?;
            self.watch.run(&script, &self.project, path)?;
            still("while the archive script ran")?;
        }
        stop_first(&self.sessions, self.shown(path), || {
            let now = self.store.preview_removal(&self.project, path)?;
            Ok(now.removable && now.workspace.head == plan.workspace.head)
        })
        .map_err(|e| kept(path, &e))?;
        self.store
            .remove_linked_worktree(&self.project, path, head)?;
        self.gone.push(path.clone());
        Ok(())
    }
}

fn kept(path: &Path, why: &io::Error) -> io::Error {
    io::Error::other(format!("{} was not deleted: {why}.", path.display()))
}

impl Desktop {
    /// Looks up what a worktree chosen for deletion holds. The dialog opens with the answer.
    pub(super) fn look_before_deleting(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.look(ctx, path, None);
    }

    /// The same after its archive script `failed`.
    pub(super) fn look(&mut self, ctx: &egui::Context, path: PathBuf, failed: Option<Failed>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let store = self.store.clone();
        let trusted = along::trusted(&self.settings, &project);
        // In place of the look at another worktree.
        self.removal = Some((
            project.clone(),
            Job::start(ctx, move || {
                let plan = store.preview_removal(&project, &path)?;
                let along = Along::look(&store, &project, &plan, trusted.as_deref(), failed);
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
        along: Box<Along>,
    ) -> io::Result<()> {
        let path = plan.workspace.path.clone();
        if children.is_none() && self.unsaved_in(&path) {
            self.prompt = Some(Prompt::Delete(plan, None, along));
            return Err(io::Error::other(
                "Save or discard your edits in this worktree first.",
            ));
        }
        let Some(project) = self.project.clone() else {
            return Err(io::Error::other("No project is open."));
        };
        let agreed = along.agreed(&mut self.settings, &project);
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
            unsaved: self.workspace.clone().filter(|_| self.has_edits()),
            gone: vec![],
        };
        let job = Job::start(ctx, move || {
            let result = match children {
                Some(delete_all) => worker.with_children(plan, delete_all),
                None => worker.delete(&plan, worker.script.clone()),
            };
            let result = result.map(|()| agreed.branch(&worker.store, &worker.project));
            Ok((worker.gone, result))
        });
        self.deletion = Some(Deletion {
            project,
            path,
            watch,
            job,
        });
        Ok(())
    }

    /// Shows a deletion that goes on, over everything else: its worktree may be the open one.
    /// Takes in one that ended.
    pub(super) fn deletion_dialog(&mut self, ctx: &egui::Context) -> bool {
        self.poll_kept_branch(ctx);
        let Some(deletion) = &self.deletion else {
            return false;
        };
        let Some(result) = deletion.job.poll() else {
            egui::Modal::new("worktree-deletion".into())
                .frame(controls::dialog_frame(ctx))
                .show(ctx, |ui| {
                    ui.set_width(420.0);
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(14.0));
                        ui.heading("Deleting worktree…");
                    });
                    ui.monospace(deletion.path.display().to_string());
                    deletion.watch.show(ui);
                });
            return true;
        };
        let (project, path) = (deletion.project.clone(), deletion.path.clone());
        self.deletion = None;
        let (gone, result) = result.unwrap_or_else(|e| (vec![], Err(e)));
        for path in &gone {
            self.let_go(path);
            self.card_notices.remove(path);
        }
        match result.map_err(|e| e.downcast::<Failed>()) {
            Ok(None) => (),
            Ok(Some(branch)) => self.tell_branch(ctx, &project, branch),
            Err(Ok(failed)) => self.script_failed(ctx, path, failed),
            // A failure is told on its card, as Orca's.
            Err(Err(e)) => {
                self.card_notices.insert(path, e.to_string());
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

    /// The worktrees below this one, at any depth, and their open terminals.
    pub(super) fn below(&self, plan: &Removal) -> Below {
        let parents: BTreeMap<&Path, &Path> = self
            .metadata
            .iter()
            .filter_map(|(path, meta)| Some((&**path, meta.parent.as_deref()?)))
            .collect();
        let mut below = plan.children.clone();
        for w in self.workspaces.iter().chain(&self.archived) {
            if !below.contains(&w.path)
                && plan
                    .children
                    .iter()
                    .any(|child| descends_from(&w.path, child, &parents))
            {
                below.push(w.path.clone());
            }
        }
        Below {
            worktrees: below.len(),
            terminals: below
                .iter()
                .map(|path| self.held_in(path).terminals.len())
                .sum(),
        }
    }

    /// Whether this worktree is being deleted. Its files go one by one.
    pub(crate) fn deletes(&self, path: &Path) -> bool {
        self.cleanup.deletes(path) || self.deletion.as_ref().is_some_and(|d| d.path == path)
    }

    /// Whether a deletion from the dialog goes on, which a closing window would leave half done.
    pub(crate) fn deleting_worktree(&self) -> bool {
        self.deletion.is_some()
            || matches!(&self.prompt, Some(Prompt::Delete(_, Some(force), _)) if force.deleting())
            || self.kept_branch.as_ref().is_some_and(KeptBranch::deleting)
    }

    /// Lets every kind of deletion end when no frame will come any more, and lets go of what
    /// is gone, for the last save.
    pub(crate) fn finish_deletion(&mut self) {
        self.stop_archive_scripts();
        self.finish_kept_branch();
        let mut gone = Vec::from_iter(self.cleanup.finish());
        if let Some(deletion) = self.deletion.take()
            && let Some(Ok((paths, _))) = deletion.job.settle(std::time::Duration::MAX)
        {
            gone.extend(paths);
        }
        if let Some(Prompt::Delete(plan, Some(force), _)) = &self.prompt
            && force.finish()
        {
            gone.push(plan.workspace.path.clone());
        }
        for path in &gone {
            self.let_go(path);
        }
    }
}

#[cfg(test)]
mod tests;
