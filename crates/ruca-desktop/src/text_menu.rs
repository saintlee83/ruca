//! Cut, Copy, Paste and Select All on a right click in every text field.
//!
//! egui keeps a `TextEdit`'s caret by the field's id, so two pass hooks serve every field
//! without a change where it is drawn. The menu is drawn before the rest of the pass and keeps
//! its clicks and keys to itself: the field never loses focus, an inline rename is not
//! committed, and neither a dialog nor a popover behind the menu closes with it.
use crate::terminal::image_paste;
use eframe::egui::{
    self, Context, Event, Id, Key, LayerId, Modifiers, PointerButton, Popup, PopupKind, Pos2,
    Response, TextEdit, Ui,
    text::{CCursor, CCursorRange},
};
use egui_winit::clipboard::TextFingerprint;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq)]
enum Action {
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
}

#[derive(Clone)]
struct Menu {
    field: Field,
    layer: LayerId,
    at: Pos2,
    /// The entry the arrow keys are on.
    row: Option<Action>,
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
    pending: Option<(Id, Action)>,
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

/// The same entries at the top of an editable field's own context menu.
pub(crate) fn entries(ui: &mut Ui, field: &Response) {
    let field = Field {
        id: field.id,
        editable: true,
        secret: false,
        images: false,
    };
    let mut state = State::load(ui.ctx());
    if let Some(action) = field.rows(ui, state.text.as_deref(), None) {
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

fn selection(ctx: &Context, id: Id) -> Option<CCursorRange> {
    TextEdit::load_state(ctx, id)?.cursor.char_range()
}

impl Field {
    fn actions(
        self,
        ctx: &Context,
        text: Option<&TextFingerprint>,
    ) -> impl Iterator<Item = (Action, bool)> + use<> {
        let selected = selection(ctx, self.id).is_some_and(|range| !range.is_empty());
        let paste = self.images || !no_text(text);
        [
            (Action::Cut, self.editable && !self.secret, selected),
            (Action::Copy, !self.secret, selected),
            (Action::Paste, self.editable, paste),
            (Action::SelectAll, true, true),
        ]
        .into_iter()
        .filter_map(|(action, offered, enabled)| offered.then_some((action, enabled)))
    }

    fn rows(
        self,
        ui: &mut Ui,
        text: Option<&TextFingerprint>,
        at: Option<Action>,
    ) -> Option<Action> {
        let mut chosen = None;
        for (action, enabled) in self.actions(ui.ctx(), text) {
            let (label, key) = match action {
                Action::Cut => ("Cut", Key::X),
                Action::Copy => ("Copy", Key::C),
                Action::Paste => ("Paste", Key::V),
                Action::SelectAll => ("Select All", Key::A),
            };
            let chord = egui::KeyboardShortcut::new(Modifiers::COMMAND, key);
            let row = egui::Button::new(label)
                .shortcut_text(ui.ctx().format_shortcut(&chord))
                .selected(at == Some(action));
            if ui.add_enabled(enabled, row).clicked() {
                chosen = Some(action);
            }
        }
        chosen
    }
}

/// Known to hold no text. Until the clipboard is read, Paste stays available.
fn no_text(text: Option<&TextFingerprint>) -> bool {
    text.is_some_and(|text| text.matches(""))
}

/// Hands the field the events its own keys would.
fn run(ctx: &Context, id: Id, action: Action, text: Option<&TextFingerprint>) {
    if ctx.read_response(id).is_none() {
        return;
    }
    ctx.memory_mut(|m| m.request_focus(id));
    match action {
        Action::Cut => ctx.input_mut(|i| i.events.push(Event::Cut)),
        Action::Copy => ctx.input_mut(|i| i.events.push(Event::Copy)),
        // As with the keys, text goes before an image.
        Action::Paste if no_text(text) && image_paste::menu_image(ctx) => {}
        Action::Paste => ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste),
        Action::SelectAll => select_all(ctx, id),
    }
}

fn begin(ctx: &Context) {
    let mut state = State::load(ctx);
    state.popup = Popup::is_any_open(ctx);
    if let Some((id, action)) = state.pending.take() {
        run(ctx, id, action, state.text.as_deref());
    }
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
        .actions(ctx, state.text.as_deref())
        .filter_map(|(action, enabled)| enabled.then_some(action))
        .collect();
    let (mut close, mut chosen) = (false, None);
    ctx.input_mut(|i| {
        i.events.retain(|event| match event {
            Event::Key {
                key, pressed: true, ..
            } => {
                let at = enabled.iter().position(|a| Some(*a) == menu.row);
                let last = enabled.len() - 1;
                match key {
                    Key::Escape => close = true,
                    Key::Enter | Key::Space => chosen = menu.row,
                    Key::ArrowDown => {
                        menu.row = Some(enabled[at.map_or(0, |at| (at + 1) % enabled.len())]);
                    }
                    Key::ArrowUp => {
                        menu.row =
                            Some(enabled[at.map_or(last, |at| at.checked_sub(1).unwrap_or(last))]);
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
    let shown = Popup::new(popup, ctx.clone(), menu.at, menu.layer)
        .kind(PopupKind::Menu)
        .layout(egui::Layout::top_down_justified(egui::Align::Min))
        .style(egui::containers::menu::menu_style)
        .show(|ui| field.rows(ui, state.text.as_deref(), menu.row));
    let mut pass = false;
    if let Some(shown) = shown {
        chosen = chosen.or(shown.inner);
        let (outside, secondary) = ctx.input(|i| {
            let at = i.pointer.interact_pos();
            (
                i.pointer.any_pressed() && at.is_none_or(|at| !shown.response.rect.contains(at)),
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

fn end(ctx: &Context) {
    let mut state = State::load(ctx);
    let hidden = state.pointer.take();
    let covered = hidden.is_some();
    if let Some(pointer) = hidden {
        ctx.input_mut(|i| i.pointer = pointer);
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
        secret: secret(&response),
        images: image_paste::takes_images(ctx, response.id),
    };
    let row = keyboard
        .then(|| field.actions(ctx, None).find(|(_, enabled)| *enabled))
        .flatten()
        .map(|(action, _)| action);
    state.menu = Some(Menu {
        field,
        layer: response.layer_id,
        at,
        row,
    });
    ctx.request_repaint();
}

/// egui does not say which fields are passwords, but it paints them as dots only.
fn secret(field: &Response) -> bool {
    let bounds = field.rect.expand(1.0);
    field.ctx.graphics(|layers| {
        layers.get(field.layer_id).is_some_and(|list| {
            list.all_entries().any(|entry| {
                bounds.contains_rect(entry.clip_rect)
                    && matches!(&entry.shape, egui::Shape::Text(text)
                    if !text.galley.text().is_empty()
                        && text.galley.text().chars().all(|c| {
                            c == egui::epaint::text::PASSWORD_REPLACEMENT_CHAR
                        }))
            })
        })
    })
}

#[cfg(test)]
pub(crate) mod tests;
