//! The ordinary deletion of a worktree, off the UI thread: by itself, with its children, or
//! after its children were detached.
use super::force_delete::{check_runs, close, stop_first};
use super::*;
use ruca_sessions::Uuid;

/// A deletion that goes on. The window waits for it.
pub(crate) struct Deletion {
    path: PathBuf,
    job: Job<Done>,
}

/// The worktrees that are gone, also when it ended early.
type Done = (Vec<PathBuf>, io::Result<()>);

/// What Delete all takes besides the worktree itself.
#[derive(Default)]
pub(super) struct Below {
    pub worktrees: usize,
    terminals: usize,
}

impl Below {
    pub(super) fn go_too(&self) -> String {
        let mut text = format!(
            "Delete all also removes {} from disk",
            plural(self.worktrees, "child workspace", "child workspaces")
        );
        if self.terminals > 0 {
            let terminals = plural(self.terminals, "open terminal", "open terminals");
            text += &format!(" and stops {terminals} in there");
        }
        text + ". The branches and commits stay in the repository."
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
    gone: Vec<PathBuf>,
}

impl Worker {
    /// Deletes a worktree that has children: with `delete_all` they go first, each as it
    /// would be deleted alone, else they are detached and stay as workspaces of their own.
    fn with_children(&mut self, plan: Removal, delete_all: bool) -> io::Result<()> {
        // The worktree chosen is still the one there before its children are touched.
        let unchanged = |plan_now: &Removal| plan_now.workspace.head == plan.workspace.head;
        let changed = || {
            io::Error::other("It changed since it was chosen for deletion: open the dialog again.")
        };
        let path = &plan.workspace.path;
        // Before any child is touched, the worktree is read again: still the one chosen, with
        // the same children, and nothing but them holding it, unsaved edits included.
        let now = self.store.preview_removal(&self.project, path)?;
        let same_children = {
            let (mut was, mut is) = (plan.children.clone(), now.children.clone());
            was.sort();
            is.sort();
            was == is
        };
        if !unchanged(&now) || !same_children {
            return Err(changed());
        }
        if !now.removable_without_children || self.unsaved.as_ref() == Some(path) {
            return Err(io::Error::other(
                "It cannot go as it is: it holds uncommitted, ignored or unsaved work, is locked, pinned or on no branch, or holds other checkouts. Resolve it, then delete again.",
            ));
        }
        self.unused(path)?;
        if delete_all {
            // Every worktree below is checked before any is touched, then they go deepest first.
            self.check_below(&plan.children)?;
            self.delete_below(&plan.children)?;
        } else {
            for child in &plan.children {
                self.store.set_parent(&self.project, child, None)?;
            }
        }
        // Read again: with its children gone or detached, it can go as any other, as long as
        // it is still the checkout that was chosen.
        let again = self.store.preview_removal(&self.project, path)?;
        if !unchanged(&again) {
            return Err(changed());
        }
        if !again.removable {
            return Err(io::Error::other(
                "It still cannot be deleted: resolve what holds it.",
            ));
        }
        self.delete(&again)
    }

    /// Refuses when a worktree below holds what deleting it would lose, or is otherwise held:
    /// as the store judges, and with unsaved edits in the editor.
    fn check_below(&self, children: &[PathBuf]) -> io::Result<()> {
        for child in children {
            let plan = self.store.preview_removal(&self.project, child)?;
            if !plan.removable_without_children || self.unsaved.as_ref() == Some(child) {
                return Err(io::Error::other(format!(
                    "{} cannot go as it is: it holds uncommitted, ignored or unsaved work, is locked, pinned or on no branch, or holds other checkouts. Resolve it, then delete again.",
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
            self.delete(&plan)?;
        }
        Ok(())
    }

    fn shown(&self, path: &Path) -> &[Uuid] {
        self.shown.get(path).map_or(&[], |ids| ids)
    }

    fn unused(&self, path: &Path) -> io::Result<()> {
        check_runs(&self.sessions, path, self.shown(path)).map_err(|e| kept(path, &e))
    }

    fn delete(&mut self, plan: &Removal) -> io::Result<()> {
        let path = &plan.workspace.path;
        let Some(head) = &plan.workspace.head else {
            return Err(io::Error::other(
                "The worktree has no commit to check against.",
            ));
        };
        // A chat or a terminal elsewhere may work in it, and none starts while it goes.
        let _closed = close(&self.store, &self.sessions, path, self.shown(path))
            .map_err(|e| kept(path, &e))?;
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
        let Some(project) = self.project.clone() else {
            return;
        };
        let store = self.store.clone();
        // In place of the look at another worktree.
        self.removal = Some((
            project.clone(),
            Job::start(ctx, move || store.preview_removal(&project, &path)),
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
            Ok(plan) if asks => self.prompt = Some(Prompt::Delete(plan, None)),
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
    ) -> io::Result<()> {
        let path = plan.workspace.path.clone();
        if children.is_none() && self.unsaved_in(&path) {
            self.prompt = Some(Prompt::Delete(plan, None));
            return Err(io::Error::other(
                "Save or discard your edits in this worktree first.",
            ));
        }
        let Some(project) = self.project.clone() else {
            return Err(io::Error::other("No project is open."));
        };
        let mut worker = Worker {
            store: self.store.clone(),
            sessions: self.sessions.clone(),
            project,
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
                None => worker.delete(&plan),
            };
            Ok((worker.gone, result))
        });
        self.deletion = Some(Deletion { path, job });
        Ok(())
    }

    /// Shows a deletion that goes on, over everything else: its worktree may be the open one.
    /// Takes in one that ended.
    pub(super) fn deletion_dialog(&mut self, ctx: &egui::Context) -> bool {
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
                });
            return true;
        };
        let path = deletion.path.clone();
        self.deletion = None;
        let (gone, result) = result.unwrap_or_else(|e| (vec![], Err(e)));
        for path in &gone {
            self.let_go(path);
            self.card_notices.remove(path);
        }
        // A failure is told on its card, as Orca's.
        if let Err(e) = result {
            self.card_notices.insert(path, e.to_string());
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
            || matches!(&self.prompt, Some(Prompt::Delete(_, Some(force))) if force.deleting())
    }

    /// Lets every kind of deletion end when no frame will come any more, and lets go of what
    /// is gone, for the last save.
    pub(crate) fn finish_deletion(&mut self) {
        let mut gone = Vec::from_iter(self.cleanup.finish());
        if let Some(deletion) = self.deletion.take()
            && let Some(Ok((paths, _))) = deletion.job.settle(std::time::Duration::MAX)
        {
            gone.extend(paths);
        }
        if let Some(Prompt::Delete(plan, Some(force))) = &self.prompt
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
