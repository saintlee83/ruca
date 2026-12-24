//! Keyboard focus for every dialog and menu at once. A dialog or menu opened with the keys takes
//! the keyboard, arrows move within a menu, and closing one gives the keyboard back. What has
//! the focus is ringed and scrolled into view, and Shift+F10 opens its context menu.
//!
//! All of it waits for the keys: with the pointer in use, as in a browser, nothing moves.

use crate::theme;
use eframe::egui::{
    self, Context, Id, Key, LayerId, Modifiers, Popup, Rect, Response, Sense, TextEdit, accesskit,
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
}

fn state_id() -> Id {
    Id::new("ruca-focus")
}

/// Scrolls to what took the focus out of sight. Called before anything is drawn.
pub fn begin(ctx: &Context) {
    let reveal = ctx.data_mut(|d| d.get_temp_mut_or_default::<State>(state_id()).reveal.take());
    if let Some(id) = reveal {
        let request = accesskit::ActionRequest {
            action: accesskit::Action::ScrollIntoView,
            target: accesskit::NodeId(id.value()),
            data: None,
        };
        ctx.input_mut(|i| i.events.push(egui::Event::AccessKitActionRequest(request)));
    }
}

/// Shift+F10 on the widget with the focus, for a context menu under an id of its own.
/// The others open by [`finish`].
pub fn menu_key(response: &Response, popup: Id) {
    let ctx = &response.ctx;
    if response.has_focus() && ctx.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F10)) {
        open_at(ctx, popup, response.rect);
    }
}

fn open_at(ctx: &Context, popup: Id, rect: Rect) {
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
            while let Some(sub) =
                egui::containers::menu::MenuState::from_id(ctx, layer.id, |s| s.open_item)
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
    let typing = TextEdit::load_state(ctx, id).is_some()
        || ctx.output(|o| o.ime.is_some()) && ctx.memory(|m| m.has_focus(id));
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
            })
    })
}

/// What can be pressed in `layer`, in the order of Tab.
fn stops(ctx: &Context, layer: LayerId) -> Vec<(Id, Rect)> {
    ctx.viewport(|v| {
        v.this_pass
            .widgets
            .get_layer(layer)
            .filter(|w| w.enabled && w.sense.is_focusable() && w.sense.senses_click())
            // The menu's own surface.
            .filter(|w| w.id != layer.id && w.id != layer.id.with("move"))
            .map(|w| (w.id, w.rect))
            .collect()
    })
}

/// What is now where `old` was, such as the row after a deleted one.
fn heir(ctx: &Context, old: Held) -> Option<Id> {
    let far = |rect: Rect| rect.center().distance_sq(old.rect.center());
    let near = old.rect.expand(8.0);
    stops(ctx, old.layer)
        .into_iter()
        .filter(|(_, rect)| !old.typing && rect.intersects(near))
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

/// Follows the focus. Called once everything is drawn. `walked` is for an open menu that has
/// arrow keys of its own.
pub fn finish(ctx: &Context, walked: bool) {
    let mut state = ctx.data_mut(|d| d.get_temp_mut_or_default::<State>(state_id()).clone());
    ctx.input(|i| {
        for event in &i.events {
            match event {
                egui::Event::Key { pressed: true, .. } | egui::Event::AccessKitActionRequest(_) => {
                    state.keys = true
                }
                egui::Event::PointerButton { pressed: true, .. }
                | egui::Event::MouseWheel { .. }
                | egui::Event::Touch { .. } => state.keys = false,
                _ => (),
            }
        }
    });
    let (layer, menu) = top(ctx);
    let modal = layer.filter(|_| !menu);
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
        }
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
            // Else egui moves to the nearest widget, which may lie behind the menu.
            let filter = egui::EventFilter {
                vertical_arrows: true,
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
mod tests;
