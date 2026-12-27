//! Browser-local commands are eligible only while a browser owns the active
//! tab and no other editor, overlay or composition owns the keyboard.
use super::{
    Browser, Told, address, egui, native, open_external, page_menu::Choice, slow, suggest,
};
use crate::{Desktop, Tab, shortcuts};
use egui::{Context, Event, Key, Modifiers};
use std::path::Path;
use url::{Position, Url};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Back,
    Forward,
    Reload,
    HardReload,
    Stop,
    Address,
    Find,
    CloseFind,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    StopPicking,
}

impl Action {
    pub fn repeats(self) -> bool {
        matches!(self, Self::ZoomIn | Self::ZoomOut)
    }

    fn key(key: Key, shift: bool) -> Option<Self> {
        Some(match (key, shift) {
            (Key::L, false) => Self::Address,
            (Key::R, false) => Self::Reload,
            (Key::R, true) => Self::HardReload,
            (Key::F, false) => Self::Find,
            (Key::OpenBracket, false) => Self::Back,
            (Key::CloseBracket, false) => Self::Forward,
            (Key::Equals | Key::Plus, _) => Self::ZoomIn,
            (Key::Minus, false) => Self::ZoomOut,
            (Key::Num0, false) => Self::ZoomReset,
            _ => return None,
        })
    }

    /// WebKit normally receives these before winit. Prefer the character,
    /// falling back to the physical key when an IME layout supplies no Latin letter.
    pub fn native(chars: &str, code: u16, shift: bool) -> Option<Self> {
        let key = match chars {
            "[" => Key::OpenBracket,
            "]" => Key::CloseBracket,
            "=" | "+" => Key::Equals,
            "-" => Key::Minus,
            "0" => Key::Num0,
            "L" | "l" => Key::L,
            "F" | "f" => Key::F,
            "R" | "r" => Key::R,
            s if s.is_empty() || !s.is_ascii() => match code {
                37 => Key::L,
                3 => Key::F,
                15 => Key::R,
                33 => Key::OpenBracket,
                30 => Key::CloseBracket,
                24 => Key::Equals,
                27 => Key::Minus,
                29 => Key::Num0,
                _ => return None,
            },
            _ => return None,
        };
        Self::key(key, shift)
    }
}

/// WebKit receives command equivalents before winit. Keep user remaps
/// authoritative here as well, including an explicitly unbound Find.
#[derive(Default, Clone, Copy)]
pub(super) struct Overrides {
    blocked: u16,
    find: u16,
}

impl Overrides {
    fn read(chords: &shortcuts::Chords) -> Self {
        let mut result = Self::default();
        if chords.is_empty() {
            return result;
        }
        let find = shortcuts::name(shortcuts::Command::Find);
        if chords.contains_key(&find) {
            result.blocked |= 1 << Action::Find as u16;
        }
        for (name, bound) in chords {
            for (mods, key) in bound.chords().iter().filter_map(shortcuts::Chord::keys) {
                if mods.command
                    && !mods.alt
                    && !mods.ctrl
                    && let Some(action) = key.and_then(|key| Action::key(key, mods.shift))
                {
                    let bit = 1 << action as u16;
                    if name == &find {
                        result.find |= bit;
                    } else {
                        result.blocked |= bit;
                    }
                }
            }
        }
        result
    }

    pub fn resolve(self, action: Action) -> Option<Action> {
        let bit = 1 << action as u16;
        if self.find & bit != 0 {
            Some(Action::Find)
        } else if self.blocked & bit != 0 {
            None
        } else {
            Some(action)
        }
    }
}

impl Browser {
    pub(super) fn site(&self) -> Option<&str> {
        self.committed.as_ref()?.host_str()
    }

    pub(super) fn apply(&mut self, ctx: &Context, action: Action) {
        use Action::*;
        match action {
            Address | Find => {
                if let Some(view) = &self.page.view {
                    let _ = view.focus_parent();
                }
                if action == Address {
                    self.focus_address = true;
                } else {
                    self.focus_address = false;
                    self.find.open();
                }
            }
            CloseFind => self.find.close(&self.page),
            StopPicking => self.annotate.stop(),
            ZoomIn | ZoomOut | ZoomReset => self.zoom_site(ctx, action),
            Reload | HardReload
                if self.failure.is_some() || self.page.view.is_none() || self.page.empty =>
            {
                self.retry()
            }
            Back | Forward | Reload | HardReload | Stop => {
                self.page.dialogs.leave();
                if action == Stop {
                    // The page in view stays in use.
                    self.page.dialogs.stay();
                    self.loading = false;
                    self.page.wanted = None;
                }
                if let Some(view) = self.page.view.as_ref() {
                    native::navigate(view, action);
                }
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn browser_input(&self, id: egui::Id) -> bool {
        self.address_input.is_some_and(|address| {
            id == address || (self.find.open && id == address.with("page-find"))
        })
    }

    /// A request for a new window is never loaded into the originating
    /// browser. Only the owner of a still-visible web view can honor it.
    fn requested_window(&self, raw: &str) -> Option<Url> {
        if self.local_root.is_some() || self.saved_address().is_none() || self.failure.is_some() {
            return None;
        }
        address(raw).ok()
    }

    /// Whether the address field has the focus, and whether it still shows the page's address,
    /// all of it selected, as in a new tab at its home page. Then it may follow the page: nothing
    /// is typed in it, and no part of it is marked to be copied.
    pub(super) fn address_focus(&self, ctx: &Context) -> (bool, bool) {
        let field = self
            .address_input
            .filter(|id| ctx.memory(|m| m.has_focus(*id)));
        let follows = field.is_some_and(|id| {
            self.address() == Some(self.url.as_str())
                && !self.suggest.open()
                && suggest::all_selected(ctx, id, &self.url)
        });
        (field.is_some(), follows)
    }

    /// Also gives the address to open in a new tab, and whether that tab comes to the front.
    pub(super) fn receive(
        &mut self,
        ctx: &Context,
        owner: Option<&Path>,
    ) -> (bool, Option<(Url, bool)>) {
        let eligible =
            owner.is_some() && self.page.owner.as_deref() == owner && self.page.shown.is_some();
        let (focused, follows) = self.address_focus(ctx);
        let editing = focused && !follows;
        let before = follows.then(|| self.url.clone());
        let mut activate = false;
        let mut popup = None;
        while let Some(event) = self.page.told.as_ref().and_then(|rx| rx.try_recv().ok()) {
            let finished = matches!(&event, Told::Finished(_));
            match event {
                Told::Focused if eligible => {
                    activate = true;
                    ctx.memory_mut(|m| {
                        if let Some(id) = m.focused() {
                            m.surrender_focus(id);
                        }
                    });
                }
                Told::Shortcut(action) if eligible => {
                    activate = true;
                    self.apply(ctx, action);
                }
                Told::Window(url) if eligible && popup.is_none() => {
                    popup = self.requested_window(&url).map(|url| (url, true));
                }
                Told::Chosen(choice) if eligible => match choice {
                    Choice::Open { url, front } => {
                        popup = self.requested_window(&url).map(|url| (url, front));
                    }
                    Choice::External(url) => open_external(ctx, &url),
                    Choice::Copy(text, what) => crate::toast::copy(ctx, text, what),
                    Choice::Save(url) => {
                        if let (Some(view), Some(native)) = (&self.page.view, &self.page.native) {
                            native.save_image(view, &url);
                        }
                    }
                    Choice::Go(action) => self.apply(ctx, action),
                },
                Told::Pick(x, y, add) if eligible => self.annotate.pick(&self.page, (x, y), add),
                Told::Shortcut(_)
                | Told::Window(_)
                | Told::Chosen(_)
                | Told::Focused
                | Told::Pick(..) => (),
                Told::Picked(id, answer, picture) => {
                    self.annotate
                        .picked(ctx, &self.page, id, answer.as_deref(), picture);
                }
                Told::Captured(id, picture) => self.annotate.captured(ctx, id, picture),
                Told::Tracked(turn, answer) => {
                    self.annotate.moved(&self.page, turn, answer.as_deref());
                }
                Told::Provisional(url, form) => {
                    self.page.hover.clear();
                    self.loading = true;
                    self.failure = None;
                    self.find.changed_page();
                    self.annotate.stop();
                    self.pending = url
                        .and_then(|s| self.reported_url(&s))
                        .map(|url| slow::Pending::new(url, form));
                }
                Told::Redirected(url, form) => {
                    if let Some(url) = url.and_then(|s| self.reported_url(&s))
                        && let Some(pending) = &mut self.pending
                    {
                        pending.redirected(url, form);
                    }
                }
                Told::Started(url) | Told::Finished(url) => {
                    self.page.hover.clear();
                    self.loading = !finished;
                    self.page.fit.loaded();
                    self.page.empty = false;
                    self.pending = None;
                    self.failure = None;
                    if let Some(accepted) = self.reported_url(&url) {
                        if !finished {
                            suggest::remember(ctx, &accepted, None);
                        }
                        self.committed = Some(accepted);
                        if !editing {
                            self.url = url;
                        }
                    }
                    if finished {
                        self.find.loaded();
                        // A local page has its files from the workspace, and none for its tab.
                        if self.local_root.is_none()
                            && let (Some(view), Some(native)) = (&self.page.view, &self.page.native)
                        {
                            native.icon(view, self.icon.ask(self.committed.as_ref()));
                        }
                    } else {
                        self.icon.ask(None);
                        self.page.dialogs = Default::default();
                        self.page.uploads.left_page();
                        self.title = None;
                        self.idle.committed();
                        self.find.changed_page();
                        self.annotate.left_page();
                    }
                }
                Told::Title(value) => {
                    self.title = clean_title(&value);
                    self.name_visit(ctx);
                }
                Told::Icon(turn, icon) => self.icon.answered(ctx, turn, icon),
                Told::Dialog(asked) => self.page.dialogs.ask(asked),
                Told::Found(id, matched) => self.find.found(id, matched),
                Told::Moved(url) => {
                    let page =
                        |b: &Self| Some(b.committed.as_ref()?[..Position::AfterQuery].to_owned());
                    let before = page(self);
                    self.moved(&url, editing);
                    // Scrolling through a page's headings is no visit.
                    if page(self) != before
                        && let Some(url) = &self.committed
                    {
                        suggest::remember(ctx, url, None);
                        self.name_visit(ctx);
                    }
                }
                Told::Failed {
                    url,
                    domain,
                    code,
                    shown,
                } => self.failed(url, &domain, code, shown.as_deref(), editing),
                Told::Crashed => {
                    self.crashed();
                    self.annotate.left_page();
                    popup = None;
                    break;
                }
            }
        }
        if let (Some(before), Some(field)) = (before, self.address_input)
            && before != self.url
        {
            suggest::select(ctx, field, 0, &self.url);
        }
        self.icon.poll(ctx);
        self.page.uploads.poll(ctx);
        (activate, popup)
    }

    /// Keeps the title with the address of the page in view, not with one that is on its way.
    fn name_visit(&self, ctx: &Context) {
        if self.page.wanted.is_none()
            && self.pending.is_none()
            && self.failure.is_none()
            && let (Some(url), Some(title)) = (&self.committed, &self.title)
        {
            suggest::remember(ctx, url, Some(title));
        }
    }
}

pub(super) fn clean_title(raw: &str) -> Option<String> {
    let value: String = raw
        .chars()
        .take(384)
        .filter(|c| !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\0'))
        .collect();
    let text = value.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}

impl Desktop {
    fn active_browser(&mut self) -> Option<&mut Browser> {
        if self.page != crate::Page::Workbench {
            return None;
        }
        let tabs = self.benches.get_mut(self.workspace.as_ref()?)?;
        match tabs.list.get(tabs.front)? {
            Tab::Browser => Some(&mut self.browser),
            Tab::BrowserPage(id) => {
                let page = tabs.browser_pages.open(*id);
                page.artifact.is_none().then_some(page)
            }
            _ => None,
        }
    }

    /// Whether the keys can undo, and redo, a mark of the drawing over the page in front.
    pub(crate) fn drawing_steps(&self, ctx: &Context) -> (bool, bool) {
        let front = self
            .workspace
            .as_ref()
            .filter(|_| self.page == crate::Page::Workbench)
            .and_then(|w| self.benches.get(w))
            .and_then(|tabs| match tabs.front()? {
                Tab::Browser => Some(&self.browser),
                Tab::BrowserPage(id) => tabs.browser_pages.get(*id),
                _ => None,
            });
        front
            .filter(|_| ctx.memory(|m| m.focused().is_none()) && !egui::Popup::is_any_open(ctx))
            .map_or((false, false), |browser| browser.annotate.steps())
    }

    pub(crate) fn find_in_browser(&mut self, ctx: &Context) -> bool {
        if self.tab_ime_owner.is_some()
            || ctx.input(|i| i.events.iter().any(|e| matches!(e, Event::Ime(_))))
            || egui::Popup::is_any_open(ctx)
            || ctx.memory(|m| m.top_modal_layer().is_some())
        {
            return false;
        }
        let Some(page) = self.active_browser() else {
            return false;
        };
        if !page.owns_keyboard(ctx) {
            return false;
        }
        page.apply(ctx, Action::Find);
        true
    }

    pub(crate) fn browser_shortcuts(&mut self, ctx: &Context) -> bool {
        if self.page != crate::Page::Workbench
            || !matches!(self.front_tab(), Some(Tab::Browser | Tab::BrowserPage(_)))
            || egui::Popup::is_any_open(ctx)
            || self.list_cursor.is_some()
            || self.tab_ime_owner.is_some()
            || self.search.owns_focus(ctx)
        {
            return false;
        }
        let Some(browser) = self.active_browser() else {
            return false;
        };
        if !browser.owns_keyboard(ctx) {
            return false;
        }
        let chords = &self.settings.shortcuts;
        let key = ctx.input(|input| {
            if !input.focused || input.events.iter().any(|e| matches!(e, Event::Ime(_))) {
                return None;
            }
            input.events.iter().enumerate().find_map(|(index, event)| {
                let Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    repeat,
                    ..
                } = event
                else {
                    return None;
                };
                if !(modifiers.command || modifiers.mac_cmd) || modifiers.ctrl || modifiers.alt {
                    return None;
                }
                let action = Action::key(*key, modifiers.shift)?;
                // The shared Find command respects custom/remapped keys.
                // An explicit user binding wins over our scoped defaults.
                if action == Action::Find || explicit_binding(chords, *modifiers, *key) {
                    return None;
                }
                Some((index, action, *repeat))
            })
        });
        let Some((index, action, repeat)) = key else {
            return false;
        };
        ctx.input_mut(|input| {
            input.events.remove(index);
        });
        if (!repeat || action.repeats())
            && let Some(page) = self.active_browser()
        {
            page.apply(ctx, action);
        }
        true
    }

    /// Drain native input before allocating either split. Inserting a tab
    /// during layout would invalidate indices that the other split still uses.
    pub(crate) fn receive_browser_events(&mut self, ctx: &Context) {
        if self.page != crate::Page::Workbench {
            return;
        }
        let Some(workspace) = &self.workspace else {
            return;
        };
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        let blocked = self.form.is_some()
            || self.onboarding.is_some()
            || self.prompt.is_some()
            || self.palette.is_some()
            || self.quick_open.is_some()
            || self.closing.is_some()
            || self.plus_target.is_some()
            || self.markdown_dialog.is_some()
            || self.next.is_some()
            || self.rebinding.is_some()
            || ctx.memory(|m| m.top_modal_layer().is_some())
            || egui::Popup::is_any_open(ctx);
        let owner = (!blocked).then_some(workspace.as_path());
        let fronts = tabs
            .group_fronts()
            .map_or([Some(tabs.front), tabs.beside()], |(a, b)| {
                [Some(a), Some(b)]
            });
        for index in fronts.into_iter().flatten() {
            let browser = match tabs.list.get(index) {
                Some(Tab::Browser) => &mut self.browser,
                Some(Tab::BrowserPage(id)) => tabs.browser_pages.open(*id),
                _ => continue,
            };
            if let Some(native) = &browser.page.native {
                native.preferences(
                    Overrides::read(&self.settings.shortcuts),
                    &self.settings.search_engine,
                );
            }
            let (activate, popup) = browser.receive(ctx, owner);
            if activate && tabs.group.is_some() && tabs.front != index {
                tabs.focus(index);
            }
            if let Some((url, front)) = popup {
                let shown = tabs.front().map(Tab::key);
                let id = tabs
                    .browser_pages
                    .restore(super::Uuid::new_v4(), Some(url.as_str()));
                tabs.insert_in_group(Tab::BrowserPage(id), tabs.in_group(index), Some(index));
                if !front {
                    // The page stays in view: in front of its group, or beside the front tab.
                    if tabs.group.is_some() {
                        tabs.focus(index);
                    }
                    if let Some(at) = shown.and_then(|key| tabs.index_of(&key)) {
                        tabs.focus(at);
                    }
                }
                ctx.request_repaint();
                break;
            }
        }
    }
}

impl Browser {
    fn owns_keyboard(&self, ctx: &Context) -> bool {
        ctx.memory(|m| m.focused())
            .is_none_or(|id| self.browser_input(id))
    }
}

fn explicit_binding(chords: &shortcuts::Chords, actual: Modifiers, key: Key) -> bool {
    chords
        .values()
        .flat_map(|bound| bound.chords())
        .filter_map(shortcuts::Chord::keys)
        .any(|(m, k)| k == Some(key) && m.command && !m.ctrl && !m.alt && m.shift == actual.shift)
}

#[test]
fn webkit_command_equivalents_apply_the_same_override_as_the_address_field() {
    use shortcuts::{Bound, Chord, Command};
    let mut chords = shortcuts::Chords::default();
    let find = shortcuts::name(Command::Find);
    let key = Chord::of(Command::Find, Modifiers::COMMAND, Key::L).unwrap();
    chords.insert(find.clone(), key.into());
    let overrides = Overrides::read(&chords);
    assert_eq!(overrides.resolve(Action::Address), Some(Action::Find));
    assert_eq!(overrides.resolve(Action::Find), None);
    assert_eq!(
        overrides.resolve(Action::HardReload),
        Some(Action::HardReload)
    );
    chords.insert(find, Bound::Many(Vec::new()));
    let key = Chord::of(Command::ToggleSidebar, Modifiers::COMMAND, Key::R).unwrap();
    chords.insert(shortcuts::name(Command::ToggleSidebar), key.into());
    let overrides = Overrides::read(&chords);
    assert_eq!(overrides.resolve(Action::Find), None);
    assert_eq!(overrides.resolve(Action::Reload), None);
    assert_eq!(Action::native("ㄹ", 3, false), Some(Action::Find));
    assert_eq!(Action::native("r", 15, true), Some(Action::HardReload));
    assert_eq!(Action::native("]", 30, true), None);
}
