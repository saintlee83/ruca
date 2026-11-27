//! A terminal tab: one session, or sessions split into resizable panes.

use crate::controls;
use crate::icons::Icon;
use crate::terminal::{Link, Terminal};
use crate::theme;
use eframe::egui::{self, Align, Frame, Label, Layout, RichText, Ui};
use ruca_sessions::Uuid;

#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Split<T> {
    Leaf(T),
    Branch {
        /// The second pane sits below the first instead of to its right.
        down: bool,
        first: Box<Self>,
        second: Box<Self>,
    },
}

impl<T> Split<T> {
    pub fn leaves(&self) -> Vec<&T> {
        match self {
            Self::Leaf(leaf) => vec![leaf],
            Self::Branch { first, second, .. } => {
                let mut leaves = first.leaves();
                leaves.extend(second.leaves());
                leaves
            }
        }
    }

    pub fn leaves_mut(&mut self) -> Vec<&mut T> {
        match self {
            Self::Leaf(leaf) => vec![leaf],
            Self::Branch { first, second, .. } => {
                let mut leaves = first.leaves_mut();
                leaves.extend(second.leaves_mut());
                leaves
            }
        }
    }

    /// The same tree over another kind of leaf.
    pub fn map<U>(&self, leaf: &impl Fn(&T) -> U) -> Split<U> {
        match self {
            Self::Leaf(value) => Split::Leaf(leaf(value)),
            Self::Branch {
                down,
                first,
                second,
            } => Split::Branch {
                down: *down,
                first: Box::new(first.map(leaf)),
                second: Box::new(second.map(leaf)),
            },
        }
    }

    /// Rebuilds the tree from the leaves `leaf` keeps; a split with one side gone closes up.
    pub fn filter_map<U>(self, leaf: &mut impl FnMut(T) -> Option<U>) -> Option<Split<U>> {
        match self {
            Self::Leaf(value) => leaf(value).map(Split::Leaf),
            Self::Branch {
                down,
                first,
                second,
            } => match (first.filter_map(leaf), second.filter_map(leaf)) {
                (Some(first), Some(second)) => Some(Split::Branch {
                    down,
                    first: Box::new(first),
                    second: Box::new(second),
                }),
                (side, other) => side.or(other),
            },
        }
    }

    /// Splits the leaf `at` matches and puts `new` beside it. Hands `new` back when no leaf matches.
    pub fn insert(self, at: &impl Fn(&T) -> bool, down: bool, new: T) -> (Self, Option<T>) {
        match self {
            Self::Leaf(leaf) if at(&leaf) => (
                Self::Branch {
                    down,
                    first: Box::new(Self::Leaf(leaf)),
                    second: Box::new(Self::Leaf(new)),
                },
                None,
            ),
            leaf @ Self::Leaf(_) => (leaf, Some(new)),
            Self::Branch {
                down: direction,
                first,
                second,
            } => {
                let (first, new) = first.insert(at, down, new);
                let (second, new) = match new {
                    Some(new) => second.insert(at, down, new),
                    None => (*second, None),
                };
                (
                    Self::Branch {
                        down: direction,
                        first: Box::new(first),
                        second: Box::new(second),
                    },
                    new,
                )
            }
        }
    }

    /// Takes out the leaf `at` matches; its sibling takes over the space. `None` when nothing is left.
    pub fn remove(self, at: &impl Fn(&T) -> bool) -> (Option<Self>, Option<T>) {
        match self {
            Self::Leaf(leaf) if at(&leaf) => (None, Some(leaf)),
            leaf @ Self::Leaf(_) => (Some(leaf), None),
            Self::Branch {
                down,
                first,
                second,
            } => {
                let (first, removed) = first.remove(at);
                let Some(first) = first else {
                    return (Some(*second), removed);
                };
                let (second, removed) = match removed {
                    Some(removed) => (Some(*second), Some(removed)),
                    None => second.remove(at),
                };
                let rest = match second {
                    Some(second) => Self::Branch {
                        down,
                        first: Box::new(first),
                        second: Box::new(second),
                    },
                    None => first,
                };
                (Some(rest), removed)
            }
        }
    }
}

pub enum Action {
    Split {
        down: bool,
    },
    /// Ends the session, or only drops the pane when the session already ended.
    Stop,
    /// Starts the ended session's command again in the same pane.
    Restart,
    /// Opens a link the pane's program printed.
    Open(Link),
}

impl Split<Terminal> {
    pub fn title(&self) -> String {
        let leaves = self.leaves();
        match leaves.len() {
            1 => leaves[0].title.clone(),
            panes => format!("{} +{}", leaves[0].title, panes - 1),
        }
    }

    /// The pane the keyboard is in, or the first one.
    pub fn focused(&self) -> Uuid {
        let leaves = self.leaves();
        leaves.iter().find(|t| t.focused).unwrap_or(&leaves[0]).id()
    }

    /// Moves the keyboard to the next or the previous pane, wrapping at the ends.
    pub fn focus_step(&mut self, forward: bool) {
        let mut panes = self.leaves_mut();
        let count = panes.len();
        let current = panes.iter().position(|t| t.focused).unwrap_or(0);
        panes[(current + if forward { 1 } else { count - 1 }) % count].grab_focus();
    }

    /// The pane the keyboard is in, or the first one.
    pub fn focused_mut(&mut self) -> &mut Terminal {
        let mut panes = self.leaves_mut();
        let index = panes.iter().position(|t| t.focused).unwrap_or(0);
        panes.swap_remove(index)
    }

    /// Shows the panes. `commands` are the quick commands every pane offers.
    pub fn show(&mut self, ui: &mut Ui, commands: &[String]) -> Option<(Uuid, Action)> {
        match self {
            Self::Leaf(terminal) => pane(ui, terminal, commands),
            Self::Branch {
                down,
                first,
                second,
            } => {
                // Keyed by the pane that follows the divider, so sizes survive other splits.
                let id = egui::Id::new(("split", second.leaves()[0].id()));
                let a = if *down {
                    let space = ui.available_height();
                    egui::TopBottomPanel::top(id)
                        .frame(Frame::NONE)
                        .resizable(true)
                        .default_height(space / 2.0)
                        .height_range(60.0..=(space - 60.0).max(60.0))
                        .show_inside(ui, |ui| first.show(ui, commands))
                        .inner
                } else {
                    let space = ui.available_width();
                    egui::SidePanel::left(id)
                        .frame(Frame::NONE)
                        .resizable(true)
                        .default_width(space / 2.0)
                        .width_range(120.0..=(space - 120.0).max(120.0))
                        .show_inside(ui, |ui| first.show(ui, commands))
                        .inner
                };
                let b = egui::CentralPanel::default()
                    .frame(Frame::NONE)
                    .show_inside(ui, |ui| second.show(ui, commands))
                    .inner;
                a.or(b)
            }
        }
    }
}

fn pane(ui: &mut Ui, terminal: &mut Terminal, commands: &[String]) -> Option<(Uuid, Action)> {
    let p = theme::palette(ui.ctx());
    let mut action = None;
    // The terminal surface starts right under its bar.
    ui.spacing_mut().item_spacing.y = 0.0;
    controls::bar(ui, 26.0, 8.0, p.card, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let close = if terminal.ended {
                "Close pane"
            } else {
                "Stop session"
            };
            if controls::small_icon_button(ui, Icon::Close, close).clicked() {
                action = Some(Action::Stop);
            }
            if terminal.ended
                && controls::small_icon_button(ui, Icon::Refresh, "Restart session").clicked()
            {
                action = Some(Action::Restart);
            }
            if controls::small_icon_button(ui, Icon::SplitDown, "Split down").clicked() {
                action = Some(Action::Split { down: true });
            }
            if controls::small_icon_button(ui, Icon::SplitRight, "Split right").clicked() {
                action = Some(Action::Split { down: false });
            }
            if !commands.is_empty() && !terminal.ended {
                let menu = controls::small_icon_button(ui, Icon::Terminal, "Quick commands");
                egui::Popup::menu(&menu).show(|ui| {
                    for command in commands {
                        if ui.button(command).clicked() {
                            terminal.run(command);
                            ui.close();
                        }
                    }
                });
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(
                    Label::new(
                        RichText::new(&terminal.title)
                            .font(theme::mono(12.0))
                            .color(if terminal.focused {
                                p.foreground
                            } else {
                                p.muted_foreground
                            }),
                    )
                    .selectable(false)
                    .truncate(),
                );
            });
        });
    });
    if terminal.find.is_some() {
        find_bar(ui, terminal);
    }
    if let Some(link) = terminal.show(ui) {
        action = Some(Action::Open(link));
    }
    action.map(|action| (terminal.id(), action))
}

/// `terminal.search`: a line under the pane bar that steps through output holding the text.
fn find_bar(ui: &mut Ui, terminal: &mut Terminal) {
    let p = theme::palette(ui.ctx());
    let mut step = None;
    let mut close = false;
    controls::bar(ui, 30.0, 8.0, p.card, |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let field = ui.add(
            egui::TextEdit::singleline(terminal.find.get_or_insert_default())
                .hint_text("Find in terminal")
                .desired_width(220.0),
        );
        // The bar opens with the keyboard in it; Enter steps to older output, as a shell's
        // history search does, and Escape gives the keyboard back to the terminal.
        if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            step = Some(true);
            field.request_focus();
        } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            close = true;
        } else if !field.has_focus() && ui.memory(|m| m.focused().is_none()) {
            field.request_focus();
        }
        if controls::small_icon_button(ui, Icon::ArrowUp, "Older match").clicked() {
            step = Some(true);
        }
        if controls::small_icon_button(ui, Icon::ChevronDown, "Newer match").clicked() {
            step = Some(false);
        }
        if controls::small_icon_button(ui, Icon::Close, "Close find").clicked() {
            close = true;
        }
    });
    if let Some(older) = step {
        terminal.find_step(older);
    }
    if close {
        terminal.find = None;
        terminal.grab_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(split: &Split<u8>) -> String {
        match split {
            Split::Leaf(n) => n.to_string(),
            Split::Branch {
                down,
                first,
                second,
            } => format!(
                "({}{}{})",
                shape(first),
                if *down { '/' } else { '|' },
                shape(second)
            ),
        }
    }

    #[test]
    fn splitting_and_closing_panes_keeps_the_rest_in_place() {
        let is = |n: u8| move |leaf: &u8| *leaf == n;
        let (tree, rest) = Split::Leaf(1).insert(&is(1), false, 2);
        assert!(rest.is_none());
        let (tree, _) = tree.insert(&is(2), true, 3);
        let (tree, _) = tree.insert(&is(1), true, 4);
        assert_eq!(shape(&tree), "((1/4)|(2/3))");
        assert_eq!(tree.leaves(), [&1, &4, &2, &3]);

        // An unknown pane changes nothing and returns the new leaf to the caller.
        let (tree, rest) = tree.insert(&is(9), false, 5);
        assert_eq!((shape(&tree), rest), ("((1/4)|(2/3))".into(), Some(5)));

        let (tree, removed) = tree.remove(&is(2));
        assert_eq!(removed, Some(2));
        let tree = tree.unwrap();
        assert_eq!(shape(&tree), "((1/4)|3)");
        let (tree, removed) = tree.remove(&is(9));
        assert_eq!(removed, None);
        let (tree, _) = tree.unwrap().remove(&is(1));
        let (tree, _) = tree.unwrap().remove(&is(3));
        let tree = tree.unwrap();
        assert_eq!(shape(&tree), "4");

        // A saved shape comes back without the panes that are gone.
        let (saved, _) = Split::Leaf(1).insert(&is(1), false, 2);
        let (saved, _) = saved.insert(&is(2), true, 3);
        let doubled = saved.map(&|n| n * 2);
        assert_eq!(shape(&doubled), "(2|(4/6))");
        let kept = doubled.filter_map(&mut |n| (n != 4).then_some(n)).unwrap();
        assert_eq!(shape(&kept), "(2|6)");
        assert!(kept.filter_map(&mut |_| None::<u8>).is_none());
        assert!(matches!(tree.remove(&is(4)), (None, Some(4))));
    }
}
