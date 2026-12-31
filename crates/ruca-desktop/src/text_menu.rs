//! Cut, Copy, Paste and Select All on a right click in every text field, with the spelling of
//! the word there and, in Markdown, the formatting of the selection.
//!
//! egui keeps a `TextEdit`'s caret by the field's id, so two pass hooks serve every field
//! without a change where it is drawn. The menu is drawn before the rest of the pass and keeps
//! its clicks and keys to itself: the field never loses focus, an inline rename is not
//! committed, and neither a dialog nor a popover behind the menu closes with it.
mod markdown;
pub(crate) mod spelling;
pub(crate) use markdown::longest;

use crate::{
    search::symbols,
    shortcuts::{self, Command},
    terminal::image_paste,
};
use eframe::egui::{
    self, Color32, Context, Event, Galley, Id, Key, LayerId, Modifiers, PointerButton, Popup,
    PopupKind, Pos2, Rect, RectAlign, Response, TextEdit, Ui,
    text::{CCursor, CCursorRange},
    text_edit::TextEditOutput,
};
use egui_winit::clipboard::TextFingerprint;
use markdown::{Group, Mark};
use spelling::Word;
use std::{ops::Range, sync::Arc};

#[derive(Clone, Copy, PartialEq)]
enum Action {
    /// One of the guesses for the misspelled word.
    Suggest(usize),
    Learn,
    Definition(symbols::Click),
    Open(Group),
    Mark(Mark),
    Cut,
    Copy,
    Paste,
    SelectAll,
}

/// What the field under the menu allows.
#[derive(Clone, Copy)]
struct Field {
    id: Id,
    editable: bool,
    secret: bool,
    images: bool,
    markdown: bool,
    lines: bool,
    definition: Option<symbols::Click>,
}

/// The text of a field as this pass drew it.
#[derive(Clone)]
struct Drawn {
    id: Id,
    galley: Arc<Galley>,
    at: Pos2,
    source: Option<u64>,
    markdown: bool,
    /// Copy and Cut take the whole line when nothing is selected, as their keys do there.
    lines: bool,
}

/// A replacement in a field's text, in characters, and the selection it leaves.
#[derive(Clone)]
struct Change {
    before: String,
    range: Range<usize>,
    with: String,
    select: Range<usize>,
}

#[derive(Clone)]
struct Menu {
    field: Field,
    layer: LayerId,
    at: Pos2,
    /// The entry the arrow keys are on.
    row: Option<Action>,
    /// The submenu shown beside the menu.
    open: Option<Group>,
}

/// A right press in a field, whose selection egui drops and then drags along.
#[derive(Clone)]
struct Press {
    id: Id,
    before: Option<CCursorRange>,
    keep: Option<CCursorRange>,
}

#[derive(Clone, Default)]
struct State {
    press: Option<Press>,
    menu: Option<Menu>,
    /// The clipboard's text as the menu opened, read once at the end of that frame.
    text: Option<Arc<TextFingerprint>>,
    /// The misspelled word the menu opened on, and its field.
    word: Option<(Id, Word)>,
    pending: Option<(Id, Action)>,
    /// What the pending entry changes in the text.
    change: Option<Change>,
    /// The selection to set once the field took a change in.
    select: Option<(Id, CCursorRange)>,
    /// The real pointer, while the rest of the pass sees none.
    pointer: Option<egui::PointerState>,
    /// A press the menu took is still down.
    held: bool,
    /// Another popup was open before this pass.
    popup: bool,
}

impl State {
    fn key(ctx: &Context) -> Id {
        ctx.viewport_id().0.with("text-field-menu")
    }

    fn load(ctx: &Context) -> Self {
        let key = Self::key(ctx);
        ctx.data(|d| d.get_temp(key)).unwrap_or_default()
    }

    fn store(self, ctx: &Context) {
        let key = Self::key(ctx);
        ctx.data_mut(|d| d.insert_temp(key, self));
    }
}

pub(crate) fn install(ctx: &Context) {
    let installed = ctx.data_mut(|d| {
        std::mem::replace(
            d.get_temp_mut_or_default::<bool>(Id::new("text-field-menu-hooks")),
            true,
        )
    });
    if !installed {
        ctx.on_begin_pass("text-field-menu", Arc::new(begin));
        ctx.on_end_pass("text-field-menu", Arc::new(end));
    }
}

/// The same entries at the top of an editable field's own context menu, which it has for what is
/// selected.
pub(crate) fn entries(ui: &mut Ui, field: &Response) {
    let field = Field {
        id: field.id,
        editable: true,
        secret: false,
        images: false,
        markdown: is_markdown(ui.ctx(), field.id),
        definition: Popup::position_of_id(ui.ctx(), Popup::default_response_id(field))
            .and_then(|at| definition(ui.ctx(), field.id, Some(at))),
        lines: false,
    };
    let mut state = State::load(ui.ctx());
    if let Some(action) = field.rows(ui, &state, None, None) {
        state.pending = Some((field.id, action));
        state.store(ui.ctx());
        ui.ctx().request_repaint();
        ui.close();
    }
}

/// `TextEdit` clamps the endpoints to its current galley. A synthesized key here could trigger
/// a remapped app shortcut.
pub(crate) fn select_all(ctx: &Context, id: Id) {
    if let Some(mut edit) = TextEdit::load_state(ctx, id) {
        edit.cursor.set_char_range(Some(CCursorRange::two(
            CCursor::new(0),
            CCursor::new(usize::MAX),
        )));
        edit.store(ctx, id);
    }
}

fn drawn_key() -> Id {
    Id::new("text-field-menu-drawn")
}

/// Tells the menu the text of a field that draws more than its text, whether the field takes
/// Markdown, and whether its keys copy whole lines.
pub(crate) fn drawn(output: &TextEditOutput, markdown: bool, lines: bool) {
    record(output, markdown, lines, None);
}

pub(crate) fn drawn_source(output: &TextEditOutput, stamp: u64) {
    record(output, false, true, Some(stamp));
}

fn record(output: &TextEditOutput, markdown: bool, lines: bool, source: Option<u64>) {
    let field = Drawn {
        id: output.response.id,
        galley: output.galley.clone(),
        at: output.galley_pos,
        source,
        markdown,
        lines,
    };
    output.response.ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Vec<Drawn>>(drawn_key())
            .push(field)
    });
}

fn told(ctx: &Context, id: Id) -> Option<Drawn> {
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Vec<Drawn>>(drawn_key())
            .iter()
            .find(|field| field.id == id)
            .cloned()
    })
}

/// A selection opens the editor's own context menu. Both menus follow the
/// name under the original pointer, even when more text is selected.
fn definition(ctx: &Context, field: Id, at: Option<Pos2>) -> Option<symbols::Click> {
    let shown = told(ctx, field)?;
    let stamp = shown.source?;
    let character = match at {
        Some(pos) => symbols::character(&shown.galley, pos - shown.at)?,
        None => selection(ctx, field)?.sorted_cursors()[0].index,
    };
    Some(symbols::Click {
        field,
        stamp,
        character,
        caret: at.is_none(),
    })
}

fn is_markdown(ctx: &Context, id: Id) -> bool {
    told(ctx, id).is_some_and(|field| field.markdown)
}

/// The text a field shows, which egui keeps nowhere but in what it paints.
fn text(field: &Response) -> Option<Drawn> {
    told(&field.ctx, field.id).or_else(|| {
        painted(field, |text| {
            // A hint, painted while the field is empty, leaves its color to the painter.
            let hint = |s: &egui::text::LayoutSection| s.format.color == Color32::PLACEHOLDER;
            (!text.galley.job.sections.iter().any(hint)).then(|| Drawn {
                id: field.id,
                galley: text.galley.clone(),
                at: text.pos,
                source: None,
                markdown: false,
                lines: false,
            })
        })
    })
}

/// The byte at which the `at`th character of `text` starts.
fn byte(text: &str, at: usize) -> usize {
    text.char_indices()
        .nth(at)
        .map_or(text.len(), |(byte, _)| byte)
}

fn between(range: &Range<usize>) -> CCursorRange {
    CCursorRange::two(CCursor::new(range.start), CCursor::new(range.end))
}

/// Whether the field takes in a change of the menu's in this pass, which nobody typed.
pub(crate) fn changes(ctx: &Context, id: Id) -> bool {
    State::load(ctx)
        .select
        .is_some_and(|(field, _)| field == id)
}

fn selection(ctx: &Context, id: Id) -> Option<CCursorRange> {
    TextEdit::load_state(ctx, id)?.cursor.char_range()
}

impl Field {
    fn actions(self, ctx: &Context, state: &State) -> impl Iterator<Item = (Action, bool)> + use<> {
        let selected = selection(ctx, self.id).is_some_and(|range| !range.is_empty());
        let paste = self.images || !no_text(state.text.as_deref());
        let word = self.word(state);
        let marks = self.editable && self.markdown;
        let guesses = word.map_or(0, |word| word.guesses.len());
        let first = (0..guesses).map(|at| (Action::Suggest(at), true, true));
        let rest = [
            (Action::Learn, word.is_some(), true),
            (Action::Open(Group::Format), marks, true),
            (Action::Open(Group::Insert), marks, true),
            (
                Action::Cut,
                self.editable && !self.secret,
                selected || self.lines,
            ),
            (Action::Copy, !self.secret, selected || self.lines),
            (Action::Paste, self.editable, paste),
            (Action::SelectAll, true, true),
        ];
        first
            .chain(
                self.definition
                    .map(|click| (Action::Definition(click), true, true)),
            )
            .chain(rest)
            .filter_map(|(action, offered, enabled)| offered.then_some((action, enabled)))
    }

    /// The misspelled word the menu is on, if it is this field's to change.
    fn word(self, state: &State) -> Option<&Word> {
        let (id, word) = state.word.as_ref()?;
        (*id == self.id && self.editable && !self.secret).then_some(word)
    }

    /// The entries. A menu of this module draws its submenu itself, beside the row that
    /// `beside` reports; any other menu gets egui's.
    fn rows(
        self,
        ui: &mut Ui,
        state: &State,
        at: Option<Action>,
        mut beside: Option<&mut Option<(Group, Rect)>>,
    ) -> Option<Action> {
        let mut chosen = None;
        let mut section = None;
        let moving = ui.input(|i| i.pointer.is_moving());
        for (action, enabled) in self.actions(ui.ctx(), state) {
            let part = match action {
                Action::Suggest(_) => 0,
                Action::Learn | Action::Definition(_) => 1,
                Action::Open(_) | Action::Mark(_) => 2,
                _ => 3,
            };
            if section.replace(part).is_some_and(|last| last != part) {
                ui.separator();
            }
            let (label, key) = match action {
                Action::Suggest(at) => {
                    let guess = self.word(state).and_then(|word| word.guesses.get(at));
                    (guess.map_or("", String::as_str), None)
                }
                Action::Learn => ("Add to Dictionary", None),
                Action::Definition(_) => (Command::GoToDefinition.title(), None),
                Action::Open(group) => (group.label(), None),
                Action::Mark(_) => continue,
                Action::Cut => ("Cut", Some(Key::X)),
                Action::Copy => ("Copy", Some(Key::C)),
                Action::Paste => ("Paste", Some(Key::V)),
                Action::SelectAll => ("Select All", Some(Key::A)),
            };
            if let (Action::Open(group), None) = (action, &beside) {
                ui.menu_button(label, |ui| {
                    if let Some(mark) = marks(ui, group, None) {
                        chosen = Some(mark);
                        ui.close();
                    }
                });
                continue;
            }
            let mut row = egui::Button::new(label);
            if let Action::Definition(_) = action {
                row = row.shortcut_text(shortcuts::shared_keys(ui.ctx(), Command::GoToDefinition));
            }
            if let Some(key) = key {
                let chord = egui::KeyboardShortcut::new(Modifiers::COMMAND, key);
                row = row.shortcut_text(ui.ctx().format_shortcut(&chord));
            }
            let open = matches!((action, &beside), (Action::Open(group), Some(Some((shown, _)))) if group == *shown);
            if matches!(action, Action::Open(_)) {
                row = row.right_text("⏵");
            }
            let row = ui.add_enabled(enabled, row.selected(open || at == Some(action)));
            if let Some(beside) = &mut beside {
                match action {
                    Action::Open(group) if open || row.clicked() || (moving && row.hovered()) => {
                        **beside = Some((group, row.rect));
                    }
                    _ if moving && row.hovered() => **beside = None,
                    _ => {}
                }
            }
            if row.clicked() && !matches!(action, Action::Open(_)) {
                chosen = Some(action);
            }
        }
        chosen
    }
}

/// The entries of a submenu.
fn marks(ui: &mut Ui, group: Group, at: Option<Action>) -> Option<Action> {
    let mut chosen = None;
    for (mark, label) in group.marks() {
        let action = Action::Mark(*mark);
        let row = egui::Button::new(*label).selected(at == Some(action));
        if ui.add(row).clicked() {
            chosen = Some(action);
        }
    }
    chosen
}

/// What an entry changes in the text the field shows now.
fn change(field: &Response, action: Action, word: Option<&(Id, Word)>) -> Option<Change> {
    let shown = text(field)?;
    let before = shown.galley.text();
    match action {
        Action::Suggest(at) => {
            let (_, word) = word.filter(|(id, _)| *id == field.id)?;
            let bytes = byte(before, word.range.start)..byte(before, word.range.end);
            // The text may have changed since the menu opened.
            if before[bytes] != word.text {
                return None;
            }
            let with = word.guesses.get(at)?.clone();
            let end = word.range.start + with.chars().count();
            Some(Change {
                before: before.to_owned(),
                range: word.range.clone(),
                with,
                select: end..end,
            })
        }
        Action::Mark(mark) => {
            let chosen = selection(&field.ctx, field.id)?.as_sorted_char_range();
            let chosen = byte(before, chosen.start)..byte(before, chosen.end);
            let edit = markdown::edit(before, chosen, mark)?;
            let mut after = before.to_owned();
            after.replace_range(edit.range.clone(), &edit.with);
            let count = |text: &str, bytes: Range<usize>| {
                let start = text[..bytes.start].chars().count();
                start..start + text[bytes].chars().count()
            };
            Some(Change {
                before: before.to_owned(),
                range: count(before, edit.range),
                with: edit.with,
                select: count(&after, edit.select),
            })
        }
        _ => None,
    }
}

/// Types a change into the field over the text it replaces, as one step to undo.
fn apply(ctx: &Context, state: &mut State, id: Id, change: Change) {
    let Some(mut edit) = TextEdit::load_state(ctx, id) else {
        return;
    };
    let old = edit.cursor.char_range().unwrap_or_default();
    let mut undo = edit.undoer();
    undo.add_undo(&(old, change.before));
    edit.set_undoer(undo);
    edit.cursor.set_char_range(Some(between(&change.range)));
    edit.store(ctx, id);
    // Before anything typed since, which belongs after the change.
    let typed = if change.with.is_empty() {
        Event::Key {
            key: Key::Backspace,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    } else {
        Event::Text(change.with)
    };
    ctx.input_mut(|i| i.events.insert(0, typed));
    let mut select = between(&change.select);
    if old.primary.index < old.secondary.index {
        std::mem::swap(&mut select.primary, &mut select.secondary);
    }
    state.select = Some((id, select));
}

/// Known to hold no text. Until the clipboard is read, Paste stays available.
fn no_text(text: Option<&TextFingerprint>) -> bool {
    text.is_some_and(|text| text.matches(""))
}

/// Hands the field the events its own keys would.
fn run(ctx: &Context, state: &mut State, id: Id, action: Action) {
    let change = state.change.take();
    if ctx.read_response(id).is_none() {
        return;
    }
    ctx.memory_mut(|m| m.request_focus(id));
    let text = state.text.as_deref();
    match action {
        Action::Suggest(_) | Action::Mark(_) => {
            if let Some(change) = change {
                apply(ctx, state, id, change);
            }
        }
        Action::Learn => {
            if let Some((_, word)) = state.word.as_ref().filter(|(field, _)| *field == id) {
                spelling::learn(&word.text);
            }
        }
        Action::Open(_) => {}
        Action::Definition(click) => symbols::request(ctx, click),
        Action::Cut => ctx.input_mut(|i| i.events.push(Event::Cut)),
        Action::Copy => ctx.input_mut(|i| i.events.push(Event::Copy)),
        // As with the keys, text goes before an image.
        Action::Paste if no_text(text) && image_paste::menu_image(ctx) => {}
        Action::Paste => image_paste::menu_text(ctx),
        Action::SelectAll => select_all(ctx, id),
    }
}

fn begin(ctx: &Context) {
    let mut state = State::load(ctx);
    state.popup = Popup::is_any_open(ctx);
    if let Some((id, action)) = state.pending.take() {
        run(ctx, &mut state, id, action);
    }
    ctx.data_mut(|d| d.remove_temp::<Vec<Drawn>>(drawn_key()));
    let mut hide = state.held;
    if let Some(menu) = state.menu.take() {
        hide |= show(ctx, &mut state, menu);
    }
    if hide {
        let pointer = ctx.input_mut(|i| {
            i.events
                .retain(|e| !matches!(e, Event::PointerButton { .. }));
            std::mem::take(&mut i.pointer)
        });
        state.held = pointer.any_down();
        state.pointer = Some(pointer);
    } else if ctx.input(|i| i.pointer.button_pressed(PointerButton::Secondary)) {
        state.word = None;
        let hovered: Vec<Id> = ctx.interaction_snapshot(|i| i.hovered.iter().copied().collect());
        state.press = hovered
            .into_iter()
            .find(|id| TextEdit::load_state(ctx, *id).is_some())
            .map(|id| Press {
                id,
                // An unfocused field paints no selection, so there is none to keep.
                before: selection(ctx, id).filter(|_| ctx.memory(|m| m.has_focus(id))),
                keep: None,
            });
    }
    state.store(ctx);
}

/// Draws the menu and takes its input. Returns whether the rest of the pass sees no pointer.
fn show(ctx: &Context, state: &mut State, mut menu: Menu) -> bool {
    let popup = Id::new("text-field-menu");
    let field = menu.field;
    let enabled: Vec<Action> = field
        .actions(ctx, state)
        .filter_map(|(action, enabled)| enabled.then_some(action))
        .collect();
    let (mut close, mut chosen) = (false, None);
    ctx.input_mut(|i| {
        i.events.retain(|event| match event {
            Event::Key {
                key, pressed: true, ..
            } => {
                let inside = menu
                    .open
                    .filter(|_| matches!(menu.row, Some(Action::Mark(_))));
                let list: Vec<Action> = match inside {
                    Some(group) => group
                        .marks()
                        .iter()
                        .map(|(m, _)| Action::Mark(*m))
                        .collect(),
                    None => enabled.clone(),
                };
                let at = list.iter().position(|a| Some(*a) == menu.row);
                let last = list.len() - 1;
                match (key, menu.row, inside) {
                    (Key::Escape | Key::ArrowLeft, _, Some(group)) => {
                        menu.open = None;
                        menu.row = Some(Action::Open(group));
                    }
                    (Key::Escape, ..) => close = true,
                    (Key::Enter | Key::Space | Key::ArrowRight, Some(Action::Open(group)), _) => {
                        menu.open = Some(group);
                        menu.row = Some(Action::Mark(group.marks()[0].0));
                    }
                    (Key::Enter | Key::Space, ..) => chosen = menu.row,
                    (Key::ArrowDown, ..) => {
                        menu.row = Some(list[at.map_or(0, |at| (at + 1) % list.len())]);
                    }
                    (Key::ArrowUp, ..) => {
                        menu.row =
                            Some(list[at.map_or(last, |at| at.checked_sub(1).unwrap_or(last))]);
                    }
                    _ => {}
                }
                false
            }
            Event::Text(_) => false,
            // Text being composed and clipboard keys still belong to the field.
            Event::Copy
            | Event::Cut
            | Event::Paste(_)
            | Event::Ime(egui::ImeEvent::Preedit(_) | egui::ImeEvent::Commit(_))
            | Event::WindowFocused(false) => {
                close = true;
                true
            }
            _ => true,
        });
    });
    // Browser pages and app shortcuts ask egui whether a popup is open. A popover that holds
    // the field already answers, and egui remembers only one.
    if !state.popup || Popup::is_id_open(ctx, popup) {
        Popup::open_id(ctx, popup);
    }
    let mut beside = menu.open.map(|group| (group, Rect::NOTHING));
    let shown = Popup::new(popup, ctx.clone(), menu.at, menu.layer)
        .kind(PopupKind::Menu)
        .layout(egui::Layout::top_down_justified(egui::Align::Min))
        .style(egui::containers::menu::menu_style)
        .show(|ui| field.rows(ui, state, menu.row, Some(&mut beside)));
    menu.open = beside.map(|(group, _)| group);
    if menu.open.is_none() && matches!(menu.row, Some(Action::Mark(_))) {
        menu.row = None;
    }
    let submenu = beside.and_then(|(group, row)| {
        Popup::new(popup.with("submenu"), ctx.clone(), row, menu.layer)
            .kind(PopupKind::Menu)
            .align(RectAlign::RIGHT_START)
            .layout(egui::Layout::top_down_justified(egui::Align::Min))
            .style(egui::containers::menu::menu_style)
            .show(|ui| marks(ui, group, menu.row))
    });
    let mut pass = false;
    if let Some(shown) = shown {
        let submenu = submenu.map(|submenu| {
            chosen = chosen.or(submenu.inner);
            submenu.response.rect
        });
        chosen = chosen.or(shown.inner);
        let (outside, secondary) = ctx.input(|i| {
            let at = i.pointer.interact_pos();
            (
                i.pointer.any_pressed()
                    && at.is_none_or(|at| {
                        !shown.response.rect.contains(at)
                            && !submenu.is_some_and(|rect| rect.contains(at))
                    }),
                i.pointer.button_pressed(PointerButton::Secondary),
            )
        });
        close |= outside;
        // A right click elsewhere opens the menu that belongs there.
        pass = outside && secondary;
    }
    if let Some(action) = chosen {
        state.pending = Some((field.id, action));
    }
    if close || chosen.is_some() {
        Popup::close_id(ctx, popup);
        ctx.request_repaint();
    } else {
        state.menu = Some(menu);
    }
    !pass
}

fn enter_key() -> Id {
    Id::new("text-field-enter")
}

/// Enter does more than write a line in the field that has the keyboard in this pass.
pub(crate) fn enter_acts(ctx: &Context) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(enter_key(), pass));
}

/// Tells the window's adapter whether Enter writes a line in the field an input method types in.
/// It keeps the Enter that ends a syllable from every other one.
fn lines(ctx: &Context) {
    if !ctx.input(|i| i.events.iter().any(|e| matches!(e, Event::Ime(_)))) {
        return;
    }
    let field = ctx.memory(|m| m.focused());
    if let Some(field) = field.and_then(|id| ctx.read_response(id))
        && text(&field).is_some_and(|drawn| drawn.galley.job.break_on_newline)
    {
        let acts = ctx.data(|d| d.get_temp(enter_key())) == Some(ctx.cumulative_pass_nr());
        egui_winit::keys::writes_lines(ctx, field.id, !acts);
    }
}

fn end(ctx: &Context) {
    lines(ctx);
    let mut state = State::load(ctx);
    let hidden = state.pointer.take();
    let covered = hidden.is_some();
    if let Some(pointer) = hidden {
        ctx.input_mut(|i| i.pointer = pointer);
    }
    if let Some((id, range)) = state.select.take()
        && let Some(mut edit) = TextEdit::load_state(ctx, id)
    {
        edit.cursor.set_char_range(Some(range));
        edit.store(ctx, id);
        ctx.request_repaint();
    }
    if let Some((id, action @ (Action::Suggest(_) | Action::Mark(_)))) = state.pending
        && let Some(field) = ctx.read_response(id)
    {
        state.change = change(&field, action, state.word.as_ref());
    }
    if let Some(menu) = &state.menu {
        let id = menu.field.id;
        if ctx.memory(|m| m.focused()) == Some(id) {
            // egui moves focus on these keys before the next pass reaches the menu.
            ctx.memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                );
            });
        } else {
            Popup::close_id(ctx, Id::new("text-field-menu"));
            state.menu = None;
            ctx.request_repaint();
        }
    } else if !covered {
        let pressed = state.press.as_ref().map(|press| press.id);
        if let Some(press) = &mut state.press {
            press.settle(ctx);
        }
        if !ctx.input(|i| i.pointer.button_down(PointerButton::Secondary)) {
            state.press = None;
        }
        open(ctx, &mut state, pressed);
    }
    state.store(ctx);
}

impl Press {
    /// egui has put the caret under the pointer. Inside the old selection, that one stays.
    fn settle(&mut self, ctx: &Context) {
        let Some(mut edit) = TextEdit::load_state(ctx, self.id) else {
            return;
        };
        let Some(now) = edit.cursor.char_range() else {
            return;
        };
        let keep = *self.keep.get_or_insert_with(|| {
            self.before
                .filter(|old| !old.is_empty() && old.contains(CCursorRange::one(now.primary)))
                .unwrap_or(now)
        });
        if keep != now {
            edit.cursor.set_char_range(Some(keep));
            edit.store(ctx, self.id);
            ctx.request_repaint();
        }
    }
}

fn open(ctx: &Context, state: &mut State, pressed: Option<Id>) {
    let touched = || ctx.interaction_snapshot(|i| i.long_touched);
    let clicked = pressed
        .or_else(touched)
        .filter(|id| TextEdit::load_state(ctx, *id).is_some())
        .and_then(|id| ctx.read_response(id))
        .filter(Response::secondary_clicked);
    let keyboard = clicked.is_none();
    let (response, at, editable) = if let Some(response) = clicked {
        let Some(at) = ctx.input(|i| i.pointer.interact_pos()) else {
            return;
        };
        let editable = ctx.output(|o| o.mutable_text_under_cursor);
        (response, at, editable)
    } else {
        let Some(id) = ctx
            .memory(|m| m.focused())
            .filter(|id| TextEdit::load_state(ctx, *id).is_some())
        else {
            return;
        };
        // Read the response only after the key: reading it takes the focus from a field that
        // got it in the same frame as a press elsewhere.
        if !ctx.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F10)) {
            return;
        }
        let Some(response) = ctx.read_response(id) else {
            return;
        };
        // Only an editable field reports where its caret is.
        let caret = ctx.output(|o| o.ime.map(|ime| ime.cursor_rect.left_bottom()));
        let at = caret.unwrap_or(response.rect.left_bottom());
        (response, at, caret.is_some())
    };
    state.text = Some(TextFingerprint::request(ctx));
    let secret = secret(&response);
    state.word = text(&response)
        .filter(|_| editable && !secret)
        .and_then(|shown| {
            let caret = if keyboard {
                selection(ctx, response.id)?.primary
            } else {
                shown.galley.cursor_from_pos(at - shown.at)
            };
            let word = spelling::word(shown.galley.text(), caret.index)?;
            Some((response.id, word))
        });
    // The field's own menu, or one around it, opened on this click.
    if Popup::is_id_open(ctx, Popup::default_response_id(&response))
        || (!state.popup && Popup::is_any_open(ctx))
    {
        return;
    }
    response.request_focus();
    let field = Field {
        id: response.id,
        editable,
        secret,
        images: image_paste::takes_images(ctx, response.id),
        markdown: is_markdown(ctx, response.id),
        lines: told(ctx, response.id).is_some_and(|field| field.lines),
        definition: definition(ctx, response.id, (!keyboard).then_some(at)),
    };
    let row = keyboard
        .then(|| field.actions(ctx, state).find(|(_, enabled)| *enabled))
        .flatten()
        .map(|(action, _)| action);
    state.menu = Some(Menu {
        field,
        layer: response.layer_id,
        at,
        row,
        open: None,
    });
    ctx.request_repaint();
}

/// egui does not say which fields are passwords, but it paints them as dots only.
fn secret(field: &Response) -> bool {
    painted(field, |text| {
        let mut shown = text.galley.text().chars().peekable();
        let dots = shown.peek().is_some()
            && shown.all(|c| c == egui::epaint::text::PASSWORD_REPLACEMENT_CHAR);
        dots.then_some(())
    })
    .is_some()
}

/// The first text painted inside a field that `find` takes.
fn painted<T>(field: &Response, find: impl Fn(&egui::epaint::TextShape) -> Option<T>) -> Option<T> {
    let bounds = field.rect.expand(1.0);
    field.ctx.graphics(|layers| {
        layers
            .get(field.layer_id)?
            .all_entries()
            .find_map(|entry| match &entry.shape {
                egui::Shape::Text(text) if bounds.contains_rect(entry.clip_rect) => find(text),
                _ => None,
            })
    })
}

#[cfg(test)]
pub(crate) mod tests;
