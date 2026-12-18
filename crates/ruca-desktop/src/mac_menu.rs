//! AppKit dispatches menu clicks into the next frame. Leave winit's app
//! delegate, Services, Hide, Quit and the user's keyboard bindings in place.
use crate::{Desktop, Navigation, Page, Tab, settings, shortcuts::Command, updates::Updates};
use eframe::egui::{self, Context, ViewportCommand};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained,
    runtime::Sel, sel,
};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSMenu, NSMenuItem};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString, ns_string};
use std::sync::mpsc::{self, Receiver, SyncSender};

struct Dispatch {
    ctx: Context,
    send: SyncSender<usize>,
}

define_class!(
    // SAFETY: NSObject has no subclass requirements. This type is used only
    // as a main-thread target for the menu items installed below.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Dispatch]
    struct RucaMenuTarget;
    // SAFETY: No additional requirements for NSObjectProtocol.
    unsafe impl NSObjectProtocol for RucaMenuTarget {}
    impl RucaMenuTarget {
        #[unsafe(method(rucaMenuSelected:))]
        fn selected(&self, sender: &NSMenuItem) {
            if let Ok(index) = usize::try_from(sender.tag())
                && self.ivars().send.try_send(index).is_ok()
            {
                self.ivars().ctx.request_repaint();
            }
        }
    }
);

#[derive(Clone, Copy)]
enum Action {
    Settings,
    Shortcuts,
    Updates,
    Restart,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Find,
    Workspace,
    Board,
    Zoom(i8),
    Left,
    Right,
    Status,
    Tasks,
    Automations,
    Guide,
    Changes,
    Reports,
}

pub(crate) struct Bar {
    // AppKit menu targets are weak references.
    target: Retained<RucaMenuTarget>,
    items: Vec<(Action, Retained<NSMenuItem>)>,
    clicks: Receiver<usize>,
    previous: Option<State>,
}

#[derive(Clone, Copy, PartialEq)]
struct State {
    blocked: bool,
    workspace: bool,
    left: bool,
    right: bool,
    status: bool,
    rail: bool,
    tasks: bool,
    automations: bool,
    editing: bool,
    terminal: bool,
}

impl State {
    fn read(app: &Desktop, ctx: &Context) -> Self {
        let focused = ctx.memory(|m| m.focused());
        let editing = focused.is_some_and(|id| egui::TextEdit::load_state(ctx, id).is_some());
        Self {
            blocked: app.form.is_some()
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
            rail: app.settings.app_rail,
            tasks: app.settings.rail_tasks,
            automations: app.settings.rail_automations,
            editing,
            terminal: app.terminal_has_keyboard() && !editing,
        }
    }

    fn checked(self, action: Action) -> bool {
        match action {
            Action::Left => self.left,
            Action::Right => self.right,
            Action::Status => self.status,
            Action::Tasks => self.tasks,
            Action::Automations => self.automations,
            _ => false,
        }
    }

    fn allowed(self, action: Action) -> bool {
        if self.blocked {
            return false;
        }
        match action {
            Action::Tasks | Action::Automations => self.rail,
            Action::Cut => self.editing,
            Action::SelectAll | Action::Paste => self.editing || self.terminal,
            Action::Workspace | Action::Board | Action::Right => self.workspace,
            _ => true,
        }
    }
}

fn submenu(mtm: MainThreadMarker, parent: &NSMenu, label: &str) -> Retained<NSMenu> {
    let title = NSString::from_str(label);
    let child = NSMenu::initWithTitle(NSMenu::alloc(mtm), &title);
    let item = NSMenuItem::new(mtm);
    item.setTitle(&title);
    item.setSubmenu(Some(&child));
    parent.addItem(&item);
    child
}

fn native(mtm: MainThreadMarker, menu: &NSMenu, label: &str, action: Sel) {
    // SAFETY: All callers pass standard single-sender AppKit actions.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(label),
            Some(action),
            ns_string!(""),
        )
    };
    menu.addItem(&item);
}

impl Bar {
    pub(super) fn install(ctx: &Context) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let app = NSApplication::sharedApplication(mtm);
        if app.activationPolicy() != NSApplicationActivationPolicy::Regular {
            return None;
        }
        let root = app.mainMenu()?;
        let application = root.itemAtIndex(0)?.submenu()?;
        let (send, clicks) = mpsc::sync_channel(16);
        let this = RucaMenuTarget::alloc(mtm).set_ivars(Dispatch {
            ctx: ctx.clone(),
            send,
        });
        // SAFETY: NSObject's init returns an instance of this class.
        let target = unsafe { msg_send![super(this), init] };
        let mut bar = Self {
            target,
            items: Vec::new(),
            clicks,
            previous: None,
        };
        let sep = |menu: &NSMenu| menu.addItem(&NSMenuItem::separatorItem(mtm));

        // Insert before the existing service items, keeping the system menu.
        let at = application.numberOfItems().min(1);
        application.insertItem_atIndex(&NSMenuItem::separatorItem(mtm), at);
        for (label, action) in [
            ("Restart Ruca", Action::Restart),
            ("Check for Updates…", Action::Updates),
            ("Settings…", Action::Settings),
        ] {
            if matches!(action, Action::Updates) && !Updates::configured() {
                continue;
            }
            let item = bar.item(label, action);
            application.insertItem_atIndex(&item, at + 1);
        }
        let edit = submenu(mtm, &root, "Edit");
        edit.setAutoenablesItems(false);
        for (label, action) in [
            ("Cut", Action::Cut),
            ("Copy", Action::Copy),
            ("Paste", Action::Paste),
            ("Select All", Action::SelectAll),
            ("Find…", Action::Find),
        ] {
            edit.addItem(&bar.item(label, action));
        }
        let view = submenu(mtm, &root, "View");
        view.addItem(&bar.item("Jump to Workspace…", Action::Workspace));
        view.addItem(&bar.item("Workspace Board", Action::Board));
        let appearance = submenu(mtm, &view, "Appearance");
        appearance.setAutoenablesItems(false);
        for (label, action) in [
            ("Show Left Sidebar", Action::Left),
            ("Show Right Sidebar", Action::Right),
            ("Show Status Bar", Action::Status),
            ("Show Tasks Button", Action::Tasks),
            ("Show Automations Button", Action::Automations),
        ] {
            appearance.addItem(&bar.item(label, action));
        }
        sep(&view);
        for (label, step) in [("Zoom In", 1), ("Zoom Out", -1), ("Actual Size", 0)] {
            view.addItem(&bar.item(label, Action::Zoom(step)));
        }
        sep(&view);
        native(mtm, &view, "Toggle Full Screen", sel!(toggleFullScreen:));
        let windows = submenu(mtm, &root, "Window");
        native(mtm, &windows, "Minimize", sel!(performMiniaturize:));
        native(mtm, &windows, "Zoom", sel!(performZoom:));
        sep(&windows);
        native(mtm, &windows, "Bring All to Front", sel!(arrangeInFront:));
        app.setWindowsMenu(Some(&windows));
        let help = submenu(mtm, &root, "Help");
        for (label, action) in [
            ("Getting Started", Action::Guide),
            ("Keyboard Shortcuts", Action::Shortcuts),
            ("Changelog", Action::Changes),
            ("Show Crash Reports", Action::Reports),
        ] {
            help.addItem(&bar.item(label, action));
        }
        app.setHelpMenu(Some(&help));
        Some(bar)
    }

    fn item(&mut self, label: &str, action: Action) -> Retained<NSMenuItem> {
        let item = NSMenuItem::new(self.target.mtm());
        item.setTitle(&NSString::from_str(label));
        item.setTag(self.items.len() as isize);
        // SAFETY: The tag indexes our retained item list. RucaMenuTarget
        // implements this selector with exactly one NSMenuItem sender.
        unsafe {
            item.setTarget(Some(&self.target));
            item.setAction(Some(sel!(rucaMenuSelected:)));
        }
        self.items.push((action, item.clone()));
        item
    }
}

impl Desktop {
    pub(crate) fn sync_mac_menu(&mut self, ctx: &Context) {
        if self.mac_menu.is_none() {
            return;
        }
        let now = State::read(self, ctx);
        let Some(bar) = &mut self.mac_menu else {
            return;
        };
        if bar.previous == Some(now) {
            return;
        }
        for (action, item) in &bar.items {
            item.setEnabled(now.allowed(*action));
            item.setState(isize::from(now.checked(*action)));
        }
        bar.previous = Some(now);
    }

    pub(crate) fn mac_menu_action(&mut self, ctx: &Context) {
        let Some(bar) = &self.mac_menu else {
            return;
        };
        let Ok(index) = bar.clicks.try_recv() else {
            return;
        };
        let Some((action, _)) = bar.items.get(index) else {
            return;
        };
        self.apply_menu_action(ctx, *action);
        ctx.request_repaint();
    }

    fn apply_menu_action(&mut self, ctx: &Context, action: Action) {
        let state = State::read(self, ctx);
        if !state.allowed(action) {
            return;
        }
        match action {
            Action::Settings => self.open_settings(ctx, None),
            Action::Shortcuts => self.open_settings(ctx, Some(settings::Pane::Shortcuts)),
            Action::Updates => self.updates.open(ctx),
            Action::Restart => self.next = Some(Navigation::Restart),
            Action::Find => self.run_command(ctx, Command::Find),
            Action::Workspace => self.run_command(ctx, Command::JumpPalette),
            Action::Board => self.run_command(ctx, Command::ToggleBoard),
            Action::Left => self.sidebar_open = !self.sidebar_open,
            Action::Right => self.right_sidebar_open = !self.right_sidebar_open,
            Action::Status => self.settings.status_bar = !self.settings.status_bar,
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
            Action::Cut => ctx.send_viewport_cmd(ViewportCommand::RequestCut),
            Action::Copy => ctx.send_viewport_cmd(ViewportCommand::RequestCopy),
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
            Action::Paste => ctx.send_viewport_cmd(ViewportCommand::RequestPaste),
            Action::SelectAll => {
                // TextEdit clamps the endpoints to its current galley. A
                // synthesized key here could trigger a remapped app shortcut.
                if let Some(id) = ctx.memory(|m| m.focused())
                    && let Some(mut edit) = egui::TextEdit::load_state(ctx, id)
                {
                    use egui::text::{CCursor, CCursorRange};
                    edit.cursor.set_char_range(Some(CCursorRange::two(
                        CCursor::new(0),
                        CCursor::new(usize::MAX),
                    )));
                    edit.store(ctx, id);
                }
            }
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
                        crate::open_with_default_app(&reports);
                    } else {
                        self.error = Some("The crash reports folder is unavailable.".into());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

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
}
