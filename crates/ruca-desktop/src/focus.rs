//! Keyboard focus for every dialog and menu at once. A dialog or menu opened with the keys takes
//! the keyboard, arrows move within a menu, and closing one gives the keyboard back. What has
//! the focus is ringed and scrolled into view, and Shift+F10 opens its context menu.
//!
//! All of it waits for the keys: with the pointer in use, as in a browser, nothing moves.

use crate::theme;
use eframe::egui::{
    self, Context, Id, Key, LayerId, Modifiers, Popup, Rect, Response, Sense, TextEdit, Ui,
    WidgetRect, accesskit,
    containers::menu::{MenuState, SubMenu},
};

/// Frames without a focus before one is given. Views and dialogs that place their own do so
/// within two, once egui has dropped the one behind them.
const PATIENCE: u8 = 3;

#[derive(Clone, Copy, PartialEq)]
struct Held {
    id: Id,
    layer: LayerId,
    rect: Rect,
    /// A text field or a terminal: it shows its focus with a cursor and owns its keys.
    typing: bool,
    /// Marked by [`no_field`].
    read: bool,
}

/// What had the focus in the window, or in one dialog or menu over it.
#[derive(Clone, Copy, Default)]
struct Level {
    layer: Option<LayerId>,
    held: Option<Held>,
    /// The one before: a dialog's field has the focus a frame before egui knows the dialog.
    before: Option<Held>,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Want {
    #[default]
    Nothing,
    /// The dialog or menu that opened.
    Enter,
    /// What had the focus when the level was left.
    Back,
    /// What took the place of the focused widget that went away.
    Heir(Held),
}

#[derive(Clone, Default)]
struct State {
    /// The window, then what is open over it, innermost last.
    levels: Vec<Level>,
    /// The layer that closed. Its widgets are still known for a frame.
    closed: Option<LayerId>,
    want: Want,
    waited: u8,
    last: Option<Held>,
    keys: bool,
    reveal: Option<Id>,
    /// Which way the focus was last sent, true for backwards, and the frames that is good for.
    step: Option<(bool, u8)>,
    /// The menu whose row Right was pressed on, until it is known to have a submenu or not.
    asked: Option<LayerId>,
    /// Something had the focus when the frame began.
    taken: bool,
    /// A menu was open when the frame began.
    menu: bool,
}

fn state_id() -> Id {
    Id::new("ruca-focus")
}

fn claim_id() -> Id {
    Id::new("ruca-keys-claimed")
}

/// Called in each frame in which a list has the keys without a focus of its own, as a clicked row
/// of the explorer does, before a conversation is drawn: what is typed is then not for its message
/// box, and none of its cards takes the keyboard.
pub fn claim(ctx: &Context) {
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| d.insert_temp(claim_id(), frame));
}

pub fn claimed(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp(claim_id())) == Some(ctx.cumulative_frame_nr())
}

/// Whether something had the focus when the frame began. What is typed in the frame was then for
/// that one, also if it has let go of the focus since, as a field does with Enter.
pub fn taken(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<State>(state_id()))
        .is_some_and(|state| state.taken)
}

/// Sees whether the keys are in use, before anything takes them, and scrolls to what took the
/// focus out of sight. Called before anything is drawn.
pub fn begin(ctx: &Context) {
    let taken = ctx.memory(|m| m.focused().is_some());
    let menu = Popup::is_any_open(ctx);
    let keys = ctx.input(|i| {
        i.events.iter().rev().find_map(|event| match event {
            egui::Event::Key { pressed: true, .. } | egui::Event::AccessKitActionRequest(_) => {
                Some(true)
            }
            egui::Event::PointerButton { pressed: true, .. }
            | egui::Event::MouseWheel { .. }
            | egui::Event::Touch { .. } => Some(false),
            _ => None,
        })
    });
    let reveal = ctx.data_mut(|d| {
        let state = d.get_temp_mut_or_default::<State>(state_id());
        state.keys = keys.unwrap_or(state.keys);
        state.taken = taken;
        state.menu = menu;
        state.reveal.take()
    });
    if let Some(id) = reveal {
        let request = accesskit::ActionRequest {
            action: accesskit::Action::ScrollIntoView,
            target: accesskit::NodeId(id.value()),
            data: None,
        };
        ctx.input_mut(|i| i.events.push(egui::Event::AccessKitActionRequest(request)));
    }
}

fn state(ctx: &Context) -> State {
    ctx.data(|d| d.get_temp(state_id())).unwrap_or_default()
}

/// Whether a control or field outside `area` had the keyboard when the frame began. A pressed
/// Escape is then for that one, although nothing seems to have the keyboard any more: egui takes
/// the focus away for the key before anything is drawn.
pub fn elsewhere(ctx: &Context, area: Rect) -> bool {
    state(ctx).last.is_some_and(|held| {
        held.layer.order != egui::Order::Background || !area.shrink(1.0).intersects(held.rect)
    })
}

/// Whether a text field or a terminal had the keyboard when the frame began.
pub fn in_field(ctx: &Context) -> bool {
    state(ctx).last.is_some_and(|held| held.typing)
}

/// Whether a menu is open, or was until Escape closed it in this frame.
pub fn in_menu(ctx: &Context) -> bool {
    state(ctx).menu || Popup::is_any_open(ctx)
}

/// Takes the Escape that has closed a menu, so that it does nothing to what is drawn next.
pub fn spend_escape(ctx: &Context) {
    if state(ctx).menu && !Popup::is_any_open(ctx) {
        ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    }
}

/// Whether the keys are in use, and not the pointer.
pub fn keys_used(ctx: &Context) -> bool {
    state(ctx).keys
}

/// The first stop of the window that shows in `area` and that no rect of `but` holds. What is
/// scrolled away lies behind the parts beside it.
pub fn first_in(ctx: &Context, area: Rect, but: &[Rect]) -> Option<Id> {
    let stops = stops(ctx, LayerId::background()).into_iter();
    let free = |at| area.contains(at) && !but.iter().any(|rect| rect.contains(at));
    stops.map(|(id, _)| id).find(|id| {
        let seen = ctx.read_response(*id).map(|r| r.interact_rect);
        seen.is_some_and(|rect| rect.is_positive() && free(rect.center()))
    })
}

/// Counts what opens next as opened with the keys: a double-tap of a modifier has no key event.
pub fn by_keys(ctx: &Context) {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<State>(state_id()).keys = true);
}

/// Gives the keyboard to a list that takes its keys without a focus. What had the focus, also
/// under a dialog that closes now, does not get it back, nor does what comes to its place.
pub fn release(ctx: &Context) {
    ctx.memory_mut(|m| {
        if let Some(focused) = m.focused() {
            m.surrender_focus(focused);
        }
    });
    ctx.data_mut(|d| {
        let state = d.get_temp_mut_or_default::<State>(state_id());
        (state.last, state.want) = (None, Want::Nothing);
        if let Some(window) = state.levels.first_mut() {
            (window.held, window.before) = (None, None);
        }
    });
}

/// Shift+F10 on the widget with the focus, for a context menu under an id of its own.
/// The others open by [`finish`].
pub fn menu_key(response: &Response, popup: Id) {
    let ctx = &response.ctx;
    if response.has_focus() && ctx.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F10)) {
        open_at(ctx, popup, response.rect);
    }
}

/// Whether the pointer or, with the keys in use, the focus is in `rect`: for the buttons a row
/// shows only then. The focus is the one of the last frame, so that Tab finds them drawn.
pub fn within(ui: &Ui, rect: Rect) -> bool {
    ui.rect_contains_pointer(rect) || keys_within(ui, rect)
}

/// Whether the keys are in use and the focus is in `rect`.
pub fn keys_within(ui: &Ui, rect: Rect) -> bool {
    ui.data_mut(|d| {
        let state = d.get_temp_mut_or_default::<State>(state_id());
        let held = state.last.filter(|_| state.keys);
        held.is_some_and(|h| h.layer == ui.layer_id() && rect.contains(h.rect.center()))
    })
}

/// Marks a handle that is only dragged by the pointer but has keys of its own, so that Tab
/// stops at it, and a box in the transcript that scrolls by the keys.
pub fn takes_keys(handle: &Response) {
    let id = handle.id.with("takes-keys");
    handle.ctx.data_mut(|d| d.insert_temp(id, true));
}

/// Whether the widget has keys of its own.
pub fn has_keys(ctx: &Context, id: Id) -> bool {
    ctx.data(|d| d.get_temp(id.with("takes-keys")).unwrap_or(false))
}

/// Marks what is read or pressed but lets an input method write into a text field elsewhere: it
/// is no field itself. When it goes away, nothing beside it takes the keys that follow.
pub fn no_field(ctx: &Context, id: Id) {
    ctx.data_mut(|d| d.insert_temp(id.with("no-field"), true));
}

/// Opens a context menu below `rect` instead of at the pointer.
pub fn open_at(ctx: &Context, popup: Id, rect: Rect) {
    // `Popup` has no call that opens a context menu away from the pointer.
    #[expect(deprecated)]
    ctx.memory_mut(|m| m.open_popup_at(popup, rect.left_bottom()));
    ctx.request_repaint();
}

/// The innermost open menu, or else the dialog on top.
fn top(ctx: &Context) -> (Option<LayerId>, bool) {
    if Popup::is_any_open(ctx) {
        let layers: Vec<_> = ctx.memory(|m| m.areas().visible_layer_ids().into_iter().collect());
        if let Some(menu) = layers.iter().find(|l| Popup::is_id_open(ctx, l.id)) {
            let mut layer = *menu;
            while let Some(sub) = MenuState::from_id(ctx, layer.id, |s| s.open_item)
                && let Some(open) = layers.iter().find(|l| l.id == sub)
            {
                layer = *open;
            }
            return (Some(layer), true);
        }
    }
    (ctx.memory(|m| m.top_modal_layer()), false)
}

/// The widget as drawn this frame, when the keyboard can reach it.
fn find(ctx: &Context, id: Id) -> Option<Held> {
    let read = ctx.data(|d| d.get_temp(id.with("no-field")).unwrap_or(false));
    let typing = TextEdit::load_state(ctx, id).is_some()
        || !read && ctx.output(|o| o.ime.is_some()) && ctx.memory(|m| m.has_focus(id));
    ctx.viewport(|v| {
        v.this_pass
            .widgets
            .get(id)
            .filter(|w| w.enabled && w.sense.is_focusable())
            .map(|w| Held {
                id: w.id,
                layer: w.layer_id,
                rect: w.rect,
                typing,
                read,
            })
    })
}

/// A stop that no key does anything at: a scroll area, its bars, the edge of a panel that is
/// only dragged, or the surface of a menu.
pub fn idle(ctx: &Context, w: &WidgetRect) -> bool {
    // Every other widget that is both clicked and dragged is wider than a scroll bar.
    let bar = ctx.style().spacing.scroll.bar_width + 0.5;
    let thin = w.rect.width().min(w.rect.height()) <= bar;
    let dragged = w.sense.senses_drag() && (thin || !w.sense.senses_click());
    let surface = w.id == w.layer_id.id || w.id == w.layer_id.id.with("move");
    surface || dragged && !has_keys(ctx, w.id)
}

/// What can be pressed in `layer`, in the order of Tab.
fn stops(ctx: &Context, layer: LayerId) -> Vec<(Id, Rect)> {
    let mut all: Vec<WidgetRect> = ctx.viewport(|v| {
        let drawn = v.this_pass.widgets.get_layer(layer);
        drawn
            .filter(|w| w.enabled && w.sense.is_focusable() && w.sense.senses_click())
            .copied()
            .collect()
    });
    all.retain(|w| !idle(ctx, w));
    all.into_iter().map(|w| (w.id, w.rect)).collect()
}

/// The stop after `from`, or before it, when nothing can be done at `from`.
fn past_idle(ctx: &Context, from: Id, back: bool) -> Option<Id> {
    let mut all: Vec<WidgetRect> = ctx.viewport(|v| {
        let drawn = &v.this_pass.widgets;
        let layers = drawn.layer_ids().flat_map(|l| drawn.get_layer(l));
        layers
            .filter(|w| w.enabled && w.sense.is_focusable())
            .copied()
            .collect()
    });
    let at = all.iter().position(|w| w.id == from)?;
    if !idle(ctx, &all[at]) {
        return None;
    }
    all.rotate_left(at);
    if back {
        all[1..].reverse();
    }
    all[1..]
        .iter()
        .find(|w| !idle(ctx, w) && ctx.memory(|m| m.allows_interaction(w.layer_id)))
        .map(|w| w.id)
}

/// What is now where `old` was, such as the row after a deleted one.
fn heir(ctx: &Context, old: Held) -> Option<Id> {
    let far = |rect: Rect| rect.center().distance_sq(old.rect.center());
    let near = old.rect.expand(8.0);
    stops(ctx, old.layer)
        .into_iter()
        .filter(|(_, rect)| !old.typing && !old.read && rect.intersects(near))
        .min_by(|a, b| far(a.1).total_cmp(&far(b.1)))
        .map(|(id, _)| id)
}

/// The dialog itself as a stop for the keyboard. No button of it is pressed by a key meant for
/// what was there before, a screen reader says its title, and Tab goes to its first control.
fn dialog(ctx: &Context, layer: LayerId) -> Id {
    let id = layer.id.with("dialog-focus");
    let rect = ctx
        .memory(|m| m.area_rect(layer.id))
        .unwrap_or(ctx.screen_rect());
    let builder = egui::UiBuilder::new().layer_id(layer).max_rect(rect);
    egui::Ui::new(ctx.clone(), id.with("ui"), builder).interact(
        rect,
        id,
        Sense::focusable_noninteractive(),
    );
    // Dialogs begin with their title, so the first text painted is their name.
    let title = ctx.graphics(|g| {
        g.get(layer)?.all_entries().find_map(|s| match &s.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
    });
    let heading = ctx.viewport(|v| {
        let nodes = &v.this_pass.accesskit_state.as_ref()?.nodes;
        let mut drawn = v.this_pass.widgets.get_layer(layer);
        drawn
            .find(|w| {
                nodes.get(&w.id).is_some_and(|n| {
                    n.role() == accesskit::Role::Label && n.value() == title.as_deref()
                })
            })
            .map(|w| accesskit::NodeId(w.id.value()))
    });
    ctx.accesskit_node_builder(id, |node| {
        node.set_role(accesskit::Role::Dialog);
        node.set_modal();
        match (heading, title) {
            (Some(heading), _) => node.push_labelled_by(heading),
            (None, Some(title)) => node.set_label(title),
            _ => (),
        }
    });
    id
}

/// A dialog that opens again has the same fields, often for something else, such as one new item
/// after another. Undo must not bring back what was typed there before, also not in a field that
/// is folded away until later.
fn forget_undo(ctx: &Context, dialog: LayerId, opened: bool) {
    forget_undo_of(ctx, dialog, |w| {
        opened || ctx.viewport(|v| !v.prev_pass.widgets.contains(w.id))
    });
}

/// The fields of `ui` show something else from the next frame on, as the rows after a removed
/// one do. Undo must not bring back what each showed until now.
pub fn fields_changed(ui: &Ui) {
    let inside = ui.min_rect();
    forget_undo_of(ui.ctx(), ui.layer_id(), |w| {
        inside.contains(w.rect.center())
    });
}

fn forget_undo_of(ctx: &Context, layer: LayerId, which: impl Fn(&WidgetRect) -> bool) {
    let mut drawn: Vec<WidgetRect> =
        ctx.viewport(|v| v.this_pass.widgets.get_layer(layer).copied().collect());
    drawn.retain(which);
    for WidgetRect { id, .. } in drawn {
        if let Some(mut field) = TextEdit::load_state(ctx, id) {
            field.clear_undoer();
            field.store(ctx, id);
        }
    }
}

/// Follows the focus. Called once everything is drawn. `walked` is for an open menu that has
/// arrow keys of its own.
pub fn finish(ctx: &Context, walked: bool) {
    let mut state = ctx.data_mut(|d| d.get_temp_mut_or_default::<State>(state_id()).clone());
    state.step = state
        .step
        .and_then(|(back, left)| Some((back, left.checked_sub(1)?)));
    ctx.input(|i| {
        for event in &i.events {
            if let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            {
                // Shift+Tab moves the focus a frame later.
                match key {
                    Key::Tab => state.step = Some((modifiers.shift, 1)),
                    Key::ArrowUp | Key::ArrowLeft => state.step = Some((true, 1)),
                    Key::ArrowDown | Key::ArrowRight => state.step = Some((false, 1)),
                    _ => (),
                }
            }
        }
    });
    let (layer, menu) = top(ctx);
    let modal = layer.filter(|_| !menu);
    // Its row opened nothing.
    if let Some(asked) = state.asked.take().filter(|asked| layer == Some(*asked)) {
        MenuState::from_id(ctx, asked.id, |s| s.open_item = None);
    }
    let focused = ctx.memory(|m| m.focused());
    if let Some(layer) = modal
        && focused == Some(layer.id.with("dialog-focus"))
    {
        dialog(ctx, layer);
    }
    if state.levels.is_empty() {
        state.levels.push(Level::default());
    }
    let shown = state.levels.last().and_then(|l| l.layer);
    let mut opened = false;
    if shown != layer {
        state.closed = None;
        state.waited = 0;
        if let Some(at) = state.levels.iter().position(|l| l.layer == layer) {
            state.levels.truncate(at + 1);
            state.closed = shown;
            state.want = Want::Back;
        } else {
            if let Some(under) = state.levels.last_mut()
                && under.held.is_some_and(|h| Some(h.layer) == layer)
            {
                under.held = under.before;
            }
            state.levels.push(Level {
                layer,
                ..Default::default()
            });
            state.want = Want::Enter;
            opened = true;
        }
    }
    if let Some(dialog) = modal {
        forget_undo(ctx, dialog, opened);
    }
    let held = focused
        .and_then(|id| find(ctx, id))
        .filter(|h| Some(h.layer) != state.closed);
    let typing = held.is_some_and(|h| h.typing);
    // Asked for, but not drawn yet.
    let coming = held.is_none() && focused.is_some() && focused != state.last.map(|h| h.id);
    // The button that opened a menu keeps the focus until the menu takes it.
    let opener = menu && !typing && held.is_some_and(|h| Some(h.layer) != layer);
    if let Some(held) = held.filter(|_| !opener) {
        let level = state.levels.last_mut().unwrap();
        if level.held.map(|h| h.id) != Some(held.id) {
            level.before = level.held;
        }
        level.held = Some(held);
        state.want = Want::Nothing;
    } else if state.want == Want::Nothing && !coming && !opener {
        let gone = state
            .last
            .filter(|h| state.keys && !ctx.viewport(|v| v.this_pass.widgets.contains(h.id)));
        state.levels.last_mut().unwrap().held = None;
        if let Some(gone) = gone {
            state.want = Want::Heir(gone);
            state.waited = 0;
        }
    }
    let moved = held.filter(|h| state.last.map(|last| last.id) != Some(h.id));
    state.last = held;
    let mut next = None;
    if state.keys
        && let Some(held) = moved
    {
        // For what [`within`] shows.
        ctx.request_repaint();
        next = state
            .step
            .and_then(|(back, _)| past_idle(ctx, held.id, back));
    }
    if !state.keys {
        state.want = Want::Nothing;
    } else if state.want != Want::Nothing && !coming {
        state.waited += 1;
        if state.waited < PATIENCE {
            ctx.request_repaint();
        } else {
            let kept = state.levels.last().and_then(|l| l.held);
            next = match std::mem::take(&mut state.want) {
                Want::Nothing => None,
                Want::Enter if menu => layer
                    .and_then(|layer| stops(ctx, layer).first().copied())
                    .map(|(id, _)| id),
                Want::Enter => modal.map(|layer| dialog(ctx, layer)),
                Want::Back => kept
                    .and_then(|h| find(ctx, h.id).map(|h| h.id).or_else(|| heir(ctx, h)))
                    .or_else(|| modal.map(|layer| dialog(ctx, layer))),
                Want::Heir(gone) => heir(ctx, gone),
            };
        }
    }
    if let Some(held) = held.filter(|h| menu && !walked && !typing && Some(h.layer) == layer) {
        let stops = stops(ctx, held.layer);
        if let Some(at) = stops.iter().position(|(id, _)| *id == held.id) {
            let beside = stops
                .iter()
                .any(|(id, rect)| *id != held.id && rect.y_range().contains(held.rect.center().y));
            // Else egui moves to the nearest widget, which may lie behind the menu.
            let filter = egui::EventFilter {
                vertical_arrows: true,
                horizontal_arrows: !beside,
                ..Default::default()
            };
            ctx.memory_mut(|m| m.set_focus_lock_filter(held.id, filter));
            let count = stops.len();
            let to = ctx.input_mut(|i| {
                [
                    (Key::ArrowDown, (at + 1) % count),
                    (Key::ArrowUp, (at + count - 1) % count),
                    (Key::Home, 0),
                    (Key::End, count - 1),
                ]
                .into_iter()
                .find_map(|(key, to)| i.consume_key(Modifiers::NONE, key).then_some(to))
            });
            next = to.map(|to| stops[to].0).or(next);
            let pressed = |key| !beside && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            let under = state.levels.iter().rev().nth(1).and_then(|l| l.layer);
            if let Some(under) = under
                && MenuState::from_id(ctx, under.id, |s| s.open_item) == Some(held.layer.id)
                && pressed(Key::ArrowLeft)
            {
                MenuState::from_id(ctx, under.id, |s| s.open_item = None);
                ctx.request_repaint();
            } else if pressed(Key::ArrowRight) {
                let sub = SubMenu::id_from_widget_id(held.id);
                MenuState::from_id(ctx, held.layer.id, |s| s.open_item = Some(sub));
                state.asked = Some(held.layer);
                ctx.request_repaint();
            }
        }
    }
    if let Some(id) = next {
        ctx.memory_mut(|m| m.request_focus(id));
        ctx.request_repaint();
    }
    if let Some(held) = held.filter(|_| state.keys && !typing) {
        if ctx.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F10)) {
            open_at(ctx, held.id.with("popup"), held.rect);
        }
        ring(ctx, held);
    }
    if let Some(held) = moved.filter(|h| state.keys && !h.typing)
        && let Some(response) = ctx.read_response(held.id)
    {
        let (all, seen) = (response.rect.size(), response.interact_rect.size());
        let fits = all.y < ctx.screen_rect().height() / 2.0;
        if fits && (seen.x < all.x / 2.0 || seen.y < all.y / 2.0) {
            state.reveal = Some(held.id);
            ctx.request_repaint();
        }
    }
    ctx.data_mut(|d| d.insert_temp(state_id(), state));
}

/// The mark of the focus, over whatever the widget paints, and only while the keys are in use.
fn ring(ctx: &Context, held: Held) {
    let Some(response) = ctx.read_response(held.id) else {
        return;
    };
    let seen = response.interact_rect;
    if held.id == held.layer.id.with("dialog-focus") || !seen.is_positive() {
        return;
    }
    let ink = theme::palette(ctx).muted_foreground;
    ctx.layer_painter(held.layer).rect_stroke(
        seen,
        4,
        egui::Stroke::new(2.0_f32, ink),
        egui::StrokeKind::Outside,
    );
}

#[cfg(test)]
pub(crate) mod tests;
#[cfg(test)]
pub(crate) mod undo_tests;
