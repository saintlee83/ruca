//! A terminal tab: one session, or sessions split into resizable panes.

mod divider;
mod moving;
pub(crate) use divider::{Divider, Ratio};
pub use moving::{Goal, Move};

use crate::controls::{self, menu_row};
use crate::icons::Icon;
use crate::shortcuts::{self, Command};
use crate::state::QuickCommand;
use crate::terminal::{Link, LinkClick, LinkWorkspace, Terminal};
use crate::theme;
use eframe::egui::{self, Align, Event, Frame, Key, Label, Layout, RichText, Ui};
use ruca_sessions::Uuid;

#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Split<T> {
    Leaf(T),
    Branch {
        /// The second pane sits below the first instead of to its right.
        down: bool,
        /// The first child's share of this branch. Automatic sizing equalizes siblings.
        #[serde(default, skip_serializing_if = "Ratio::is_auto")]
        ratio: Ratio,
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
                ratio,
                first,
                second,
            } => Split::Branch {
                down: *down,
                ratio: *ratio,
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
                ratio,
                first,
                second,
            } => match (first.filter_map(leaf), second.filter_map(leaf)) {
                (Some(first), Some(second)) => Some(Split::Branch {
                    down,
                    ratio,
                    first: Box::new(first),
                    second: Box::new(second),
                }),
                (side, other) => side.or(other),
            },
        }
    }

    /// How many panes share the row this tree starts, or the column when `down`.
    fn span(&self, down: bool) -> usize {
        match self {
            Self::Branch {
                down: direction,
                first,
                second,
                ..
            } if *direction == down => first.span(down) + second.span(down),
            _ => 1,
        }
    }

    /// Splits the leaf `at` matches and puts `new` beside it. Hands `new` back when no leaf matches.
    pub fn insert(self, at: &impl Fn(&T) -> bool, down: bool, new: T) -> (Self, Option<T>) {
        match self {
            Self::Leaf(leaf) if at(&leaf) => (
                Self::Branch {
                    down,
                    ratio: Ratio::default(),
                    first: Box::new(Self::Leaf(leaf)),
                    second: Box::new(Self::Leaf(new)),
                },
                None,
            ),
            leaf @ Self::Leaf(_) => (leaf, Some(new)),
            Self::Branch {
                down: direction,
                ratio,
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
                        ratio,
                        first: Box::new(first),
                        second: Box::new(second),
                    },
                    new,
                )
            }
        }
    }

    /// `terminal.equalizePaneSizes`: forgets where the dividers were dragged to. They fall
    /// back to their defaults, which give the panes of a row or a column the same size.
    pub fn equalize(&mut self) {
        if let Self::Branch {
            first,
            second,
            ratio,
            ..
        } = self
        {
            *ratio = Ratio::default();
            first.equalize();
            second.equalize();
        }
    }

    /// The first pane with the highest priority, including the first by default.
    fn focused_at<K: Ord>(&self, priority: impl Fn(&T) -> K) -> usize {
        self.leaves()
            .into_iter()
            .enumerate()
            .rev()
            .max_by_key(|(_, leaf)| priority(leaf))
            .map_or(0, |(index, _)| index)
    }

    /// Trades the places of the leaves `a` and `b` match; nothing moves unless both are here.
    pub fn swap(&mut self, a: &impl Fn(&T) -> bool, b: &impl Fn(&T) -> bool) {
        let mut leaves = self.leaves_mut();
        let (Some(i), Some(j)) = (
            leaves.iter().position(|leaf| a(leaf)),
            leaves.iter().position(|leaf| b(leaf)),
        ) else {
            return;
        };
        if i == j {
            return;
        }
        let (low, high) = (i.min(j), i.max(j));
        let (left, right) = leaves.split_at_mut(high);
        std::mem::swap(&mut *left[low], &mut *right[0]);
    }

    /// Moves the leaf `from` matches to this side of the one `to` matches: below rather than
    /// beside, and before rather than after. Nothing moves unless both are here.
    pub fn place(
        self,
        from: &impl Fn(&T) -> bool,
        to: &impl Fn(&T) -> bool,
        (down, before): (bool, bool),
    ) -> Self {
        let leaves = self.leaves();
        let at = |leaf: &dyn Fn(&T) -> bool| leaves.iter().position(|t| leaf(t));
        if at(from).is_none() || at(to).is_none() || at(from) == at(to) {
            return self;
        }
        let (Some(rest), Some(moved)) = self.remove(from) else {
            unreachable!("a tree of two leaves keeps one");
        };
        let (mut tree, _) = rest.insert(to, down, moved);
        if before {
            tree.swap(from, to);
        }
        tree
    }

    /// Orca moves focus to the leaf touching the space a closed pane frees.
    /// If several leaves touch that edge, take the first in reading order.
    pub fn close_successor(&mut self, at: &impl Fn(&T) -> bool) -> Option<&mut T> {
        let Self::Branch {
            down,
            first,
            second,
            ..
        } = self
        else {
            return None;
        };
        let (mut neighbor, from_end) = match (&**first, &**second) {
            (Self::Leaf(t), _) if at(t) => (second.as_mut(), false),
            (_, Self::Leaf(t)) if at(t) => (first.as_mut(), true),
            _ => {
                return first
                    .close_successor(at)
                    .or_else(|| second.close_successor(at));
            }
        };
        loop {
            match neighbor {
                Self::Leaf(t) => return Some(t),
                Self::Branch {
                    down: axis,
                    first,
                    second,
                    ..
                } => {
                    neighbor = if from_end && axis == down {
                        second
                    } else {
                        first
                    };
                }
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
                ratio,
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
                        ratio,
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

#[derive(Clone, Copy)]
pub(crate) struct PaneContext<'a> {
    pub links: Option<LinkWorkspace<'a>>,
    /// The workspaces a printed path can lead into besides the pane's.
    pub others: &'a [std::path::PathBuf],
    pub fork_agents: Option<&'a [ruca_terminal::agents::Agent]>,
    pub chat: crate::chat::cli::Place<'a>,
    /// The panes of the tab, which a split says itself while it is drawn.
    pub layout: Option<&'a Split<Uuid>>,
}

pub enum Action {
    Split {
        down: bool,
    },
    /// Ends the session, or only drops the pane when the session already ended.
    Stop,
    /// Starts the ended session's command again in the same pane.
    Restart,
    SwitchChat,
    ForkAgent,
    /// Opens a link the pane's program printed, as it was clicked.
    Open(Link, LinkClick),
    /// The same for a file named in the pane's chat, by the folder its agent works in.
    File(crate::chat::FileAction, std::path::PathBuf),
    /// Gives the panes of a row or a column the same size again.
    Equalize,
    Move(Move),
    /// Copy the containing tab's key together with the clicked leaf's ID.
    CopyPaneId,
    AddQuickCommand,
    /// Orca's Add to chat: the selected text, quoted into the workspace chat's composer.
    AddToChat(String),
}

impl Split<Terminal> {
    /// The tab's name, Orca's way: the pane with the keyboard names it, or the first one;
    /// whether it is only a plain shell's folder; and when that pane was started.
    pub fn name(&self) -> (String, bool, (u64, Uuid)) {
        let pane = self.focused();
        let (name, folder) = pane.tab_name();
        (name, folder, (pane.created_ms, pane.id()))
    }

    pub fn title(&self) -> String {
        self.name().0
    }

    /// A hidden leaf cannot take input. Otherwise remember which pane owned
    /// the keyboard even when this tab is temporarily out of focus.
    fn active_index(&self) -> usize {
        self.focused_at(|t| (t.expanded, t.focused, t.last_active))
    }

    pub fn focused(&self) -> &Terminal {
        self.leaves()[self.active_index()]
    }

    /// Whether there are sizes to equalize: a pane that fills the tab hides them.
    pub fn can_equalize(&self) -> bool {
        let panes = self.leaves();
        panes.len() > 1 && panes.iter().all(|pane| !pane.expanded)
    }

    /// Moves the keyboard to the next or the previous pane, wrapping at the ends.
    pub fn focus_step(&mut self, forward: bool) {
        let current = self.active_index();
        let mut panes = self.leaves_mut();
        let count = panes.len();
        if count < 2 {
            return;
        }
        // A hidden pane cannot claim keyboard focus until it is drawn again.
        for pane in &mut panes {
            pane.expanded = false;
        }
        let next = &mut panes[(current + if forward { 1 } else { count - 1 }) % count];
        next.grab_focus();
        next.flash = true;
    }

    pub fn focused_mut(&mut self) -> &mut Terminal {
        let index = self.active_index();
        self.leaves_mut().swap_remove(index)
    }

    /// Shows the panes. `commands` are the quick commands every pane offers; `groups` says the
    /// workbench holds more than one group, so even a lone pane shows its card's edge.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        commands: &[QuickCommand],
        groups: bool,
        workspace: PaneContext<'_>,
    ) -> Option<(Uuid, Action)> {
        let split = matches!(self, Self::Branch { .. });
        let layout = split.then(|| self.map(&|pane| pane.id()));
        let workspace = PaneContext {
            layout: layout.as_ref(),
            ..workspace
        };
        if !split {
            // The last pane left has nothing to stand in front of.
            self.leaves_mut()
                .iter_mut()
                .for_each(|t| t.expanded = false);
        }
        // `terminal.expandPane`: one pane takes the tab, the others wait behind it.
        let action = match self.leaves_mut().into_iter().find(|t| t.expanded) {
            // A pane taking the whole tab fills it with no edge.
            Some(terminal) => pane(ui, terminal, commands, split, false, workspace),
            None => self.panes(ui, commands, split, split || groups, workspace),
        };
        // Check after all panes draw. A click in the second can take the
        // keyboard after the first already reported that it had focus.
        if split && let Some(input) = ui.memory(|m| m.focused()) {
            let mut panes = self.leaves_mut();
            if panes.iter().any(|pane| pane.input_id() == input) {
                for pane in &mut panes {
                    pane.last_active = pane.input_id() == input;
                }
            }
        }
        match action {
            Some((pane, Action::CopyPaneId)) => {
                // Tab::key and Copy Tab ID identify a split tab by its first
                // session. The clicked leaf is independent of keyboard focus.
                let tab = self.leaves()[0].id();
                ui.ctx().copy_text(format!("{tab}:{pane}"));
                crate::toast::info(ui.ctx(), "Pane ID copied");
                None
            }
            Some((_, Action::Equalize)) => {
                self.equalize();
                ui.ctx().request_repaint();
                None
            }
            Some((_, Action::Split { .. } | Action::Move(_))) => {
                // The new pane, or the others around the moved one, have to be seen.
                self.leaves_mut()
                    .iter_mut()
                    .for_each(|t| t.expanded = false);
                action
            }
            action => action,
        }
    }

    /// The divider before `second`, keyed by that pane so sizes survive other splits.
    fn divider(second: &Self) -> egui::Id {
        egui::Id::new(("split", second.leaves()[0].id()))
    }

    fn panes(
        &mut self,
        ui: &mut Ui,
        commands: &[QuickCommand],
        split: bool,
        edged: bool,
        workspace: PaneContext<'_>,
    ) -> Option<(Uuid, Action)> {
        match self {
            Self::Leaf(terminal) => pane(ui, terminal, commands, split, edged, workspace),
            Self::Branch {
                down,
                ratio,
                first,
                second,
            } => {
                let id = Self::divider(second);
                // The first side's share of the row or the column, by the panes in it.
                let (before, after) = (first.span(*down), second.span(*down));
                let share = before as f32 / (before + after) as f32;
                // Orca's E′: the frame shows through a gap between the cards, with no line at
                // rest.
                let gap = theme::GUTTER as i8;
                let frame = Frame::NONE.inner_margin(egui::Margin {
                    bottom: if *down { gap } else { 0 },
                    right: if *down { 0 } else { gap },
                    ..Default::default()
                });
                let a = Divider::pane(id, *down, share).show(ui, frame, ratio, |ui| {
                    first.panes(ui, commands, split, edged, workspace)
                });
                let rest = ui.available_rect_before_wrap();
                let b = egui::CentralPanel::default()
                    .frame(Frame::NONE)
                    .show_inside(ui, |ui| second.panes(ui, commands, split, edged, workspace))
                    .inner;
                if let Some(handle) = controls::panel_handle(ui.ctx(), id) {
                    let gutter = if *down {
                        rest.with_min_y(rest.top() - theme::GUTTER)
                            .with_max_y(rest.top())
                    } else {
                        rest.with_min_x(rest.left() - theme::GUTTER)
                            .with_max_x(rest.left())
                    };
                    controls::gutter_handle(ui, &handle, gutter, *down);
                }
                a.or(b)
            }
        }
    }
}

/// One pane as Orca's E′ card: rounded, on the terminal's own background, its edge
/// stronger while it has the keyboard, and none at all when `edged` is false.
fn pane(
    ui: &mut Ui,
    terminal: &mut Terminal,
    commands: &[QuickCommand],
    split: bool,
    edged: bool,
    workspace: PaneContext<'_>,
) -> Option<(Uuid, Action)> {
    let surface = crate::terminal::background(ui.ctx());
    let edge = if edged {
        theme::pane_border(surface, terminal.focused)
    } else {
        egui::Color32::TRANSPARENT
    };
    let area = ui.available_rect_before_wrap();
    // With the terminal's own 4 points, Orca's 10 by 6 around the text.
    let action = controls::card(surface, edge)
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            pane_body(ui, terminal, commands, split, workspace)
        })
        .inner;
    // On the pane's own area: contents too wide for it stretch the frame around them.
    controls::round_card(ui, area, edge);
    flash(ui, terminal, area);
    crate::workbench::tab_drop::pane(ui.ctx(), terminal.id(), area);
    action
}

/// How strong Orca's `pane-focus-rim-flash` is after `t` seconds: its keyframes at 24% and
/// 46% of 1.5 s, each eased out.
fn flash_at(t: f32) -> f32 {
    let out = egui::emath::easing::quadratic_out;
    if t < 0.36 {
        1.0 - 0.58 * out(t / 0.36)
    } else if t < 0.69 {
        0.42 * (1.0 - out((t - 0.36) / 0.33))
    } else {
        0.0
    }
}

/// Orca's flash of the edge of a pane reached from elsewhere: the next or previous pane's
/// shortcut, an agent's row, a notice.
fn flash(ui: &Ui, terminal: &mut Terminal, card: egui::Rect) {
    let ctx = ui.ctx();
    let id = terminal.input_id().with("rim-flash");
    let now = ctx.input(|i| i.time);
    if std::mem::take(&mut terminal.flash) {
        ctx.data_mut(|d| d.insert_temp(id, now));
    }
    let Some(since) = ctx.data(|d| d.get_temp::<f64>(id)) else {
        return;
    };
    let shown = flash_at((now - since) as f32);
    if shown <= 0.0 {
        ctx.data_mut(|d| d.remove::<f64>(id));
        return;
    }
    let ink = theme::palette(ctx).locate();
    ui.painter().rect_stroke(
        card,
        theme::CARD_RADIUS,
        (1.5, ink.gamma_multiply(0.68 * shown)),
        egui::StrokeKind::Inside,
    );
    ctx.request_repaint();
}

/// One pane's bar and its terminal. `split` tells whether the tab holds other panes.
fn pane_body(
    ui: &mut Ui,
    terminal: &mut Terminal,
    commands: &[QuickCommand],
    split: bool,
    workspace: PaneContext<'_>,
) -> Option<(Uuid, Action)> {
    let p = theme::palette(ui.ctx());
    let mut action = None;
    terminal.come(ui.ctx());
    // The terminal surface starts right under its bar.
    ui.spacing_mut().item_spacing.y = 0.0;
    // Orca's E′ header heads every pane of a split, and a lone pane once it has a name; the
    // others are chromeless, their controls over the terminal's top while the pointer is there.
    let titled = terminal.name.is_some() || terminal.naming.is_some();
    let headed = (split && !terminal.expanded) || titled || terminal.chat_visible();
    let grabbed = terminal.grabs_focus();
    if headed {
        header(ui, terminal, commands, split, workspace, &mut action);
    }
    if !terminal.chat_visible() && terminal.find.is_some() {
        find_bar(ui, terminal);
    }
    if terminal.grabs_focus() && !grabbed {
        ui.input_mut(|i| drop_ending_key(&mut i.events));
    }
    // The window's padding around the text, and Orca's dimming of a pane out of focus.
    let prefs = theme::terminal_prefs(ui.ctx());
    let (x, y) = prefs.padding;
    let (link, surface) = if terminal.chat_visible() {
        let (surface, asked) = terminal.draw_chat(ui, workspace.chat);
        action = asked.or(action);
        (None, surface)
    } else {
        Frame::new()
            .inner_margin(egui::Margin::symmetric(x as i8, y as i8))
            .show(ui, |ui| {
                let here = workspace.links.map(|links| links.path);
                terminal.show_in(ui, here, workspace.others)
            })
            .inner
    };
    // Orca's Terminal attention: the pane outlined until it is used.
    let attention = ui.data(|d| {
        d.get_temp::<bool>(egui::Id::new(ATTENTION))
            .unwrap_or(false)
    });
    if attention && terminal.attention {
        ui.painter().rect_stroke(
            surface.rect.expand(2.0),
            4,
            (2.0, p.status_warning),
            egui::StrokeKind::Inside,
        );
    }
    if !headed {
        let top =
            egui::Rect::from_min_size(surface.rect.min, egui::vec2(surface.rect.width(), 26.0));
        if ui.rect_contains_pointer(top) {
            ui.scope_builder(egui::UiBuilder::new().max_rect(top), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(6.0);
                    pane_buttons(ui, terminal, commands, &mut action);
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add_space(6.0);
                        drag_handle(ui, terminal);
                    });
                });
            });
        }
    }
    if !terminal.ended
        && !terminal.chat_visible()
        && let Some(links) = workspace.links
    {
        crate::workbench::file_drop::terminal(ui, surface.interact_rect, links.path, terminal.id());
    }
    if split && !terminal.focused && prefs.inactive_opacity < 1.0 {
        let veil = theme::palette(ui.ctx()).background;
        ui.painter().rect_filled(
            surface.rect,
            0,
            veil.gamma_multiply(1.0 - prefs.inactive_opacity),
        );
    }
    if let Some((link, click)) = link {
        action = Some(Action::Open(link, click));
    }
    match terminal.retry.take() {
        Some(true) => action = Some(Action::Restart),
        Some(false) => action = Some(Action::Stop),
        None => {}
    }
    if terminal.chat_visible() {
        return action.map(|action| (terminal.id(), action));
    }
    // Orca's Right-click to paste: a right click pastes, and Control with it opens the menu.
    let ctrl = ui.input(|i| i.modifiers.ctrl);
    let pastes = prefs.right_click_paste && !ctrl;
    if pastes && !terminal.ended && surface.secondary_clicked() {
        terminal.request_paste(ui.ctx());
    }
    // The terminal's own menu, as Orca has it: what the clipboard does here, then the pane.
    let menu = if pastes { None } else { Some(&surface) };
    if let Some(surface) = menu {
        surface.context_menu(|ui| {
            let ctx = ui.ctx().clone();
            let clipboard_keys = |key| {
                let modifiers = if cfg!(target_os = "macos") {
                    egui::Modifiers::COMMAND
                } else if key == egui::Key::V {
                    egui::Modifiers::CTRL
                } else {
                    egui::Modifiers::CTRL | egui::Modifiers::SHIFT
                };
                ctx.format_shortcut(&egui::KeyboardShortcut::new(modifiers, key))
            };
            let copied = terminal.selected_text().filter(|s| !s.is_empty());
            let copy = menu_row(ui, Icon::Copy, "Copy").shortcut_text(clipboard_keys(egui::Key::C));
            if ui.add_enabled(copied.is_some(), copy).clicked() {
                ui.ctx()
                    .copy_text(terminal.copied_text(ui.ctx()).unwrap_or_default());
                terminal.grab_focus();
                ui.close();
            }
            let quote = menu_row(ui, Icon::named("Quote"), "Add to chat");
            if ui.add_enabled(copied.is_some(), quote).clicked() {
                action = copied.map(Action::AddToChat);
                ui.close();
            }
            let select = menu_row(ui, Icon::named("TextSelect"), "Select All")
                .shortcut_text(clipboard_keys(egui::Key::A));
            if ui.add(select).clicked() {
                terminal.select_all();
                ui.memory_mut(|m| m.request_focus(terminal.input_id()));
                ui.close();
            }
            let paste = menu_row(ui, Icon::named("Clipboard"), "Paste")
                .shortcut_text(clipboard_keys(egui::Key::V));
            if ui.add_enabled(!terminal.ended, paste).clicked() {
                terminal.request_paste(ui.ctx());
                ui.close();
            }
            use egui::containers::menu::SubMenuButton;
            let quick =
                menu_row(ui, Icon::Play, "Quick Commands").right_text(SubMenuButton::RIGHT_ARROW);
            SubMenuButton::from_button(quick).ui(ui, |ui| {
                let agent = terminal.agent().is_some();
                let offered: Vec<_> = commands.iter().filter(|c| !c.agent || agent).collect();
                if offered.is_empty() {
                    ui.add_enabled(false, egui::Button::new("No quick commands"));
                } else {
                    ui.add_enabled_ui(!terminal.ended, |ui| quick_items(ui, terminal, &offered));
                }
                ui.separator();
                if controls::menu_item(ui, Icon::Plus, "Add Quick Command…").clicked() {
                    action = Some(Action::AddQuickCommand);
                    ui.close();
                }
            });
            context_items(ui, terminal, workspace, &mut action);
            ui.separator();
            for (icon, label, command, down) in [
                (
                    "PanelRightClose",
                    "Split Terminal Right",
                    Command::SplitRight,
                    false,
                ),
                (
                    "PanelBottomClose",
                    "Split Terminal Down",
                    Command::SplitDown,
                    true,
                ),
            ] {
                let keys = shortcuts::shared_keys(&ctx, command);
                let split = menu_row(ui, Icon::named(icon), label).shortcut_text(keys);
                if ui.add(split).clicked() {
                    action = Some(Action::Split { down });
                    ui.close();
                }
            }
            pane_menu(ui, terminal, workspace.layout, &mut action);
        });
    }
    action.map(|action| (terminal.id(), action))
}

/// A field, a menu, a tab or a button above a terminal gives it the keyboard in the frame of the
/// key that ends it. That key and what was typed before it are not for the program: Enter would
/// run what stands at its prompt, and an agent would stop its work on Escape.
pub(crate) fn drop_ending_key(events: &mut Vec<Event>) {
    let press = |wanted: &[Key]| {
        events.iter().position(
            |e| matches!(e, Event::Key { key, pressed: true, .. } if wanted.contains(key)),
        )
    };
    let Some(end) = press(&[Key::Enter, Key::Escape]).or_else(|| press(&[Key::Space])) else {
        return;
    };
    // Space on a button types one, too.
    let space = matches!(events.get(end + 1), Some(Event::Text(text)) if text == " ");
    let mut at = 0..;
    events.retain(|event| {
        at.next() > Some(end + usize::from(space))
            || !matches!(
                event,
                Event::Key { .. }
                    | Event::Text(_)
                    | Event::Ime(_)
                    | Event::Paste(_)
                    | Event::Copy
                    | Event::Cut
            )
    });
}

/// Where the window says whether Terminal attention is on.
pub(crate) const ATTENTION: &str = "ruca-terminal-attention";

fn context_items(
    ui: &mut Ui,
    terminal: &mut Terminal,
    workspace: PaneContext<'_>,
    action: &mut Option<Action>,
) {
    if workspace
        .fork_agents
        .and_then(|agents| terminal.fork_provider(agents))
        .is_some()
        && controls::menu_item(ui, Icon::named("GitFork"), "Fork Agent Session…").clicked()
    {
        *action = Some(Action::ForkAgent);
        ui.close();
    }
    if controls::menu_item(ui, Icon::named("ClipboardCopy"), "Copy Context").clicked() {
        terminal.copy_context(ui.ctx());
        ui.close();
    }
}

fn command_row(ui: &mut Ui, icon: Icon, label: &str, command: Command, enabled: bool) -> bool {
    let row = menu_row(ui, icon, label);
    shortcuts::menu_row(ui, row, label, command, enabled).clicked()
}

/// Shared by a pane's header and its terminal's context menu.
fn pane_menu(
    ui: &mut Ui,
    terminal: &mut Terminal,
    layout: Option<&Split<Uuid>>,
    action: &mut Option<Action>,
) {
    let ctx = ui.ctx().clone();
    let keys = |command| shortcuts::shared_keys(&ctx, command);
    if let Some((icon, label)) = terminal.switch_action()
        && command_row(ui, icon, label, Command::SwitchChat, true)
    {
        *action = Some(Action::SwitchChat);
        ui.close();
    }
    if let Some(layout) = layout {
        let icon = Icon::named("PanelsTopLeft");
        let equalize = Command::EqualizePanes;
        if command_row(ui, icon, "Equalize Pane Sizes", equalize, true) {
            *action = Some(Action::Equalize);
            ui.close();
        }
        let (icon, expand) = if terminal.expanded {
            (Icon::Minimize2, "Collapse Pane")
        } else {
            (Icon::named("Maximize2"), "Expand Pane")
        };
        let item = menu_row(ui, icon, expand).shortcut_text(keys(Command::ExpandPane));
        if ui.add(item).clicked() {
            terminal.expanded = !terminal.expanded;
            terminal.grab_focus();
            ui.close();
        }
        moving::menu(ui, terminal.id(), layout, action);
        ui.separator();
    }
    if command_row(ui, Icon::Pencil, "Set Title…", Command::SetPaneTitle, true) {
        terminal.edit_title();
        ui.close();
    }
    let clear_title = Command::ClearPaneTitle;
    if terminal.name.is_some()
        && command_row(ui, Icon::Close, "Clear Pane Title", clear_title, true)
    {
        terminal.name = None;
        terminal.grab_focus();
        ui.close();
    }
    let copy_id = Command::CopySessionId;
    if let Some(id) = terminal.provider_session
        && command_row(ui, Icon::Copy, "Copy Session ID", copy_id, true)
    {
        ctx.copy_text(id.to_string());
        crate::toast::info(&ctx, "Session ID copied");
        terminal.grab_focus();
        ui.close();
    }
    if controls::menu_item(ui, Icon::Copy, "Copy Terminal ID").clicked() {
        ctx.copy_text(terminal.id().to_string());
        crate::toast::info(&ctx, "Terminal ID copied");
        terminal.grab_focus();
        ui.close();
    }
    if controls::menu_item(ui, Icon::Copy, "Copy Pane ID").clicked() {
        *action = Some(Action::CopyPaneId);
        terminal.grab_focus();
        ui.close();
    }
    ui.separator();
    let close = menu_row(
        ui,
        Icon::Close,
        RichText::new("Close Pane").color(ui.visuals().error_fg_color),
    )
    .shortcut_text(keys(Command::CloseTab));
    if ui.add(close).clicked() {
        *action = Some(Action::Stop);
        ui.close();
    }
    if terminal.chat_visible() {
        return;
    }
    ui.separator();
    let (icon, able) = (Icon::named("Eraser"), terminal.can_clear());
    if command_row(ui, icon, "Clear Screen", Command::ClearTerminal, able) {
        terminal.clear();
        terminal.grab_focus();
        ui.close();
    }
    if controls::menu_item(ui, Icon::named("RotateCcw"), "Reset Terminal").clicked() {
        terminal.reset_input_modes();
        terminal.grab_focus();
        ui.close();
    }
}

/// Orca's E′ pane header: 24 quiet points on the pane's own card. What waits or works and
/// the agent lead, then the title and the line beside it; the controls show on the pane with
/// the keyboard or under the pointer. A narrow header lets the line beside go first, then the
/// controls, then the title when something leads it. A lone pane's header is its name alone.
fn header(
    ui: &mut Ui,
    terminal: &mut Terminal,
    commands: &[QuickCommand],
    split: bool,
    workspace: PaneContext<'_>,
    action: &mut Option<Action>,
) {
    let surface = crate::terminal::background(ui.ctx());
    let active = terminal.focused;
    let ink = if active {
        theme::on_pane(surface, 0.58, 0.60)
    } else {
        theme::on_pane(surface, 0.49, 0.59)
    };
    let width = ui.available_width();
    let (title, beside) = terminal.header();
    let size = egui::vec2(width, 24.0);
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_size(size);
        let hovered = ui.rect_contains_pointer(ui.max_rect());
        ui.spacing_mut().item_spacing.x = 5.0;
        ui.add_space(4.0);
        let id = terminal.id();
        if let Some(name) = &mut terminal.naming {
            let field = egui::TextEdit::singleline(name)
                .font(theme::sans(11.0))
                .hint_text("Pane title")
                .desired_width(200.0);
            let field = ui.add(controls::name_edit(("pane-title", id), field));
            if field.lost_focus() {
                // Escape leaves the name as it was; an empty one drops the title.
                let name = terminal.naming.take().unwrap_or_default();
                if !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    let name = name.trim();
                    terminal.name = (!name.is_empty()).then(|| name.to_owned());
                }
                terminal.grab_focus();
            } else if !field.has_focus() {
                field.request_focus();
            }
            return;
        }
        // The controls, right to left, keep their room while hidden so the title stays put.
        let shown = (active || hovered) && width > 120.0;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if width > 120.0 {
                let mut place = egui::UiBuilder::new();
                if !shown {
                    place = place.invisible();
                }
                ui.scope_builder(place, |ui| pane_buttons(ui, terminal, commands, action));
            } else if terminal.chat_visible()
                && controls::small_icon_button(ui, Icon::Terminal, "Continue in terminal").clicked()
            {
                *action = Some(Action::SwitchChat);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let lead_ink = ink.gamma_multiply(0.78);
                let waiting = terminal.needs_you() || terminal.unseen;
                let lead =
                    split && (waiting || terminal.working || terminal.running_agent().is_some());
                if width > 64.0 {
                    drag_handle(ui, terminal);
                }
                if lead {
                    let glyph = |ui: &mut Ui| {
                        let size = egui::vec2(12.0, 12.0);
                        let (at, hit) = ui.allocate_exact_size(size, egui::Sense::hover());
                        hit.on_hover_text(crate::activity::status(terminal));
                        at
                    };
                    if waiting {
                        let at = glyph(ui);
                        crate::icons::paint(ui.painter(), at, Icon::Bell, crate::icons::AMBER);
                    } else if terminal.working {
                        let at = glyph(ui);
                        let after = std::time::Duration::from_millis(50);
                        let time = crate::motion::clock(ui.ctx(), after);
                        crate::icons::spinner(ui.painter(), at.center(), lead_ink, time);
                    }
                    if let Some(agent) = terminal.running_agent() {
                        let at = glyph(ui);
                        crate::icons::paint_agent(ui.painter(), at, agent, lead_ink);
                    }
                }
                let mut said = None;
                if width > 64.0 || !lead {
                    let text = RichText::new(&title).font(theme::sans(11.0)).color(ink);
                    said = Some(ui.add(Label::new(text).selectable(false).truncate()));
                }
                // The line beside comes whole or not at all.
                let room = ui.available_width() - 6.0;
                if split && width > 120.0 && !beside.is_empty() {
                    let line = controls::truncated(
                        ui,
                        &beside,
                        theme::sans(11.0),
                        theme::on_pane(surface, 0.49, 0.59),
                        f32::INFINITY,
                    );
                    if line.size().x <= room && room >= 48.0 {
                        ui.add_space(1.0);
                        ui.label(
                            RichText::new(&beside)
                                .font(theme::sans(11.0))
                                .color(theme::on_pane(surface, 0.49, 0.59)),
                        );
                    }
                }
                // The rest of the header belongs to the title: its menu opens anywhere on it.
                let rest = ui.allocate_response(ui.available_size(), egui::Sense::click());
                let name = format!("Rename pane {title}");
                rest.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &name)
                });
                let focused = rest.clone();
                let bar = match said {
                    Some(label) => label | rest,
                    None => rest,
                }
                .on_hover_text(format!("Edit pane title: {title}"));
                if bar.double_clicked() || crate::app_menu::by_key(&focused) {
                    terminal.naming = Some(title.clone());
                }
                crate::focus::menu_key(&focused, egui::Popup::default_response_id(&bar));
                bar.context_menu(|ui| {
                    context_items(ui, terminal, workspace, action);
                    ui.separator();
                    pane_menu(ui, terminal, workspace.layout, action);
                });
            });
        });
    });
}

/// The grip a pane is dragged by: to a side of another pane of its tab, or onto a tab strip to
/// have a tab of its own there.
fn drag_handle(ui: &mut Ui, terminal: &Terminal) {
    let (rect, handle) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::DRAG);
    let handle = handle.on_hover_text("Drag to move the pane");
    let dragged = crate::workbench::tab_drop::Drag::Pane(terminal.id(), rect.center());
    handle.dnd_set_drag_payload(dragged);
    let ink = theme::palette(ui.ctx()).muted_foreground;
    crate::icons::paint(ui.painter(), rect, Icon::GripVertical, ink);
}

/// A pane's controls, right to left: Close Pane, Restart for an ended session, the splits,
/// and its quick commands.
fn pane_buttons(
    ui: &mut Ui,
    terminal: &mut Terminal,
    commands: &[QuickCommand],
    action: &mut Option<Action>,
) {
    let close_tip = shortcuts::shared_tip(ui.ctx(), "Close Pane", Command::CloseTab);
    if controls::small_icon_button_tip(ui, Icon::Close, "Close Pane", &close_tip).clicked() {
        *action = Some(Action::Stop);
    }
    if terminal.ended && controls::small_icon_button(ui, Icon::Refresh, "Restart").clicked() {
        *action = Some(Action::Restart);
    }
    if controls::small_icon_button(ui, Icon::SplitDown, "Split Terminal Down").clicked() {
        *action = Some(Action::Split { down: true });
    }
    if controls::small_icon_button(ui, Icon::SplitRight, "Split Terminal Right").clicked() {
        *action = Some(Action::Split { down: false });
    }
    if let Some((icon, label)) = terminal.switch_action()
        && let tip = shortcuts::shared_tip(ui.ctx(), label, Command::SwitchChat)
        && controls::small_icon_button_tip(ui, icon, label, &tip).clicked()
    {
        *action = Some(Action::SwitchChat);
    }
    if terminal.chat_visible() {
        return;
    }
    // An agent's prompts are offered only where an agent runs.
    let agent = terminal.agent().is_some();
    let offered: Vec<&QuickCommand> = commands.iter().filter(|c| !c.agent || agent).collect();
    if !offered.is_empty() && !terminal.ended {
        let menu = controls::small_icon_button(ui, Icon::Terminal, "Quick Commands");
        egui::Popup::menu(&menu).show(|ui| quick_items(ui, terminal, &offered));
    }
}

/// The quick commands a pane offers, each typed into it when picked.
fn quick_items(ui: &mut Ui, terminal: &mut Terminal, commands: &[&QuickCommand]) {
    for command in commands {
        let mut item = menu_row(ui, Icon::Play, command.name());
        if !command.append_enter && !command.agent {
            item = item.shortcut_text("Insert");
        }
        if ui.add(item).on_hover_text(&command.text).clicked() {
            terminal.quick(&command.text, command.append_enter);
            terminal.grab_focus();
            ui.close();
        }
    }
}

/// Find belongs to a single pane even when both halves have a bar open.
fn find_bar(ui: &mut Ui, terminal: &mut Terminal) {
    let p = theme::palette(ui.ctx());
    let id = terminal.input_id().with("find");
    let opening = std::mem::take(&mut terminal.find_focus);
    let owns = opening
        || ui.memory(|m| m.has_focus(id) || (m.focused().is_none() && m.had_focus_last_frame(id)));
    let mut composing = ui.data(|data| data.get_temp::<bool>(id).unwrap_or(false));
    let ime = controls::ime_navigation(ui, &mut composing, owns);
    ui.data_mut(|data| data.insert_temp(id, composing && owns));
    let mut step = None;
    let mut close = false;
    controls::bar(ui, 30.0, 8.0, p.card, |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let width = (ui.available_width() - 185.0).clamp(42.0, 200.0);
        let mut out = egui::TextEdit::singleline(terminal.find.get_or_insert_default())
            .id(id)
            .hint_text("Search...")
            .desired_width(width)
            .show(ui);
        let field = &out.response;
        controls::keep_ime_focus(field, composing);
        if opening {
            use egui::text::{CCursor, CCursorRange};
            field.request_focus();
            let len = terminal.find.as_deref().unwrap_or_default().chars().count();
            out.state
                .cursor
                .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(len))));
            out.state.store(ui.ctx(), id);
        }
        if owns && !ime {
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                step = Some(ui.input(|i| i.modifiers.shift));
                field.request_focus();
            } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                close = true;
            }
        }
        let case = ui
            .toggle_value(&mut terminal.find_case, "Aa")
            .on_hover_text("Case sensitive");
        let regex = ui
            .toggle_value(&mut terminal.find_regex, ".*")
            .on_hover_text("Regex");
        if case.clicked() || regex.clicked() {
            field.request_focus();
        }
        let (at, total) = terminal.find_count();
        let count = match (at, total) {
            (_, 0) if terminal.find.as_deref().is_some_and(|t| !t.is_empty()) => {
                terminal.find_problem().unwrap_or("No results").to_owned()
            }
            _ => format!("{}/{total}", at.unwrap_or(0)),
        };
        ui.label(egui::RichText::new(count).size(11.5).weak());
        if controls::small_icon_button(ui, Icon::ArrowUp, "Previous match").clicked() {
            step = Some(true);
        }
        if controls::small_icon_button(ui, Icon::ChevronDown, "Next match").clicked() {
            step = Some(false);
        }
        if step.is_some() {
            field.request_focus();
        }
        if controls::small_icon_button(ui, Icon::Close, "Close").clicked() {
            close = true;
        }
    });
    if close {
        terminal.close_find();
    } else if let Some(previous) = step {
        terminal.find_step(previous);
        ui.ctx().request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_gets_only_what_was_typed_after_the_key_that_gave_it_the_keyboard() {
        let press = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let typed = |text: &str| Event::Text(text.into());
        let composed = Event::Ime(egui::ImeEvent::Commit("한".into()));
        let (space, enter) = (press(Key::Space), press(Key::Enter));
        for (mut events, left) in [
            (vec![composed, enter.clone(), typed("l")], vec![typed("l")]),
            // A space belongs to the title, unless it is what pressed a button.
            (vec![space.clone(), typed(" "), enter], vec![]),
            (vec![space, typed(" "), typed("l")], vec![typed("l")]),
            (vec![typed("a"), press(Key::Escape)], vec![]),
            // A click ends nothing that was typed.
            (vec![typed("l")], vec![typed("l")]),
            (
                vec![Event::PointerGone, press(Key::Enter)],
                vec![Event::PointerGone],
            ),
        ] {
            drop_ending_key(&mut events);
            assert_eq!(events, left);
        }
    }

    fn shape(split: &Split<u8>) -> String {
        match split {
            Split::Leaf(n) => n.to_string(),
            Split::Branch {
                down,
                first,
                second,
                ..
            } => format!(
                "({}{}{})",
                shape(first),
                if *down { '/' } else { '|' },
                shape(second)
            ),
        }
    }

    #[test]
    fn two_panes_trade_places_and_a_missing_one_moves_nothing() {
        let is = |n: u8| move |leaf: &u8| *leaf == n;
        let (tree, _) = Split::Leaf(1).insert(&is(1), false, 2);
        let (mut tree, _) = tree.insert(&is(2), true, 3);
        assert_eq!(shape(&tree), "(1|(2/3))");
        tree.swap(&is(1), &is(3));
        assert_eq!(shape(&tree), "(3|(2/1))");
        tree.swap(&is(1), &is(9));
        assert_eq!(shape(&tree), "(3|(2/1))");
    }

    #[test]
    fn a_pane_goes_to_any_side_of_another_and_its_old_room_to_its_sibling() {
        let is = |n: u8| move |leaf: &u8| *leaf == n;
        let (tree, _) = Split::Leaf(1).insert(&is(1), false, 2);
        let (tree, _) = tree.insert(&is(2), true, 3);
        assert_eq!(shape(&tree), "(1|(2/3))");
        for (from, to, side, then) in [
            (1, 2, (true, false), "((2/1)/3)"),
            (1, 3, (true, true), "(2/(1/3))"),
            (3, 1, (false, true), "((3|1)|2)"),
            (2, 1, (true, false), "((1/2)|3)"),
            (2, 3, (false, false), "(1|(3|2))"),
            // Where it is, and pairs that are not two panes of this tree.
            (2, 3, (true, true), "(1|(2/3))"),
            (2, 2, (true, true), "(1|(2/3))"),
            (2, 9, (true, true), "(1|(2/3))"),
            (9, 2, (true, true), "(1|(2/3))"),
        ] {
            let tree = tree.clone().place(&is(from), &is(to), side);
            assert_eq!(shape(&tree), then, "{from} {to} {side:?}");
        }
        let alone = Split::Leaf(1).place(&is(1), &is(1), (true, true));
        assert_eq!(shape(&alone), "1");
    }

    #[test]
    fn the_pane_with_the_keyboard_names_the_tab_and_takes_its_title_else_the_first() {
        let is = |n: u8| move |leaf: &u8| *leaf == n;
        let (tree, _) = Split::Leaf(1).insert(&is(1), false, 2);
        let (tree, _) = tree.insert(&is(2), true, 3);
        assert_eq!(shape(&tree), "(1|(2/3))");
        // A later pane with the keyboard, not the first.
        assert_eq!(tree.focused_at(is(3)), 2);
        // No pane has it: the first.
        assert_eq!(tree.focused_at(is(9)), 0);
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

        // Panes in one row count together; a column inside the row counts as one of them.
        let (row, _) = Split::Leaf(1).insert(&is(1), false, 2);
        let (row, _) = row.insert(&is(2), false, 3);
        let (row, _) = row.insert(&is(3), true, 4);
        assert_eq!(shape(&row), "(1|(2|(3/4)))");
        assert_eq!((row.span(false), row.span(true)), (3, 1));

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
