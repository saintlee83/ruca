//! What Command-Z takes back in the explorer and Redo does again. As in Orca these are the last
//! fifty changes in the open workspace, and they end when another one opens.
use super::put_back::{Moved, Trashed, standing};
use super::{Desktop, Path, PathBuf, Prompt};
use crate::explorer::copy::Identity;
use crate::toast;
use cap_std::{fs::Dir, time::SystemTime};
use eframe::egui;

/// Orca's `MAX_STEPS`.
const MOST: usize = 50;

/// An entry put back from the trash, and what stood there right after unless that could not be
/// read.
pub(super) type Restored = (PathBuf, Option<(Identity, Option<SystemTime>)>);

#[derive(Clone)]
pub(crate) enum Step {
    Moved(Moved),
    Trashed(Vec<Trashed>),
    /// Only Redo has these.
    Restored(Vec<Restored>),
}

impl Step {
    /// Whether `done` is this one taken back, and not another change.
    fn taken_back_by(&self, done: &Step) -> bool {
        match (self, done) {
            (Self::Moved(of), Self::Moved(done)) => done.was == of.now && done.now == of.was,
            (Self::Restored(of), Self::Trashed(done)) => done
                .iter()
                .all(|item| of.iter().any(|(at, _)| *at == item.path)),
            _ => false,
        }
    }
}

#[derive(Default)]
pub(crate) struct History {
    /// The workspace, and the folder that was at its path.
    made_in: Option<(PathBuf, Identity)>,
    past: Vec<Step>,
    future: Vec<Step>,
    /// The change under way or the open dialog is the next step: a redo, or else an undo.
    pub(super) asked: Option<bool>,
    /// That step, until its dialog closes: the dialog can outlast the list, and the first try.
    under_way: Option<Step>,
    /// What was gone when it was last to be moved back.
    pub(super) gone: Option<PathBuf>,
}

impl History {
    fn stack(&mut self, redo: bool) -> &mut Vec<Step> {
        if redo {
            &mut self.future
        } else {
            &mut self.past
        }
    }

    fn next(&self, redo: bool) -> Option<&Step> {
        let stack = if redo { &self.future } else { &self.past };
        stack.last()
    }

    /// The exact path that the step under way gives an entry back.
    pub(super) fn asked_for(&self, now: &Path) -> Option<&PathBuf> {
        match self.under_way.as_ref()? {
            Step::Moved(moved) if moved.now == now => Some(&moved.was),
            _ => None,
        }
    }

    /// What the open dialog deletes if it is Redo's.
    pub(super) fn deletes_again(&self) -> &[Restored] {
        match &self.under_way {
            Some(Step::Restored(rows)) => rows,
            _ => &[],
        }
    }

    /// Whether a folder is among that. Only a file is known to be as Undo put it back.
    pub(crate) fn deletes_a_folder_again(&self) -> bool {
        let folder = |(_, stood): &Restored| matches!(stood, Some((_, None)));
        self.deletes_again().iter().any(folder)
    }

    /// The dialog that carries out `step`, or the change itself, begins.
    pub(super) fn begin(&mut self, redo: bool, step: Step) {
        self.asked = Some(redo);
        self.under_way = Some(step);
    }

    /// A dialog that was cancelled carries out no step.
    pub(super) fn closed(&mut self) {
        self.asked = None;
        self.under_way = None;
    }

    /// Nothing before this can be undone or redone. An open dialog keeps to what it was opened for.
    pub(crate) fn end(&mut self) {
        *self = Self {
            under_way: self.under_way.take(),
            ..Default::default()
        };
    }

    /// Adds a change that was made. One that carried out the next step goes to the other side,
    /// and after any other there is nothing to redo.
    pub(crate) fn add(&mut self, workspace: &Path, root: Identity, step: Step) {
        let made_in = Some((workspace.to_owned(), root));
        if self.made_in != made_in {
            self.end();
            self.made_in = made_in;
        }
        let redo = self.asked.take();
        let next = redo.and_then(|redo| self.next(redo));
        if let Some(redo) = redo.filter(|_| next.is_some_and(|next| next.taken_back_by(&step))) {
            self.leave_out(redo);
            self.stack(!redo).push(step);
        } else {
            self.future.clear();
            self.push_past(step);
        }
    }

    fn push_past(&mut self, step: Step) {
        self.past.push(step);
        if self.past.len() > MOST {
            self.past.remove(0);
        }
    }

    pub(super) fn leave_out(&mut self, redo: bool) {
        self.stack(redo).pop();
    }

    /// The last deletion is on its way back. What came back is told at the end.
    pub(super) fn putting_back(&mut self) {
        self.past.pop();
        self.future.push(Step::Restored(vec![]));
    }

    /// `left` are the items still in the trash. A change made meanwhile has cleared what could be
    /// done again.
    pub(super) fn put_back(&mut self, restored: Vec<Restored>, left: Vec<Trashed>) {
        if self.future.pop().is_some() && !restored.is_empty() {
            self.future.push(Step::Restored(restored));
        }
        if !left.is_empty() {
            self.push_past(Step::Trashed(left));
        }
    }

    /// Ruca itself saved what `was` at `path`, which made it another entry.
    pub(crate) fn saved(&mut self, path: &Path, was: Identity, is: Identity) {
        for step in self.past.iter_mut().chain(&mut self.future) {
            if let Step::Moved(moved) = step
                && moved.now == path
                && moved.entry == Some(was)
            {
                moved.entry = Some(is);
            }
        }
    }

    /// Lets go of the changes in a workspace that Ruca no longer has.
    pub(crate) fn forget(&mut self, workspace: &Path) {
        if self.made_in.as_ref().is_some_and(|(at, _)| at == workspace) {
            self.end();
        }
    }
}

impl Desktop {
    /// The next step, unless it was made in another folder that was at the same path.
    fn tree_step(&self, redo: bool) -> Option<&Step> {
        let (made_in, id) = self.tree_history.made_in.as_ref()?;
        let tree = self.explorer.as_ref()?;
        let here = self.workspace.as_ref() == Some(made_in) && tree.id == *id;
        self.tree_history.next(redo).filter(|_| here)
    }

    /// Whether Command-Z has a change of the open workspace's explorer to undo.
    pub(crate) fn tree_can_undo(&self) -> bool {
        self.tree_step(false).is_some()
    }

    pub(crate) fn tree_can_redo(&self) -> bool {
        self.tree_step(true).is_some()
    }

    /// Takes the last change back, or does the last one taken back again. One that is refused can
    /// be tried again.
    pub(super) fn take_step(&mut self, ctx: &egui::Context, redo: bool) {
        // The next one can depend on what is still under way.
        if self.putting_back.is_some() || self.trashing.is_some() {
            return;
        }
        if let Some(workspace) = &self.workspace
            && let Err(e) = ruca_workspace::reach::answers(workspace)
        {
            self.error = Some(e.to_string());
            return;
        }
        match self.tree_step(redo).cloned() {
            Some(Step::Moved(moved)) => self.move_back(ctx, moved, redo),
            Some(Step::Trashed(items)) => self.put_back(ctx, items),
            Some(Step::Restored(rows)) => self.trash_again(rows),
            None => {}
        }
    }

    /// Nothing goes to the trash without the dialog that names it, so this only opens that one.
    fn trash_again(&mut self, rows: Vec<Restored>) {
        let (Some(workspace), Some(explorer)) = (&self.workspace, &self.explorer) else {
            return;
        };
        let kept = rows
            .iter()
            .find_map(|(path, _)| changed(&explorer.root, &rows, path));
        if kept.is_some() {
            self.error = kept;
            self.tree_history.leave_out(true);
            return;
        }
        let paths = rows.iter().map(|(path, _)| path.clone()).collect();
        self.prompt = trash_prompt(workspace, paths);
        self.tree_history.begin(true, Step::Restored(rows));
    }
}

/// Why Redo leaves `path` alone if it is no longer as Undo put it back.
pub(super) fn changed(root: &Dir, restored: &[Restored], path: &Path) -> Option<String> {
    let (_, stood) = restored.iter().find(|(at, _)| at == path)?;
    let same = stood.is_some() && standing(root, path).ok() == *stood;
    (!same).then(|| {
        format!(
            "Redo does not delete {}: it changed after Undo put it back. Delete it yourself if it should go.",
            path.display()
        )
    })
}

/// Says what a step did, in the place of what the one before it did.
pub(super) fn tell(ctx: &egui::Context, text: String) {
    let card = toast::Card::default();
    toast::card(ctx, "explorer-step", text, "", None, card, toast::STAYS);
}

/// The question before `paths` go to the trash.
pub(super) fn trash_prompt(workspace: &Path, mut paths: Vec<PathBuf>) -> Option<Prompt> {
    let workspace = workspace.to_owned();
    match paths.len() {
        0 => None,
        1 => Some(Prompt::Trash {
            workspace,
            path: paths.remove(0),
        }),
        _ => Some(Prompt::TrashMany { workspace, paths }),
    }
}

#[cfg(test)]
mod tests;
