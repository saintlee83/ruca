//! Moving a pane through its tab from its menu, for those who do not drag it.

use super::{Action, Split};
use crate::controls::{self, menu_row};
use crate::icons::Icon;
use eframe::egui::{Ui, containers::menu::SubMenuButton};
use ruca_sessions::Uuid;

/// Below rather than beside, and before rather than after.
pub type Side = (bool, bool);

/// What a pane is put at a side of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Goal {
    Pane(Uuid),
    /// All other panes of the tab.
    Rest,
}

/// What a pane's menu can do with it in its tab.
pub enum Move {
    To(Goal, Side),
    /// Into a tab of its own.
    Out,
}

const SIDES: [(&str, Icon, Side); 4] = [
    ("Left", Icon::ArrowLeft, (false, true)),
    ("Right", Icon::ArrowRight, (false, false)),
    ("Up", Icon::ArrowUp, (true, true)),
    ("Down", Icon::ArrowDown, (true, false)),
];

impl<T> Split<T> {
    /// The branches above the leaf `at` matches, the nearest first: their direction, whether the
    /// leaf is in the second side, and the other side.
    fn above(&self, at: &impl Fn(&T) -> bool) -> Option<Vec<(bool, bool, &Self)>> {
        match self {
            Self::Leaf(leaf) => at(leaf).then(Vec::new),
            Self::Branch {
                down,
                first,
                second,
                ..
            } => [(first, second, false), (second, first, true)]
                .into_iter()
                .find_map(|(side, other, last)| {
                    let mut above = side.above(at)?;
                    above.push((*down, last, &**other));
                    Some(above)
                }),
        }
    }

    /// Moves the leaf `at` matches to this side of all the others.
    pub fn at_edge(self, at: &impl Fn(&T) -> bool, (down, before): Side) -> Self {
        match self.remove(at) {
            (Some(rest), Some(moved)) => {
                let (moved, rest) = (Box::new(Self::Leaf(moved)), Box::new(rest));
                let (first, second) = if before { (moved, rest) } else { (rest, moved) };
                Self::Branch {
                    down,
                    ratio: Default::default(),
                    first,
                    second,
                }
            }
            (Some(tree), None) => tree,
            (None, moved) => Self::Leaf(moved.expect("a tree has a leaf")),
        }
    }
}

impl Split<Uuid> {
    /// Where one step in this direction takes the pane: past the nearest one there, or else
    /// along the edge of the whole tab. None if it has that edge already.
    pub(super) fn step(&self, pane: Uuid, (down, before): Side) -> Option<Goal> {
        let above = self.above(&|id| *id == pane)?;
        let there = above
            .iter()
            .find(|(d, last, _)| *d == down && *last == before);
        let Some((.., mut near)) = there.copied() else {
            let fills = above.iter().all(|(d, ..)| *d == down);
            return (!fills).then_some(Goal::Rest);
        };
        loop {
            near = match near {
                Self::Leaf(id) => return Some(Goal::Pane(*id)),
                Self::Branch {
                    down: d, second, ..
                } if *d == down && before => second,
                Self::Branch { first, .. } => first,
            };
        }
    }
}

/// The part of a pane's menu that moves it, `layout` being the panes of its tab.
pub(super) fn menu(ui: &mut Ui, pane: Uuid, layout: &Split<Uuid>, action: &mut Option<Action>) {
    let button = menu_row(ui, Icon::GripVertical, "Move Pane");
    let button = button.right_text(SubMenuButton::RIGHT_ARROW);
    SubMenuButton::from_button(button).ui(ui, |ui| {
        for (label, icon, side) in SIDES {
            let goal = layout.step(pane, side);
            let row = menu_row(ui, icon, label);
            if ui.add_enabled(goal.is_some(), row).clicked() {
                *action = goal.map(|goal| Action::Move(Move::To(goal, side)));
                ui.close();
            }
        }
        ui.separator();
        if controls::menu_item(ui, Icon::Plus, "To New Tab").clicked() {
            *action = Some(Action::Move(Move::Out));
            ui.close();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: Side = (false, true);
    const RIGHT: Side = (false, false);
    const UP: Side = (true, true);
    const DOWN: Side = (true, false);

    fn shape(split: &Split<Uuid>) -> String {
        match split {
            Split::Leaf(id) => id.as_u128().to_string(),
            Split::Branch {
                down,
                first,
                second,
                ..
            } => {
                let line = if *down { '/' } else { '|' };
                format!("({}{line}{})", shape(first), shape(second))
            }
        }
    }

    #[test]
    fn a_step_takes_a_pane_past_its_neighbour_or_along_the_edge_of_the_tab() {
        let id = Uuid::from_u128;
        let is = |n| move |leaf: &Uuid| *leaf == Uuid::from_u128(n);
        let (row, _) = Split::Leaf(id(1)).insert(&is(1), false, id(2));
        let (row, _) = row.insert(&is(2), false, id(3));
        let (mixed, _) = Split::Leaf(id(1)).insert(&is(1), false, id(2));
        let (mixed, _) = mixed.insert(&is(2), true, id(3));
        assert_eq!(shape(&row), "(1|(2|3))");
        assert_eq!(shape(&mixed), "(1|(2/3))");
        for (tree, pane, side, then) in [
            (&row, 1, LEFT, None),
            (&row, 1, RIGHT, Some("((2|1)|3)")),
            (&row, 1, DOWN, Some("((2|3)/1)")),
            (&row, 1, UP, Some("(1/(2|3))")),
            (&row, 3, LEFT, Some("(1|(3|2))")),
            (&row, 3, RIGHT, None),
            (&mixed, 1, RIGHT, Some("((2|1)/3)")),
            (&mixed, 2, RIGHT, Some("((1|3)|2)")),
            (&mixed, 2, LEFT, Some("((2|1)|3)")),
            (&mixed, 2, UP, Some("(2/(1|3))")),
            (&mixed, 2, DOWN, Some("(1|(3/2))")),
            (&mixed, 9, DOWN, None),
            (&Split::Leaf(id(1)), 1, DOWN, None),
        ] {
            let goal = tree.step(id(pane), side);
            let moved = goal.map(|goal| match goal {
                Goal::Pane(to) => tree.clone().place(&is(pane), &|id| *id == to, side),
                Goal::Rest => tree.clone().at_edge(&is(pane), side),
            });
            let moved = moved.as_ref().map(shape);
            assert_eq!(moved.as_deref(), then, "{pane} {side:?}");
        }
        assert_eq!(shape(&row.clone().at_edge(&is(9), UP)), "(1|(2|3))");
        assert_eq!(shape(&Split::Leaf(id(1)).at_edge(&is(1), UP)), "1");
    }
}
