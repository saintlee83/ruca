//! AppKit dispatches menu clicks into the next frame. Leave winit's app
//! delegate, Services, Hide, Quit and the user's keyboard bindings in place.
use crate::Desktop;
use crate::app_menu::{Action, Entry, FILE, MENU, On, State};
use crate::shortcuts::Chords;
use eframe::egui::Context;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained,
    runtime::Sel, sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSMenu, NSMenuItem, NSResponder,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use std::cell::{Cell, OnceCell};
use std::sync::mpsc::{self, Receiver, SyncSender};

struct Dispatch {
    ctx: Context,
    send: SyncSender<usize>,
    actions: OnceCell<Vec<Action>>,
    state: Cell<Option<State>>,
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
        #[unsafe(method(validateMenuItem:))]
        fn validate_item(&self, sender: &NSMenuItem) -> bool {
            self.may_select(sender)
        }

        #[unsafe(method(rucaMenuSelected:))]
        fn selected(&self, sender: &NSMenuItem) {
            self.dispatch(sender);
        }
    }
);

impl RucaMenuTarget {
    fn may_select(&self, sender: &NSMenuItem) -> bool {
        let Some(action) = self.action_for(sender) else {
            return false;
        };
        if let Some(able) = self.native_undo(action, false) {
            return able;
        }
        if let Some(selector) = action.edit_selector() {
            // SAFETY: These are standard AppKit one-argument editing actions.
            // Resolve at menu opening, including changes in native web focus
            // that have not produced another egui frame.
            let app = NSApplication::sharedApplication(self.mtm());
            if unsafe { app.targetForAction(selector) }.is_some() {
                return true;
            }
        }
        self.ivars().state.get().is_some_and(|s| s.allowed(action))
    }

    fn dispatch(&self, sender: &NSMenuItem) {
        let Some(action) = self.action_for(sender) else {
            return;
        };
        if self.native_undo(action, true).is_some() {
            return;
        }
        if let Some(selector) = action.edit_selector() {
            let app = NSApplication::sharedApplication(self.mtm());
            // SAFETY: Cut, Copy, Paste and Select All take a single sender.
            // A nil target lets the focused WebKit view or field editor
            // handle the action before falling back to an egui widget.
            if unsafe { app.sendAction_to_from(selector, None, Some(sender)) } {
                return;
            }
        }
        if let Ok(index) = usize::try_from(sender.tag())
            && self.ivars().send.try_send(index).is_ok()
        {
            self.ivars().ctx.request_repaint();
        }
    }

    /// Undo and Redo of the web page or native field that has the keyboard, by its undo
    /// manager: whether it can, and doing it. None leaves them to egui.
    fn native_undo(&self, action: Action, run: bool) -> Option<bool> {
        let redo = action.redoes()?;
        let app = NSApplication::sharedApplication(self.mtm());
        // Not `undo:`, which every window answers, also while egui has the keyboard.
        // SAFETY: Only looks up who takes a standard one-argument editing action.
        let text = unsafe { app.targetForAction(sel!(selectAll:)) }?;
        let text = text.downcast::<NSResponder>().ok()?;
        // SAFETY: Getters and actions of NSResponder and NSUndoManager without arguments.
        unsafe {
            let manager: Option<Retained<NSObject>> = msg_send![&*text, undoManager];
            let Some(manager) = manager else {
                return Some(false);
            };
            let able: bool = if redo {
                msg_send![&*manager, canRedo]
            } else {
                msg_send![&*manager, canUndo]
            };
            if run && able {
                let () = if redo {
                    msg_send![&*manager, redo]
                } else {
                    msg_send![&*manager, undo]
                };
            }
            Some(able)
        }
    }

    fn action_for(&self, item: &NSMenuItem) -> Option<Action> {
        self.ivars()
            .actions
            .get()?
            .get(usize::try_from(item.tag()).ok()?)
            .copied()
    }
}

impl Action {
    /// Whether it is Redo, of the two that a native undo manager does.
    fn redoes(self) -> Option<bool> {
        match self {
            Self::Undo => Some(false),
            Self::Redo => Some(true),
            _ => None,
        }
    }

    fn edit_selector(self) -> Option<Sel> {
        match self {
            Self::Cut => Some(sel!(cut:)),
            Self::Copy => Some(sel!(copy:)),
            Self::Paste => Some(sel!(paste:)),
            Self::SelectAll => Some(sel!(selectAll:)),
            _ => None,
        }
    }

    /// What AppKit does by itself for the window in front.
    fn window_selector(self) -> Option<Sel> {
        match self {
            Self::FullScreen => Some(sel!(toggleFullScreen:)),
            Self::Minimize => Some(sel!(performMiniaturize:)),
            Self::Maximize => Some(sel!(performZoom:)),
            Self::Front => Some(sel!(arrangeInFront:)),
            _ => None,
        }
    }
}

pub(crate) struct Bar {
    // AppKit menu targets are weak references.
    target: Retained<RucaMenuTarget>,
    items: Vec<(Action, &'static str, Retained<NSMenuItem>)>,
    /// The key map the titles show.
    titled: Option<Chords>,
    clicks: Receiver<usize>,
}

pub(crate) fn submenu(mtm: MainThreadMarker, parent: &NSMenu, label: &str) -> Retained<NSMenu> {
    let title = NSString::from_str(label);
    let child = NSMenu::initWithTitle(NSMenu::alloc(mtm), &title);
    let item = NSMenuItem::new(mtm);
    item.setTitle(&title);
    item.setSubmenu(Some(&child));
    parent.addItem(&item);
    child
}

/// An item of a standard action, with the key that Command makes a shortcut for it.
pub(crate) fn native(
    mtm: MainThreadMarker,
    menu: &NSMenu,
    label: &str,
    action: Sel,
    key: &str,
) -> Retained<NSMenuItem> {
    // SAFETY: All callers pass standard single-sender AppKit actions.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(label),
            Some(action),
            &NSString::from_str(key),
        )
    };
    menu.addItem(&item);
    item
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
            actions: OnceCell::new(),
            state: Cell::new(None),
        });
        // SAFETY: NSObject's init returns an instance of this class.
        let target = unsafe { msg_send![super(this), init] };
        let mut bar = Self {
            target,
            items: Vec::new(),
            titled: None,
            clicks,
        };
        for entry in MENU {
            let Entry::More(title, entries) = entry else {
                continue;
            };
            if *title != FILE {
                let menu = submenu(mtm, &root, title);
                bar.fill(mtm, &menu, entries);
                match *title {
                    "Window" => app.setWindowsMenu(Some(&menu)),
                    "Help" => app.setHelpMenu(Some(&menu)),
                    _ => {}
                }
                continue;
            }
            // Insert before the existing service items, keeping the system menu.
            let mut at = application.numberOfItems().min(1);
            application.insertItem_atIndex(&NSMenuItem::separatorItem(mtm), at);
            for entry in *entries {
                if let Entry::Item(label, action, on) = entry
                    && on.has(On::Bar)
                    && action.offered()
                {
                    at += 1;
                    application.insertItem_atIndex(&bar.item(label, *action), at);
                }
            }
        }
        bar.target
            .ivars()
            .actions
            .set(bar.items.iter().map(|(action, ..)| *action).collect())
            .ok()?;
        Some(bar)
    }

    fn item(&mut self, label: &'static str, action: Action) -> Retained<NSMenuItem> {
        let item = NSMenuItem::new(self.target.mtm());
        item.setTitle(&NSString::from_str(label));
        item.setTag(self.items.len() as isize);
        // SAFETY: The tag indexes our retained item list. RucaMenuTarget
        // implements this selector with exactly one NSMenuItem sender.
        unsafe {
            item.setTarget(Some(&self.target));
            item.setAction(Some(sel!(rucaMenuSelected:)));
        }
        self.items.push((action, label, item.clone()));
        item
    }

    fn fill(&mut self, mtm: MainThreadMarker, menu: &NSMenu, entries: &'static [Entry]) {
        for entry in entries {
            match entry {
                Entry::Item(label, action, on) if on.has(On::Bar) && action.offered() => {
                    match action.window_selector() {
                        Some(selector) => {
                            native(mtm, menu, label, selector, "");
                        }
                        None => menu.addItem(&self.item(label, *action)),
                    }
                }
                Entry::More(label, inner) => {
                    let child = submenu(mtm, menu, label);
                    child.setAutoenablesItems(false);
                    self.fill(mtm, &child, inner);
                }
                Entry::Line(on) if on.has(On::Bar) => {
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                }
                Entry::Item(..) | Entry::Line(_) => {}
            }
        }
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
        let chords = &self.settings.shortcuts;
        if bar.titled.as_ref() != Some(chords) {
            for (action, label, item) in &bar.items {
                // Orca's hint after the title. A key equivalent would take the key from the
                // terminal or field that has the keyboard.
                if let Some(keys) = action.keys(ctx, chords) {
                    item.setTitle(&NSString::from_str(&format!("{label}\t{keys}")));
                } else {
                    item.setTitle(&NSString::from_str(label));
                }
            }
            bar.titled = Some(chords.clone());
        }
        if bar.target.ivars().state.replace(Some(now)) == Some(now) {
            return;
        }
        for (action, _, item) in &bar.items {
            item.setEnabled(now.allowed(*action));
            item.setState(isize::from(now.checked(*action)));
        }
    }

    pub(crate) fn mac_menu_action(&mut self, ctx: &Context) {
        let Some(bar) = &self.mac_menu else {
            return;
        };
        let Ok(index) = bar.clicks.try_recv() else {
            return;
        };
        let Some((action, ..)) = bar.items.get(index) else {
            return;
        };
        self.apply_menu_action(ctx, *action);
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appkit_edits_the_focused_native_field_and_moves_the_window() {
        assert_eq!(Action::Paste.edit_selector(), Some(sel!(paste:)));
        for action in [Action::Cut, Action::Copy, Action::Paste, Action::SelectAll] {
            assert!(action.edits() && action.edit_selector().is_some());
            assert!(action.redoes().is_none());
        }
        // By the undo manager, for a window answers `undo:` itself.
        for (action, redo) in [(Action::Undo, false), (Action::Redo, true)] {
            assert!(action.edits() && action.edit_selector().is_none());
            assert_eq!(action.redoes(), Some(redo));
        }
        assert!(Action::Settings.edit_selector().is_none());
        assert_eq!(Action::Front.window_selector(), Some(sel!(arrangeInFront:)));
    }
}
