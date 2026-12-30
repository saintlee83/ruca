//! The application menu: its entries, their keys, what each may do now and what it does. macOS
//! has them in the menu bar (`mac_menu`). Elsewhere they open from a button at the start of the
//! title row, as Orca's Application menu does.
use crate::icons::{self, Icon};
use crate::shortcuts::{self, Chords, Command};
use crate::{Desktop, Navigation, Page, Tab, controls, settings, updates::Updates};
use eframe::egui::{
    self, Button, Color32, Context, Event, Id, Key, KeyboardShortcut, Modifiers, Popup, Ui,
    ViewportCommand,
    containers::menu::{MenuState, SubMenu, SubMenuButton},
    gui_zoom::kb_shortcuts,
};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Action {
    Settings,
    Shortcuts,
    Updates,
    Restart,
    QuitAll,
    Quit,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Find,
    Workspace,
    Board,
    Zoom(i8),
    FullScreen,
    Left,
    Right,
    Status,
    AppName,
    Tasks,
    Automations,
    Minimize,
    Maximize,
    Front,
    Setup,
    Guide,
    Changes,
    Reports,
    About,
}

/// Which of the two menus has an entry.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum On {
    Both,
    /// The menu bar of macOS.
    Bar,
    /// The button's menu of the other platforms.
    Button,
}

impl On {
    pub(crate) fn has(self, menu: Self) -> bool {
        self == Self::Both || self == menu
    }
}

pub(crate) enum Entry {
    Item(&'static str, Action, On),
    More(&'static str, &'static [Entry]),
    Line(On),
}

use Entry::{Item, Line, More};

pub(crate) const FILE: &str = "File";

/// Every entry of both menus. The menu bar has those of File in the application's own menu.
pub(crate) const MENU: &[Entry] = &[
    More(
        FILE,
        &[
            Item("Settings…", Action::Settings, On::Both),
            Item(UPDATES, Action::Updates, On::Bar),
            Line(On::Button),
            Item("Restart Ruca", Action::Restart, On::Both),
            Item("Quit Completely…", Action::QuitAll, On::Both),
            Item("Exit", Action::Quit, On::Button),
        ],
    ),
    More(
        "Edit",
        &[
            Item("Undo", Action::Undo, On::Both),
            Item("Redo", Action::Redo, On::Both),
            Line(On::Both),
            Item("Cut", Action::Cut, On::Both),
            Item("Copy", Action::Copy, On::Both),
            Item("Paste", Action::Paste, On::Both),
            Item("Select All", Action::SelectAll, On::Both),
            Item("Find…", Action::Find, On::Both),
        ],
    ),
    More(
        "View",
        &[
            Item("Jump to Workspace…", Action::Workspace, On::Both),
            Item("Workspace Board", Action::Board, On::Both),
            More(
                "Appearance",
                &[
                    Item("Show Left Sidebar", Action::Left, On::Both),
                    Item("Show Right Sidebar", Action::Right, On::Both),
                    Item("Show Status Bar", Action::Status, On::Both),
                    Item("Show Tasks Button", Action::Tasks, On::Both),
                    Item("Show Automations Button", Action::Automations, On::Both),
                    Item("Show Titlebar App Name", Action::AppName, On::Both),
                ],
            ),
            Line(On::Both),
            Item("Zoom In", Action::Zoom(1), On::Both),
            Item("Zoom Out", Action::Zoom(-1), On::Both),
            Item("Actual Size", Action::Zoom(0), On::Both),
            Line(On::Both),
            Item("Toggle Full Screen", Action::FullScreen, On::Both),
        ],
    ),
    More(
        "Window",
        &[
            Item("Minimize", Action::Minimize, On::Both),
            Item("Zoom", Action::Maximize, On::Both),
            Line(On::Bar),
            Item("Bring All to Front", Action::Front, On::Bar),
        ],
    ),
    More(
        "Help",
        &[
            Item("Getting Started", Action::Setup, On::Both),
            Item("Ruca User Guide", Action::Guide, On::Both),
            Item("Keyboard Shortcuts", Action::Shortcuts, On::Both),
            Item("Changelog", Action::Changes, On::Both),
            // Only macOS keeps crash reports in a folder for every app.
            Item("Show Crash Reports", Action::Reports, On::Bar),
            Line(On::Button),
            Item("About Ruca", Action::About, On::Button),
            Item(UPDATES, Action::Updates, On::Button),
        ],
    ),
];
const UPDATES: &str = "Check for Updates…";

impl Action {
    /// A build without an update source has nothing to check.
    pub(crate) fn offered(self) -> bool {
        self != Self::Updates || Updates::configured()
    }

    pub(crate) fn edits(self) -> bool {
        self.undo_key().is_some()
            || matches!(self, Self::Cut | Self::Copy | Self::Paste | Self::SelectAll)
    }

    /// The key that every field, the explorer and a drawing undo or redo by.
    fn undo_key(self) -> Option<KeyboardShortcut> {
        let modifiers = match self {
            Self::Undo => Modifiers::COMMAND,
            Self::Redo => Modifiers::COMMAND | Modifiers::SHIFT,
            _ => return None,
        };
        Some(KeyboardShortcut::new(modifiers, Key::Z))
    }

    /// Whether the entry is on or off, and shows which.
    fn toggles(self) -> bool {
        matches!(
            self,
            Self::Left
                | Self::Right
                | Self::Status
                | Self::AppName
                | Self::Tasks
                | Self::Automations
        )
    }

    /// The keys that do the same, by the user's own key map where the command is in it.
    pub(crate) fn keys(self, ctx: &Context, chords: &Chords) -> Option<String> {
        let edit = |key| KeyboardShortcut::new(Modifiers::COMMAND, key);
        let fixed = match self {
            Self::Cut => edit(Key::X),
            Self::Copy => edit(Key::C),
            Self::Paste => edit(Key::V),
            Self::SelectAll => edit(Key::A),
            Self::Zoom(1) => kb_shortcuts::ZOOM_IN,
            Self::Zoom(-1) => kb_shortcuts::ZOOM_OUT,
            Self::Zoom(_) => kb_shortcuts::ZOOM_RESET,
            Self::Undo | Self::Redo => self.undo_key()?,
            _ => {
                let command = match self {
                    Self::Settings => Command::Settings,
                    Self::Find => Command::Find,
                    Self::Workspace => Command::JumpPalette,
                    Self::Board => Command::ToggleBoard,
                    Self::Left => Command::ToggleSidebar,
                    Self::Right => Command::ToggleRightSidebar,
                    _ => return None,
                };
                return shortcuts::keys(ctx, chords, command).filter(|keys| !keys.is_empty());
            }
        };
        Some(ctx.format_shortcut(&fixed))
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct State {
    blocked: bool,
    workspace: bool,
    left: bool,
    right: bool,
    status: bool,
    app_name: bool,
    rail: bool,
    tasks: bool,
    automations: bool,
    editing: bool,
    terminal: bool,
    tree_paste: bool,
    undo: bool,
    redo: bool,
}

impl State {
    pub(crate) fn read(app: &Desktop, ctx: &Context) -> Self {
        let focused = ctx.memory(|m| m.focused());
        let editing = focused.is_some_and(|id| egui::TextEdit::load_state(ctx, id).is_some());
        let (undo, redo) = if editing {
            (true, true)
        } else if app.tree_has_keys(ctx) {
            (app.tree_can_undo(), app.tree_can_redo())
        } else {
            // Only macOS shows the page in the window, where it can be drawn on.
            #[cfg(target_os = "macos")]
            {
                app.drawing_steps(ctx)
            }
            #[cfg(not(target_os = "macos"))]
            {
                (false, false)
            }
        };
        Self {
            blocked: app.updates.installing()
                || app.quit_all.open()
                || app.onboarding.is_some()
                || app.form.is_some()
                || app.prompt.is_some()
                || app.markdown_dialog.is_some()
                || app.closing.is_some()
                || app.next.is_some()
                || app.rebinding.is_some()
                || ctx.memory(|m| m.top_modal_layer().is_some()),
            workspace: app.workspace.is_some() && app.page == Page::Workbench,
            left: app.sidebar_open,
            right: app.right_sidebar_open,
            status: app.settings.status_bar,
            app_name: app.settings.show_app_name,
            rail: app.settings.app_rail,
            tasks: app.settings.rail_tasks,
            automations: app.settings.rail_automations,
            editing,
            terminal: app.terminal_has_keyboard() && !editing && !app.search.tree_focused(ctx),
            tree_paste: !editing && app.tree_paste_enabled(ctx),
            undo,
            redo,
        }
    }

    pub(crate) fn checked(self, action: Action) -> bool {
        match action {
            Action::Left => self.left,
            Action::Right => self.right,
            Action::Status => self.status,
            Action::AppName => self.app_name,
            Action::Tasks => self.tasks,
            Action::Automations => self.automations,
            _ => false,
        }
    }

    pub(crate) fn allowed(self, action: Action) -> bool {
        if self.blocked {
            return self.editing && action.edits();
        }
        match action {
            Action::Tasks | Action::Automations => self.rail,
            Action::Undo => self.undo,
            Action::Redo => self.redo,
            Action::Cut => self.editing,
            Action::SelectAll => self.editing || self.terminal,
            Action::Paste => self.editing || self.terminal || self.tree_paste,
            Action::Workspace | Action::Board | Action::Right => self.workspace,
            _ => true,
        }
    }
}

/// The button's menu between frames.
#[derive(Default)]
pub(crate) struct AppMenu {
    /// Off where the menu bar has the entries.
    shown: bool,
    open: bool,
    /// What had the keyboard before the menu took it, and what could be done then.
    before: Option<(Option<Id>, State)>,
    /// The entry chosen in the last frame. It waits until its target has the keyboard again.
    chosen: Option<Action>,
    /// The button or submenu row a key opened, whose first entry takes the keyboard.
    enter: Option<Id>,
    /// Undo or Redo put its key into this frame. No command may run by it.
    pub(crate) typed: bool,
}

impl AppMenu {
    pub(crate) fn new(shown: bool) -> Self {
        Self {
            shown,
            ..Default::default()
        }
    }

    /// Whether the menu has the keyboard. It can be drawn after the commands look at the keys.
    pub(crate) fn is_open(&self, ctx: &Context) -> bool {
        self.open && Popup::is_any_open(ctx)
    }
}

struct Rows<'a> {
    state: State,
    chords: &'a Chords,
    root: Id,
    chosen: Option<Action>,
    enter: Option<Id>,
    /// Left was pressed in a submenu.
    back: bool,
}

impl Rows<'_> {
    fn item(&mut self, ui: &mut Ui, label: &str, action: Action) -> egui::Response {
        let on = self.state.checked(action);
        let mut row = if action.toggles() {
            let ink = if on {
                ui.visuals().widgets.inactive.fg_stroke.color
            } else {
                Color32::TRANSPARENT
            };
            Button::image_and_text(icons::widget(Icon::Check, 14.0, ink), label)
        } else {
            Button::new(label)
        };
        let keys = action.keys(ui.ctx(), self.chords);
        if let Some(keys) = &keys {
            row = row.shortcut_text(keys.clone());
        }
        let row = ui.add_enabled(self.state.allowed(action), row);
        ui.ctx().accesskit_node_builder(row.id, |node| {
            node.set_label(label);
            if let Some(keys) = keys {
                node.set_keyboard_shortcut(keys);
            }
            if action.toggles() {
                node.set_toggled(if on {
                    egui::accesskit::Toggled::True
                } else {
                    egui::accesskit::Toggled::False
                });
            }
        });
        if row.clicked() {
            self.chosen = Some(action);
            ui.close();
        }
        row
    }

    /// The entries under `parent`, the button or the row of a submenu.
    fn show(&mut self, ui: &mut Ui, entries: &[Entry], parent: Id) {
        // The rows a key can reach, and whether each opens a submenu.
        let mut rows = vec![];
        for entry in entries {
            match entry {
                Item(label, action, on) if on.has(On::Button) && action.offered() => {
                    let row = self.item(ui, label, *action);
                    if row.enabled() {
                        rows.push((row.id, false));
                    }
                }
                More(label, inner) => {
                    let id = ui.next_auto_id();
                    let (row, _) = SubMenuButton::new(*label).ui(ui, |ui| self.show(ui, inner, id));
                    ui.ctx()
                        .accesskit_node_builder(row.id, |node| node.set_label(*label));
                    if by_key(&row) {
                        self.enter = Some(id);
                    }
                    if std::mem::take(&mut self.back) {
                        MenuState::from_ui(ui, |state, _| state.open_item = None);
                        row.request_focus();
                    }
                    if row.enabled() {
                        rows.push((id, true));
                    }
                }
                Line(on) if on.has(On::Button) => {
                    ui.separator();
                }
                Item(..) | Line(_) => {}
            }
        }
        self.keys(ui, &rows, parent);
    }

    /// egui's own arrow keys would also stop at what lies under the menu.
    fn keys(&mut self, ui: &Ui, rows: &[(Id, bool)], parent: Id) {
        // A popup's first pass only measures it, with every row disabled.
        let Some(last) = rows.len().checked_sub(1) else {
            return;
        };
        let focus = |id| {
            ui.memory_mut(|m| m.request_focus(id));
            ui.ctx().request_repaint();
        };
        if self.enter == Some(parent) {
            self.enter = None;
            focus(rows[0].0);
            return;
        }
        let focused = ui.memory(|m| m.focused());
        let at = rows.iter().position(|(id, _)| Some(*id) == focused);
        let top = parent == self.root;
        if at.is_none() && (focused.is_some() || !top) {
            return;
        }
        let pressed = |modifiers, key| ui.input_mut(|i| i.consume_key(modifiers, key));
        let up = pressed(Modifiers::SHIFT, Key::Tab) || pressed(Modifiers::NONE, Key::ArrowUp);
        let down = pressed(Modifiers::NONE, Key::Tab) || pressed(Modifiers::NONE, Key::ArrowDown);
        let Some(at) = at else {
            // Opened with the mouse. In this frame egui would still move the new focus on by
            // the same key, so the first entry gets it in the next one.
            if up || down {
                self.enter = Some(parent);
                ui.ctx().request_repaint();
            }
            return;
        };
        if up {
            focus(rows[at.checked_sub(1).unwrap_or(last)].0);
        } else if down {
            focus(rows[if at == last { 0 } else { at + 1 }].0);
        }
        let (id, submenu) = rows[at];
        if submenu && pressed(Modifiers::NONE, Key::ArrowRight) {
            let open = SubMenu::id_from_widget_id(id);
            MenuState::from_ui(ui, |state, _| state.open_item = Some(open));
            self.enter = Some(id);
            ui.ctx().request_repaint();
        } else if !top && pressed(Modifiers::NONE, Key::ArrowLeft) {
            self.back = true;
        }
        let ours = egui::EventFilter {
            tab: true,
            horizontal_arrows: true,
            vertical_arrows: true,
            escape: false,
        };
        ui.memory_mut(|m| m.set_focus_lock_filter(id, ours));
    }
}

/// Clicked with Enter or Space, or by an assistive tool.
pub(crate) fn by_key(response: &egui::Response) -> bool {
    response.clicked() && !response.ctx.input(|i| i.pointer.any_click())
}

impl Desktop {
    /// Before anything is drawn: carries out what the menu was used for in the last frame, and
    /// notes what a press on its button is about to take the keyboard from.
    pub(crate) fn app_menu_frame(&mut self, ctx: &Context) {
        if let Some(action) = self.app_menu.chosen.take() {
            self.apply_menu_action(ctx, action);
            ctx.request_repaint();
        }
        if self.app_menu.shown
            && !Popup::is_any_open(ctx)
            && !ctx.input(|i| i.pointer.any_down() || i.pointer.any_released())
        {
            let focused = ctx.memory(|m| m.focused());
            self.app_menu.before = Some((focused, State::read(self, ctx)));
        }
    }

    /// The button in a title row, unless the docked rail beside it has it.
    pub(crate) fn app_menu_in_row(&mut self, ui: &mut Ui) {
        if self.rail_width() == 0.0 {
            self.app_menu_button(ui);
        }
    }

    pub(crate) fn app_menu_button(&mut self, ui: &mut Ui) {
        if !self.app_menu.shown {
            return;
        }
        let button = controls::icon_button(ui, Icon::Ellipsis, "Application menu");
        if by_key(&button) {
            self.app_menu.enter = Some(button.id);
        }
        let mut state = State::read(self, ui.ctx());
        if let Some((_, before)) = self.app_menu.before {
            state.editing = before.editing;
            state.terminal = before.terminal;
            state.tree_paste = before.tree_paste;
            (state.undo, state.redo) = (before.undo, before.redo);
        }
        let mut rows = Rows {
            state,
            chords: &self.settings.shortcuts,
            root: button.id,
            chosen: None,
            enter: self.app_menu.enter,
            back: false,
        };
        Popup::menu(&button).show(|ui| {
            rows.show(ui, MENU, button.id);
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                ui.close();
            }
            // The menu has the keyboard: an Enter that chose an entry must not reach the
            // terminal that gets the focus back in this frame.
            ui.input_mut(|i| {
                i.events
                    .retain(|e| !matches!(e, Event::Key { .. } | Event::Text(_)))
            });
        });
        let Rows { chosen, enter, .. } = rows;
        self.app_menu.enter = enter;
        self.app_menu.chosen = chosen;
        let open = Popup::is_id_open(ui.ctx(), Popup::default_response_id(&button));
        let closed = std::mem::replace(&mut self.app_menu.open, open) && !open;
        // Elsewhere the click that closed the menu may have given the keyboard to a field.
        if closed && (chosen.is_some() || ui.memory(|m| m.focused().is_none())) {
            self.app_menu.enter = None;
            ui.memory_mut(|m| match (self.app_menu.before, m.focused()) {
                (Some((Some(id), _)), _) => m.request_focus(id),
                // The entry a key chose, whose row would keep the keyboard from the explorer.
                (Some((None, _)), Some(row)) => m.surrender_focus(row),
                _ => {}
            });
            ui.ctx().request_repaint();
        }
    }

    pub(crate) fn apply_menu_action(&mut self, ctx: &Context, action: Action) {
        let state = State::read(self, ctx);
        if !state.allowed(action) {
            return;
        }
        match action {
            Action::Settings => self.open_settings(ctx, None),
            Action::Shortcuts => self.open_settings(ctx, Some(settings::Pane::Shortcuts)),
            Action::Updates => self.updates.open(ctx),
            Action::Restart => self.next = Some(Navigation::Restart),
            Action::QuitAll => self.review_terminals_to_stop(ctx),
            Action::Quit => self.next = Some(Navigation::Quit),
            Action::Find => self.run_command(ctx, Command::Find),
            Action::Workspace => self.run_command(ctx, Command::JumpPalette),
            Action::Board => self.run_command(ctx, Command::ToggleBoard),
            Action::Left => self.sidebar_open = !self.sidebar_open,
            Action::Right => self.toggle_right_sidebar(),
            Action::Status => self.settings.status_bar = !self.settings.status_bar,
            Action::AppName => self.settings.show_app_name = !self.settings.show_app_name,
            Action::Tasks => self.settings.rail_tasks = !self.settings.rail_tasks,
            Action::Automations => self.settings.rail_automations = !self.settings.rail_automations,
            Action::Zoom(step) => {
                let factor = if step == 0 {
                    1.0
                } else {
                    (ctx.zoom_factor() + f32::from(step) * 0.1).clamp(0.5, 2.0)
                };
                ctx.set_zoom_factor(factor);
                self.zoom_note = Some((
                    format!("Zoom {}%", (factor * 100.).round() as u32),
                    std::time::Instant::now(),
                ));
            }
            Action::FullScreen => {
                let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!full));
            }
            Action::Minimize => ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
            Action::Maximize => {
                let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
            }
            // AppKit's own, and only in its menu.
            Action::Front => {}
            Action::Undo | Action::Redo => {
                if let Some(KeyboardShortcut {
                    modifiers,
                    logical_key: key,
                }) = action.undo_key()
                {
                    self.app_menu.typed = true;
                    ctx.input_mut(|i| {
                        i.events.push(Event::Key {
                            key,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers,
                        });
                    });
                }
            }
            Action::Cut => ctx.send_viewport_cmd(ViewportCommand::RequestCut),
            Action::Copy => ctx.send_viewport_cmd(ViewportCommand::RequestCopy),
            Action::Paste
                if state.editing
                    && !state.blocked
                    && crate::terminal::image_paste::menu_image(ctx) => {}
            Action::Paste | Action::SelectAll if state.terminal => {
                let focused = ctx.memory(|m| m.focused());
                if let Some(tabs) = self
                    .workspace
                    .as_ref()
                    .and_then(|w| self.benches.get_mut(w))
                    && let Some(Tab::Terminal(split)) = tabs.list.get_mut(tabs.front)
                    && let Some(pane) = split
                        .leaves_mut()
                        .into_iter()
                        .find(|pane| Some(pane.input_id()) == focused)
                {
                    if matches!(action, Action::SelectAll) {
                        pane.select_all();
                    } else {
                        pane.request_paste(ctx);
                    }
                }
            }
            Action::Paste if state.tree_paste => self.paste_from_tree_menu(ctx),
            Action::Paste => crate::terminal::image_paste::menu_text(ctx),
            Action::SelectAll => {
                if let Some(id) = ctx.memory(|m| m.focused()) {
                    crate::text_menu::select_all(ctx, id);
                }
            }
            Action::About => self.open_settings(ctx, Some(settings::Pane::General)),
            Action::Setup => self.open_checklist(ctx),
            Action::Guide => ctx.open_url(egui::OpenUrl::new_tab(
                "https://github.com/saintlee83/ruca/blob/main/docs/usage.md",
            )),
            Action::Changes => ctx.open_url(egui::OpenUrl::new_tab(
                "https://github.com/saintlee83/ruca/commits/main",
            )),
            Action::Reports => {
                if let Some(home) = std::env::home_dir() {
                    let reports = home.join("Library/Logs/DiagnosticReports");
                    if reports.is_dir() {
                        crate::open_with_default_app(ctx, &reports);
                    } else {
                        self.error = Some("The crash reports folder is unavailable.".into());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn paste_for_test(app: &mut Desktop, ctx: &Context) {
    app.apply_menu_action(ctx, Action::Paste);
}

/// Chooses an entry as a click on it does: the next frame carries it out.
#[cfg(test)]
pub(crate) fn choose_for_test(app: &mut Desktop, action: Action) {
    app.app_menu.chosen = Some(action);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::{NodeT, Queryable};
    use std::io;

    #[test]
    fn explorer_menu_paste_tracks_the_focused_tree_and_its_file_selection() -> io::Result<()> {
        use std::{
            fs,
            path::PathBuf,
            time::{Duration, Instant},
        };
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        let ctx = h.ctx.clone();
        h.get_by_label("Explorer background").click();
        h.run_steps(2);
        assert!(h.state().search.tree_focused(&ctx));
        // Files can have been copied in another app, which only a paste finds out.
        assert!(State::read(h.state(), &ctx).allowed(Action::Paste));
        h.state_mut().apply_menu_action(&ctx, Action::Paste);
        assert!(!h.state().file_copy.pasting() && h.state().error.is_none());
        let said = crate::toast::said(&ctx);
        assert_eq!(said, ["There are no copied files to paste"]);
        h.state_mut().tree_anchor = Some(PathBuf::from("notes"));
        h.state_mut().tree_selection = vec![PathBuf::from("notes")];
        h.input_mut().events.push(egui::Event::Copy);
        h.run_steps(2);
        assert!(h.state().file_copy.can_paste());
        assert!(State::read(h.state(), &ctx).allowed(Action::Paste));
        assert!(!State::read(h.state(), &ctx).allowed(Action::SelectAll));
        h.state_mut().right_sidebar_open = false;
        h.state_mut().apply_menu_action(&ctx, Action::Paste);
        assert!(!h.state().file_copy.pasting());
        h.state_mut().right_sidebar_open = true;
        h.state_mut().next = Some(Navigation::Refresh);
        assert!(!State::read(h.state(), &ctx).allowed(Action::Paste));
        h.state_mut().next = None;
        h.state_mut().apply_menu_action(&ctx, Action::Paste);
        assert!(h.state().file_copy.pasting());
        assert!(!State::read(h.state(), &ctx).allowed(Action::Paste));
        let until = Instant::now() + Duration::from_secs(10);
        while h.state().file_copy.pasting() {
            h.step();
            assert!(Instant::now() < until);
        }
        assert_eq!(
            fs::read_to_string(temp.path().join("project/notes copy"))?,
            "local-only"
        );
        Ok(())
    }

    #[test]
    fn explorer_menu_paste_leaves_native_and_egui_field_routing_intact() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        let ctx = h.ctx.clone();
        h.get_by_label("Explorer background").click();
        h.run_steps(2);
        h.state_mut().tree_selection = vec!["notes".into()];
        h.input_mut().events.push(egui::Event::Copy);
        h.run_steps(2);
        assert!(State::read(h.state(), &ctx).tree_paste);
        h.state_mut().search.focus_query();
        h.run_steps(3);
        let field = State::read(h.state(), &ctx);
        assert!(field.editing && !field.tree_paste && field.allowed(Action::Paste));
        h.state_mut().apply_menu_action(&ctx, Action::Paste);
        assert!(!h.state().file_copy.pasting());
        assert!(h.state().file_copy.can_paste());

        let ctx = Context::default();
        let mut text = String::new();
        for _ in 0..3 {
            let _ = ctx.run(Default::default(), |ctx| {
                egui::Modal::new(egui::Id::new("test-entry")).show(ctx, |ui| {
                    ui.text_edit_singleline(&mut text).request_focus();
                });
            });
        }
        let dialog = State::read(h.state(), &ctx);
        assert!(dialog.blocked && dialog.editing && !dialog.tree_paste);
        h.state_mut().apply_menu_action(&ctx, Action::Paste);
        assert!(!h.state().file_copy.pasting());
        Ok(())
    }

    #[test]
    fn modal_text_fields_keep_edit_commands_and_block_navigation() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let h = crate::tests::window(temp.path())?;
        let ctx = Context::default();
        let mut url = String::from("https://example.invalid/project");
        for _ in 0..3 {
            let _ = ctx.run(Default::default(), |ctx| {
                egui::Modal::new(egui::Id::new("repository-dialog")).show(ctx, |ui| {
                    ui.text_edit_singleline(&mut url).request_focus();
                });
            });
        }
        let state = State::read(h.state(), &ctx);
        assert!(state.blocked && state.editing);
        for action in [
            Action::Undo,
            Action::Redo,
            Action::Cut,
            Action::Copy,
            Action::Paste,
            Action::SelectAll,
        ] {
            assert!(state.allowed(action));
            assert!(action.edits());
            assert!(
                !State {
                    editing: false,
                    ..state
                }
                .allowed(action)
            );
        }
        for action in [
            Action::Settings,
            Action::Find,
            Action::Workspace,
            Action::Restart,
        ] {
            assert!(!state.allowed(action));
            assert!(!action.edits());
        }
        Ok(())
    }

    #[test]
    fn getting_started_opens_a_hidden_checklist_without_leaving_the_workspace() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.settings.checklist_hidden = true;
        app.apply_menu_action(&ctx, Action::Setup);
        assert!(app.onboarding.is_some());
        app.apply_menu_action(&ctx, Action::Settings);
        assert_eq!(app.page, Page::Workbench);
        h.run_steps(3);
        h.get_by_label("Review setup");
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert!(h.state().onboarding.is_none());
        assert!(h.state().settings.checklist_hidden);
        Ok(())
    }

    #[test]
    fn checked_menu_choices_follow_settings_and_a_blocked_navigation_ignores_clicks()
    -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        let ctx = h.ctx.clone();
        let before = h.state().settings.status_bar;
        h.state_mut().apply_menu_action(&ctx, Action::Status);
        assert_eq!(
            State::read(h.state(), &ctx).checked(Action::Status),
            !before
        );
        let app = h.state_mut();
        app.settings.app_rail = false;
        let tasks = app.settings.rail_tasks;
        app.apply_menu_action(&ctx, Action::Tasks);
        assert_eq!(app.settings.rail_tasks, tasks);
        app.settings.app_rail = true;
        app.apply_menu_action(&ctx, Action::Tasks);
        assert_ne!(app.settings.rail_tasks, tasks);
        app.next = Some(Navigation::Refresh);
        app.apply_menu_action(&ctx, Action::Restart);
        assert!(matches!(app.next, Some(Navigation::Refresh)));
        app.next = None;
        let tabs = app.benches[app.workspace.as_ref().unwrap()].list.len();
        app.apply_menu_action(&ctx, Action::Settings);
        assert_eq!(app.page, Page::Settings);
        app.apply_menu_action(&ctx, Action::Shortcuts);
        assert_eq!(app.settings_pane, settings::Pane::Shortcuts);
        app.close_settings(&ctx);
        assert_eq!(app.page, Page::Workbench);
        assert_eq!(
            app.benches[app.workspace.as_ref().unwrap()].list.len(),
            tabs
        );
        Ok(())
    }

    #[test]
    fn native_select_all_uses_the_focused_unicode_field_without_typing_a_shortcut() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        let ctx = Context::default();
        let id = egui::Id::new("active-edit");
        let mut text = "한글 abc".to_owned();
        let field = |ctx: &Context, text: &mut String| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.add(egui::TextEdit::singleline(text).id(id));
            });
        };
        let _ = ctx.run(Default::default(), |ctx| {
            field(ctx, &mut text);
            ctx.memory_mut(|m| m.request_focus(id));
        });
        let _ = ctx.run(Default::default(), |ctx| {
            h.state_mut().apply_menu_action(ctx, Action::SelectAll);
            assert!(!ctx.input(|i| i.key_pressed(egui::Key::A)));
            field(ctx, &mut text);
        });
        let range = egui::TextEdit::load_state(&ctx, id)
            .unwrap()
            .cursor
            .char_range()
            .unwrap();
        assert_eq!(range.as_sorted_char_range(), 0..text.chars().count());
        Ok(())
    }

    fn point(h: &mut egui_kittest::Harness<'_, Desktop>, label: &str) {
        // The menu is drawn over what else may have the label.
        let at = h.get_all_by_label(label).last().unwrap().rect().center();
        h.input_mut().events.push(Event::PointerMoved(at));
        h.step();
        for pressed in [true, false] {
            h.input_mut().events.push(Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            h.step();
        }
        h.run_steps(2);
    }

    fn press(h: &mut egui_kittest::Harness<'_, Desktop>, keys: &[Key]) {
        for key in keys {
            h.key_press(*key);
            h.run_steps(4);
        }
    }

    fn count(h: &egui_kittest::Harness<'_, Desktop>, label: &str) -> usize {
        h.query_all_by_label(label).count()
    }

    #[test]
    fn the_button_is_once_in_the_title_row_of_every_page_and_not_beside_a_menu_bar()
    -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        for (rail, hides, sidebar) in [
            (true, false, true),
            (true, true, true),
            (false, false, true),
            (true, true, false),
            (false, false, false),
            (true, false, false),
        ] {
            for page in [Page::Workbench, Page::Skills, Page::Settings] {
                for shown in [true, false] {
                    let app = h.state_mut();
                    app.app_menu.shown = shown;
                    app.settings.app_rail = rail;
                    app.settings.rail_auto_hide = hides;
                    app.sidebar_open = sidebar;
                    app.page = page;
                    h.run_steps(2);
                    assert_eq!(count(&h, "Application menu"), usize::from(shown));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn the_button_s_menu_has_the_entries_with_the_user_s_keys_and_runs_them() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        let app = h.state_mut();
        app.app_menu.shown = true;
        app.settings.shortcuts.insert(
            shortcuts::name(Command::ToggleSidebar),
            shortcuts::Chord::of_binding(Modifiers::ALT, Some(Key::F7)).into(),
        );
        h.run_steps(2);
        let ctx = h.ctx.clone();
        let f7 = ctx.format_shortcut(&KeyboardShortcut::new(Modifiers::ALT, Key::F7));
        point(&mut h, "Application menu");
        point(&mut h, "File");
        assert_eq!((count(&h, "Exit"), count(&h, "Restart Ruca")), (1, 1));
        point(&mut h, "Help");
        assert_eq!(count(&h, "Exit"), 0);
        assert_eq!(
            (count(&h, "About Ruca"), count(&h, "Show Crash Reports")),
            (1, 0)
        );
        point(&mut h, "View");
        point(&mut h, "Appearance");
        let left = h.get_by_label("Show Left Sidebar");
        assert_eq!(
            left.accesskit_node().data().keyboard_shortcut(),
            Some(f7.as_str())
        );
        assert_eq!(
            left.accesskit_node().toggled(),
            Some(egui::accesskit::Toggled::True)
        );
        point(&mut h, "Show Left Sidebar");
        assert!(!h.state().sidebar_open);
        assert_eq!(count(&h, "Appearance"), 0);
        point(&mut h, "Application menu");
        point(&mut h, "View");
        point(&mut h, "Appearance");
        let app_name = h.state().settings.show_app_name;
        point(&mut h, "Show Titlebar App Name");
        assert_ne!(h.state().settings.show_app_name, app_name);
        Ok(())
    }

    #[test]
    fn an_edit_from_the_button_s_menu_reaches_the_field_that_had_the_keyboard() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        h.state_mut().app_menu.shown = true;
        h.state_mut().search.focus_query();
        h.run_steps(3);
        let field = h.ctx.memory(|m| m.focused()).unwrap();
        h.input_mut().events.push(Event::Text("한글 abc".into()));
        h.run_steps(2);
        point(&mut h, "Application menu");
        assert_ne!(h.ctx.memory(|m| m.focused()), Some(field));
        point(&mut h, "Edit");
        point(&mut h, "Select All");
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(field));
        let range = egui::TextEdit::load_state(&h.ctx, field)
            .unwrap()
            .cursor
            .char_range()
            .unwrap();
        assert_eq!(range.as_sorted_char_range(), 0..6);
        // Without a field, a terminal or a file to take it, there is nothing to cut.
        h.ctx.memory_mut(|m| m.surrender_focus(field));
        h.run_steps(2);
        point(&mut h, "Application menu");
        point(&mut h, "Edit");
        assert!(h.get_by_label("Cut").accesskit_node().is_disabled());
        assert!(!h.get_by_label("Find…").accesskit_node().is_disabled());
        Ok(())
    }

    #[test]
    fn undo_and_redo_come_first_in_edit_of_both_menus() {
        for menu in [On::Bar, On::Button] {
            let edit = MENU.iter().find_map(|entry| match entry {
                More("Edit", entries) => Some(entries),
                _ => None,
            });
            let names: Vec<_> = edit
                .unwrap()
                .iter()
                .filter_map(|entry| match entry {
                    Item(label, _, on) if on.has(menu) => Some(*label),
                    Line(on) if on.has(menu) => Some("-"),
                    _ => None,
                })
                .collect();
            let first = ["Undo", "Redo", "-", "Cut", "Copy", "Paste", "Select All"];
            assert_eq!(names[..7], first);
        }
    }

    #[test]
    fn undo_and_redo_from_the_button_s_menu_change_the_field_once() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        let app = h.state_mut();
        app.app_menu.shown = true;
        // An edited key file can give a command the key of Undo.
        app.settings.shortcuts.insert(
            shortcuts::name(Command::ToggleSidebar),
            shortcuts::Chord::of_binding(Modifiers::COMMAND, Some(Key::Z)).into(),
        );
        app.search.focus_query();
        let sidebar = app.sidebar_open;
        h.run_steps(3);
        let field = h.ctx.memory(|m| m.focused());
        // Each pause leaves an undo point of its own.
        for typed in ["one", "two", "three"] {
            h.input_mut().events.push(Event::Text(typed.into()));
            h.run_steps(90);
        }
        let mut choose = |label: &str| {
            point(&mut h, "Application menu");
            point(&mut h, "Edit");
            point(&mut h, label);
            assert_eq!(h.ctx.memory(|m| m.focused()), field);
            assert_eq!(h.state().sidebar_open, sidebar);
            h.state().search.draft.query.clone()
        };
        assert_eq!(choose("Undo"), "onetwo");
        assert_eq!(choose("Undo"), "one");
        assert_eq!(choose("Redo"), "onetwo");
        h.state_mut().search.draft.query.clear();
        h.ctx.memory_mut(|m| m.surrender_focus(field.unwrap()));
        h.run_steps(2);
        point(&mut h, "Application menu");
        point(&mut h, "Edit");
        for label in ["Undo", "Redo"] {
            assert!(h.get_by_label(label).accesskit_node().is_disabled());
        }
        Ok(())
    }

    #[test]
    fn undo_chosen_with_the_keys_reaches_the_explorer() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        h.state_mut().app_menu.shown = true;
        // The button is drawn before the explorer in the rail and after it in the tab strip.
        for rail in [true, false] {
            let app = h.state_mut();
            app.settings.app_rail = rail;
            app.sidebar_open = rail;
            let workspace = app.workspace.clone().unwrap();
            app.change_entry(crate::sidebar::Prompt::Rename {
                workspace,
                path: "notes".into(),
                name: "renamed".into(),
            })?;
            app.tree_keys = true;
            h.run_steps(3);
            assert_eq!(h.ctx.memory(|m| m.focused()), None);
            point(&mut h, "Application menu");
            press(&mut h, &[Key::ArrowDown, Key::ArrowDown, Key::ArrowRight]);
            assert!(h.get_by_label("Undo").accesskit_node().is_focused());
            press(&mut h, &[Key::Enter]);
            assert!(temp.path().join("project/notes").exists());
        }
        Ok(())
    }

    #[test]
    fn keys_walk_the_button_s_menu_and_stay_in_it() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        h.state_mut().app_menu.shown = true;
        h.state_mut().page = Page::Skills;
        h.run_steps(2);
        let has = |h: &egui_kittest::Harness<'_, Desktop>, label: &str| {
            h.get_all_by_label(label)
                .any(|node| node.accesskit_node().is_focused())
        };
        h.get_by_label("Application menu").focus();
        h.run_steps(2);
        press(&mut h, &[Key::Enter]);
        assert!(has(&h, "File"));
        press(&mut h, &[Key::ArrowUp]);
        assert!(has(&h, "Help"));
        press(&mut h, &[Key::ArrowDown, Key::Tab, Key::ArrowDown]);
        assert!(has(&h, "View"));
        press(&mut h, &[Key::ArrowRight]);
        // Jump to Workspace… and the board need the workbench in front.
        assert!(has(&h, "Appearance"));
        press(&mut h, &[Key::Enter, Key::ArrowDown]);
        assert!(has(&h, "Show Status Bar"));
        press(&mut h, &[Key::ArrowLeft]);
        assert!(has(&h, "Appearance") && count(&h, "Show Status Bar") == 0);
        press(&mut h, &[Key::ArrowLeft]);
        assert!(has(&h, "View") && count(&h, "Appearance") == 0);
        // Escape closes the menu, not the page under it.
        press(&mut h, &[Key::Escape]);
        assert_eq!(count(&h, "View"), 0);
        assert!(h.state().page == Page::Skills && has(&h, "Application menu"));
        let bar = h.state().settings.status_bar;
        press(
            &mut h,
            &[
                Key::Enter,
                Key::ArrowDown,
                Key::ArrowDown,
                Key::ArrowRight,
                Key::ArrowRight,
                Key::ArrowDown,
                Key::Enter,
            ],
        );
        assert_ne!(h.state().settings.status_bar, bar);
        assert_eq!(count(&h, "View"), 0);
        Ok(())
    }

    #[test]
    fn a_command_on_an_arrow_key_waits_until_the_menu_is_closed() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        let app = h.state_mut();
        app.app_menu.shown = true;
        // The button is in the row of tabs, which is drawn after the commands had their keys.
        app.settings.app_rail = false;
        app.sidebar_open = false;
        app.settings.shortcuts.insert(
            shortcuts::name(Command::ToggleSidebar),
            shortcuts::Chord::of_binding(Modifiers::NONE, Some(Key::ArrowDown)).into(),
        );
        h.run_steps(2);
        point(&mut h, "Application menu");
        press(&mut h, &[Key::ArrowUp]);
        assert!(h.get_by_label("File").accesskit_node().is_focused());
        press(&mut h, &[Key::ArrowDown]);
        assert!(!h.state().sidebar_open);
        assert!(h.get_by_label("Edit").accesskit_node().is_focused());
        press(&mut h, &[Key::Escape, Key::ArrowDown]);
        assert!(h.state().sidebar_open);
        Ok(())
    }

    #[test]
    fn a_key_that_chooses_an_entry_is_not_typed_into_the_field_behind_the_menu() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        h.state_mut().app_menu.shown = true;
        h.state_mut().search.focus_query();
        h.run_steps(3);
        h.input_mut().events.push(Event::Text("ab".into()));
        h.run_steps(2);
        let field = h.ctx.memory(|m| m.focused());
        point(&mut h, "Application menu");
        press(&mut h, &[Key::ArrowUp]);
        assert!(h.get_by_label("File").accesskit_node().is_focused());
        press(&mut h, &[Key::ArrowDown, Key::ArrowRight]);
        assert!(h.get_by_label("Undo").accesskit_node().is_focused());
        h.input_mut().events.push(Event::Text(" ".into()));
        press(&mut h, &[Key::ArrowDown; 5]);
        h.input_mut().events.push(Event::Text(" ".into()));
        assert!(h.get_by_label("Select All").accesskit_node().is_focused());
        press(&mut h, &[Key::Space]);
        assert_eq!(count(&h, "Select All"), 0);
        assert_eq!(h.ctx.memory(|m| m.focused()), field);
        assert_eq!(h.state().search.draft.query, "ab");
        Ok(())
    }
}
