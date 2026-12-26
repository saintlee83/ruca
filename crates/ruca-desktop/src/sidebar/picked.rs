//! Orca's several workspaces selected in the list, by Command or Ctrl and Shift clicks. What
//! is picked never outlives the card it was picked on.
use super::*;
use std::collections::BTreeSet;

/// Its project, its folder and its branch: another branch there is another workspace.
pub(super) type Pick = (PathBuf, PathBuf, Option<String>);
/// One of its cards: a pinned workspace can have a second one in its own lane.
pub(super) type Place = (Pick, bool);

#[derive(Clone, Default)]
pub(crate) struct Picked {
    cards: BTreeSet<Pick>,
    /// Where a range starts: the card clicked last.
    anchor: Option<Place>,
}

/// A card in the order of the list.
pub(super) struct Shown<'a> {
    pub project: &'a Project,
    pub workspace: &'a Workspace,
    pub repeated: bool,
}

impl Shown<'_> {
    fn is(&self, (project, path, branch): &Pick) -> bool {
        self.project.path == *project
            && self.workspace.path == *path
            && self.workspace.branch == *branch
    }

    pub fn pick(&self) -> Pick {
        (
            self.project.path.clone(),
            self.workspace.path.clone(),
            self.workspace.branch.clone(),
        )
    }

    pub fn place(&self) -> Place {
        (self.pick(), self.repeated)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Gesture {
    /// Without a modifier: nothing stays picked.
    Plain,
    Toggle,
    Range,
}

impl Gesture {
    pub fn of(ui: &Ui) -> Self {
        match ui.input(|i| i.modifiers) {
            m if m.shift => Self::Range,
            m if m.command => Self::Toggle,
            _ => Self::Plain,
        }
    }
}

/// Only a linked worktree can be deleted.
pub(super) fn pickable(project: &Project, workspace: &Workspace) -> bool {
    project.kind == ProjectKind::Git && !workspace.is_main
}

impl Picked {
    /// Whether the menu of this card is about all of them.
    pub(super) fn several_with(&self, card: &Shown) -> bool {
        self.cards.len() > 1 && self.has(card)
    }

    pub(super) fn has(&self, card: &Shown) -> bool {
        self.cards.iter().any(|pick| card.is(pick))
    }

    pub(super) fn count(&self) -> usize {
        self.cards.len()
    }

    /// Follows a click on a card, and drops what is not shown now.
    pub(super) fn follow(&mut self, shown: &[Shown], clicked: Option<(Place, Gesture)>) {
        if self.cards.is_empty() && self.anchor.is_none() && clicked.is_none() {
            return;
        }
        let there = |(pick, repeated): &Place| {
            let mut cards = shown.iter();
            cards.position(|card| card.is(pick) && card.repeated == *repeated)
        };
        self.cards
            .retain(|pick| shown.iter().any(|card| card.is(pick)));
        let anchor = self.anchor.as_ref().and_then(there);
        if anchor.is_none() {
            self.anchor = None;
        }
        let Some((at, gesture)) =
            clicked.and_then(|(place, gesture)| Some((there(&place)?, gesture)))
        else {
            return;
        };
        match gesture {
            Gesture::Plain => self.cards.clear(),
            Gesture::Toggle => {
                let card = &shown[at];
                let pick = card.pick();
                if !self.cards.remove(&pick) && pickable(card.project, card.workspace) {
                    self.cards.insert(pick);
                }
            }
            Gesture::Range => {
                let from = anchor.unwrap_or(at);
                self.cards = shown[from.min(at)..=from.max(at)]
                    .iter()
                    .filter(|card| pickable(card.project, card.workspace))
                    .map(Shown::pick)
                    .collect();
            }
        }
        // As in Orca, the next range starts where this one did.
        if gesture != Gesture::Range || anchor.is_none() {
            self.anchor = Some(shown[at].place());
        }
    }

    /// The folders and branches, for the review.
    pub(super) fn chosen(&self) -> BTreeMap<PathBuf, Option<String>> {
        let picks = self.cards.iter();
        picks
            .map(|(_, path, branch)| (path.clone(), branch.clone()))
            .collect()
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

/// Whether the pointer went down in the window beside `list`, where Orca's selection ends.
/// A menu or a dialog over it is not beside it. To be asked on every frame that draws the list.
pub(crate) fn left(ui: &Ui, name: &str, list: Rect) -> bool {
    // A press is on what was drawn before it: the list can move in the frame that hears of it.
    let list = ui.interact(list, egui::Id::new(name), Sense::hover());
    ui.input(|i| i.pointer.any_pressed())
        && !list.contains_pointer()
        && ui
            .ctx()
            .pointer_interact_pos()
            .is_some_and(|pos| ui.ctx().layer_id_at(pos) == Some(ui.layer_id()))
}

#[cfg(test)]
mod tests;
