//! The card that waits, from the keyboard, as in Orca. Orca's card stands in the place of the
//! message box and takes the keyboard from it. Here the box stays, so a card takes the keyboard by
//! itself only while nothing else has it, and Shift+Tab goes from the box to the card.
//!
//! The keyboard is then on the card and on none of its buttons: no key allows anything until the
//! user moved to the button that does. Words that are typed there are for the message box.
use super::{
    super::{composer, controls},
    SETTLE,
};
use crate::focus;
use eframe::egui::{
    Context, Event, EventFilter, FontId, Id, ImeEvent, Key, Popup, Rect, Response, Sense, TextEdit,
    Ui, Vec2,
    accesskit::{Live, Role},
    pos2,
};
use std::{mem, time::Duration};

/// How long a choice is seen before it moves on by itself, in seconds.
const SEEN: f64 = 0.2;
/// Frames without a focus before the card takes it. What closes gives it back within fewer.
const PATIENCE: u8 = 4;
const DIGITS: [Key; 9] = [
    Key::Num1,
    Key::Num2,
    Key::Num3,
    Key::Num4,
    Key::Num5,
    Key::Num6,
    Key::Num7,
    Key::Num8,
    Key::Num9,
];

pub(in crate::chat) struct Place {
    /// The pane's own, as two of them can show one chat.
    pub scope: Id,
    /// Whether the chat is the one that keys are for.
    pub active: bool,
    /// Its message box, if it can be written in.
    pub field: Option<Id>,
    /// Whether that gets what was just typed elsewhere.
    pub begun: bool,
}

/// What a key does to the question shown.
pub(super) enum Act {
    Pick(usize),
    Page(isize),
    /// On to the next question, or away with the answers. `skip`: also without one.
    Go {
        skip: bool,
    },
}

#[derive(Default)]
pub(super) struct Keys {
    /// The card itself as a stop for the keyboard, and where it was last drawn.
    stop: Option<Id>,
    rect: Option<Rect>,
    /// Whatever in it can have the keyboard, and of that the choices with the field below them.
    all: Vec<Id>,
    pub rows: Vec<Id>,
    /// Which of it has the keyboard.
    held: Option<Id>,
    /// Where the keyboard belongs in the next frame, though egui sends it on: with an arrow that
    /// comes before its filter, or with a Tab that was not for the card.
    sent: Option<Id>,
    /// A new card waits this many frames to take the keyboard.
    waits: Option<u8>,
    /// Since when it has the keyboard without the user having moved there.
    given: Option<f64>,
    /// When Enter was pressed, or a choice moved on by itself, if no other key came since.
    entered: Option<f64>,
    gone: Option<f64>,
    /// When something was last typed for a field that went away with its card.
    trailed: Option<f64>,
    /// The same for the message box, if it got the keyboard by that and not from the user.
    begun: Option<f64>,
    /// Whether the user moves the keyboard in this frame, and whether with an arrow.
    moving: bool,
    arrow: bool,
    frame: Option<u64>,
    armed: bool,
    /// When the choice was made that moves on by itself.
    pub picked: Option<f64>,
    /// Until when a click was meant for the question before.
    late: f64,
    /// Whether another question is shown from this frame on.
    turned: bool,
    /// For a screen reader.
    pub said: String,
}

fn now(ctx: &Context) -> f64 {
    ctx.input(|i| i.time)
}

fn typing(ctx: &Context, id: Id) -> bool {
    TextEdit::load_state(ctx, id).is_some()
}

/// Whether a menu or a dialog is open, which has the keys then.
fn covered(ctx: &Context) -> bool {
    Popup::is_any_open(ctx) || ctx.memory(|m| m.top_modal_layer().is_some())
}

/// Whether words are typed in this frame: more than the digits and spaces that a card has keys for.
pub(in crate::chat) fn words(ctx: &Context) -> bool {
    ctx.input(|i| {
        // Some keyboards write other characters with the keys of the digits.
        let digit = |event: &Event| {
            matches!(event, Event::Key { key, pressed: true, modifiers, .. }
                if DIGITS.contains(key) && modifiers.is_none())
        };
        let digit = i.events.iter().any(digit);
        i.events.iter().any(|event| match event {
            Event::Text(text) => !digit && !text.chars().all(|c| c == ' ' || c.is_ascii_digit()),
            Event::Ime(ImeEvent::Preedit(text) | ImeEvent::Commit(text)) => !text.is_empty(),
            _ => false,
        })
    })
}

/// Whether anything but Enter is typed in this frame.
fn typed(ctx: &Context) -> bool {
    let typed = |event: &Event| match event {
        Event::Key { key, pressed, .. } => *pressed && *key != Key::Enter,
        event => matches!(event, Event::Text(_) | Event::Ime(_)),
    };
    ctx.input(|i| i.events.iter().any(typed))
}

/// Takes every Enter that sends out of the frame.
fn drop_enter(ctx: &Context) {
    let enter = |event: &Event| {
        matches!(event, Event::Key { key: Key::Enter, pressed: true, modifiers, .. }
            if !modifiers.shift)
    };
    ctx.input_mut(|i| i.events.retain(|event| !enter(event)));
}

fn later(ctx: &Context, seconds: f64) {
    ctx.request_repaint_after(Duration::from_secs_f64(seconds));
}

/// Whether Enter was pressed in `field`: once, by itself, and not for an input method. Called in
/// every frame.
pub(super) fn enter(ui: &Ui, field: Id) -> bool {
    let composing = composer::composing(ui, field);
    let fresh = |event: &Event| {
        matches!(event, Event::Key { key: Key::Enter, pressed: true, repeat: false, modifiers, .. }
            if modifiers.is_none())
    };
    ui.memory(|m| m.has_focus(field)) && !composing && ui.input(|i| i.events.iter().any(fresh))
}

/// The keyboard goes to the message box, or away if there is none. No Enter goes along, as it would
/// send what is written there.
fn leave(ctx: &Context, field: Option<Id>) {
    ctx.memory_mut(|m| match field {
        Some(field) => m.request_focus(field),
        None => m.stop_text_input(),
    });
    drop_enter(ctx);
}

impl Keys {
    pub fn held(&self) -> bool {
        self.held.is_some()
    }

    /// Until a pause, what is typed goes on with what went into the field of the last card.
    pub fn trails(&mut self, ctx: &Context) -> bool {
        let now = now(ctx);
        self.trailed = self.trailed.filter(|at| now - at < SETTLE);
        if self.trailed.is_some() && typed(ctx) {
            self.trailed = Some(now);
        }
        self.trailed.is_some()
    }

    fn send(&mut self, ctx: &Context, id: Id) {
        self.sent = self.arrow.then_some(id);
        ctx.memory_mut(|m| m.request_focus(id));
    }

    /// Whether the card was out of view since it was last drawn.
    pub fn hidden(&mut self, ctx: &Context) -> bool {
        let frame = ctx.cumulative_frame_nr();
        let hidden = self.frame.is_some_and(|last| frame > last + 1);
        if hidden {
            *self = Self::default();
        }
        self.frame = Some(frame);
        hidden
    }

    /// Follows the keyboard before the card is drawn. `new`: it was not in view until now, and the
    /// keyboard starts at `start` or else at the card. `ready`: it can be answered.
    pub fn begin(&mut self, ui: &Ui, place: &Place, (new, start): (bool, Option<Id>), ready: bool) {
        let ctx = ui.ctx();
        let now = now(ctx);
        let stop = *self.stop.insert(place.scope.with("ask-keys"));
        let start = start.unwrap_or(stop);
        self.gone = None;
        // Who writes without a look at where it goes may mean the card with the Enter at the end.
        self.begun = self.begun.filter(|at| now - at < SETTLE);
        if place.begun || self.begun.is_some() && typed(ctx) {
            self.begun = Some(now);
        }
        if self.begun.is_some() {
            drop_enter(ctx);
        }
        self.arrow = ctx.input(|i| {
            [
                Key::ArrowUp,
                Key::ArrowDown,
                Key::ArrowLeft,
                Key::ArrowRight,
            ]
            .into_iter()
            .any(|key| i.key_pressed(key))
        });
        let moves = self.arrow || ctx.input(|i| i.key_pressed(Key::Tab));
        let moved = mem::replace(&mut self.moving, moves);
        let was = self.held.take();
        let back = ctx.input(|i| i.events.contains(&Event::WindowFocused(true)));
        let mut focused = ctx.memory(|m| m.focused());
        if let Some(sent) = self.sent.take()
            && focused.is_some_and(|id| id != sent)
        {
            self.send(ctx, sent);
            focused = Some(sent);
        }
        if mem::take(&mut self.turned) && focused == Some(stop) {
            self.send(ctx, start);
            focused = Some(start);
        }
        let mut give = None;
        if new {
            (self.picked, self.rows) = (None, vec![]);
            // Whoever answers one card with the keys goes on with the next, but what was still
            // written for the last one is not for the field of this one.
            match was {
                Some(was) => give = Some(if typing(ctx, was) { stop } else { start }),
                None => self.waits = Some(0),
            }
        } else if let Some(was) = was.filter(|_| focused.is_none())
            && ctx.input_mut(|i| i.consume_key(Default::default(), Key::Escape))
        {
            self.picked = None;
            // egui has dropped the focus for it already. It must not stop the turn as well.
            if composer::has_preedit(ui, was) {
                self.send(ctx, was);
                focused = Some(was);
            } else if let Some(field) = place.field {
                self.send(ctx, field);
                focused = Some(field);
            }
        } else if let Some(id) = focused
            && (was.is_none() && !moved || back)
            && self.all.contains(&id)
            && !typing(ctx, id)
        {
            // Something else went away and left the keyboard to the nearest button, or the user
            // comes back to the window and may not know which one has it.
            give = Some(stop);
        }
        if let Some(frames) = self.waits {
            let free =
                place.active && ctx.input(|i| i.focused) && !covered(ctx) && !focus::claimed(ctx);
            self.waits = match frames {
                _ if focused.is_some() => None,
                _ if !free => Some(0),
                PATIENCE.. => {
                    give = Some(start);
                    None
                }
                _ => {
                    ctx.request_repaint();
                    Some(frames + 1)
                }
            };
        }
        if let Some(id) = give {
            self.send(ctx, id);
            (focused, self.given) = (Some(id), Some(now));
        }
        self.held = focused.filter(|id| *id == stop || *id == start || self.all.contains(id));
        if back {
            self.given = Some(now);
        }
        let settled = self.given.is_none_or(|since| now - since >= SETTLE);
        // A key that was already on its way when the card came, or that an input method uses, is
        // not for it.
        self.armed =
            ready && settled && !ctx.input(|i| i.events.iter().any(|e| matches!(e, Event::Ime(_))));
        let field = (self.held).filter(|id| *id != stop && (*id == start || typing(ctx, *id)));
        if self.held.is_some() && field.is_none() && words(ctx) {
            if settled {
                // The message box gets them and what follows, as from a message of the chat.
                (self.held, self.picked) = (None, None);
                self.begun = Some(now);
                leave(ctx, place.field);
            } else {
                // Begun before the card had the keyboard, so the rest is for neither.
                self.given = Some(now);
            }
        }
        if self.held.is_some() && !settled && ctx.input(|i| i.key_pressed(Key::Tab)) {
            self.sent = self.held;
        }
        if let Some(held) = self.held {
            if typed(ctx) {
                self.entered = None;
            }
            // The second one of a double press, or one that confirms a choice that has moved on
            // already, is not for what came in the meantime.
            let again = self.entered.is_some_and(|at| now - at < SETTLE);
            // egui presses a button also for a held key and with Shift or Command.
            let entered = ctx.input_mut(|i| {
                let mut entered = false;
                i.events.retain(|event| {
                    let Event::Key {
                        key: key @ (Key::Enter | Key::Space),
                        pressed: true,
                        repeat,
                        modifiers,
                        ..
                    } = event
                    else {
                        return true;
                    };
                    let enter = *key == Key::Enter && !repeat;
                    let kept = if field.is_some() {
                        !enter || settled && !again
                    } else {
                        self.armed && !repeat && modifiers.is_none() && !(enter && again)
                    };
                    entered |= enter && kept;
                    kept
                });
                entered
            });
            if entered && self.armed && !composer::has_preedit(ui, held) {
                self.entered = Some(now);
            }
        }
        // Whatever is done next in the card, the choice waits for the user again.
        let over = (self.rect).is_some_and(|rect| ui.rect_contains_pointer(rect));
        let done = |event: &Event| match event {
            Event::PointerButton { pressed, .. } => *pressed && over,
            Event::Key {
                pressed, repeat, ..
            } => self.held() && *pressed && !repeat,
            Event::Text(_) | Event::Paste(_) | Event::Ime(_) => self.held(),
            _ => false,
        };
        if ctx.input(|i| i.events.iter().any(done)) {
            self.picked = None;
        }
        // Tab goes by the order in which widgets are made: the card, then what is in it.
        let rect = (self.rect).unwrap_or(Rect::from_min_size(ui.cursor().min, Vec2::ZERO));
        ui.interact(rect, stop, Sense::focusable_noninteractive());
        focus::no_field(ctx, stop);
    }

    /// The key pressed for a question whose answer is typed in `field`. `chosen` is the row of its
    /// choice, if it takes only one.
    pub fn act(&mut self, ui: &Ui, field: Id, chosen: Option<usize>) -> Option<Act> {
        let (ctx, held) = (ui.ctx(), self.held?);
        let typed = held == field;
        // In every frame, as it follows the input method.
        let composing = typed && composer::composing(ui, field);
        if !typing(ctx, held) {
            let arrows = EventFilter {
                vertical_arrows: true,
                horizontal_arrows: true,
                ..Default::default()
            };
            ctx.memory_mut(|m| m.set_focus_lock_filter(held, arrows));
        }
        if !self.armed || composing {
            return None;
        }
        let at = self.rows.iter().position(|id| *id == held);
        // On any other row Enter chooses it, and on a button it presses that.
        let goes = typed || self.stop == Some(held) || at.is_some() && at == chosen;
        let key = ctx.input_mut(|i| {
            let ours = |event: &Event| {
                let Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } = event
                else {
                    return false;
                };
                let plain = modifiers.is_none();
                match key {
                    Key::ArrowUp | Key::ArrowDown => plain,
                    Key::ArrowLeft | Key::ArrowRight => plain && !typed,
                    Key::Enter => plain && goes,
                    // Some keyboards have the digits on Shift.
                    key => !typed && DIGITS.contains(key) && (plain || modifiers.shift_only()),
                }
            };
            let at = i.events.iter().position(ours)?;
            match i.events.remove(at) {
                Event::Key { key, .. } => Some(key),
                _ => None,
            }
        })?;
        let last = self.rows.len().checked_sub(1);
        match key {
            Key::ArrowUp | Key::ArrowDown => {
                let last = last?;
                let to = match at {
                    Some(at) if key == Key::ArrowDown => (at + 1) % (last + 1),
                    None if key == Key::ArrowDown => 0,
                    Some(at) => at.checked_sub(1).unwrap_or(last),
                    None => last,
                };
                self.send(ctx, self.rows[to]);
                None
            }
            Key::ArrowLeft => Some(Act::Page(-1)),
            Key::ArrowRight => Some(Act::Page(1)),
            Key::Enter => Some(Act::Go { skip: typed }),
            key => DIGITS.iter().position(|k| *k == key).map(Act::Pick),
        }
    }

    /// Whether the choice made a moment ago moves on now.
    pub fn moves_on(&mut self, ctx: &Context) -> bool {
        let Some(at) = self.picked else { return false };
        let now = now(ctx);
        let rest = SEEN - (now - at);
        if rest > 0. {
            later(ctx, rest);
            return false;
        }
        (self.picked, self.late, self.entered) = (None, at + SETTLE, Some(now));
        true
    }

    /// Whether a click now can be the second one of a double click on the question before.
    pub fn late(&self, ctx: &Context) -> bool {
        now(ctx) < self.late
    }

    /// `label` was chosen, or taken back. `moves`: it goes on by itself.
    pub fn picks(&mut self, ctx: &Context, label: &str, on: bool, moves: bool) {
        self.said = format!("{label}, {}", if on { "chosen" } else { "not chosen" });
        self.picked = (on && moves).then(|| now(ctx));
        ctx.request_repaint();
    }

    /// Another question of the card is shown from the next frame on. The keyboard goes to its
    /// field only then: AccessKit panics if a widget has the focus that was not drawn.
    pub fn turned(&mut self, ctx: &Context, title: String) {
        (self.picked, self.rows, self.said) = (None, vec![], title);
        self.turned = true;
        if let Some(stop) = self.stop.filter(|_| self.held()) {
            self.send(ctx, stop);
        }
        ctx.request_repaint();
    }

    /// The answer is on its way. Its button cannot have the keyboard any more, but the card can.
    pub fn sends(&mut self, ctx: &Context) {
        self.picked = None;
        if let Some(stop) = self.stop.filter(|_| self.held()) {
            self.send(ctx, stop);
            self.held = Some(stop);
        }
    }

    /// Follows the keyboard once the card is drawn at `rect`, with the widgets of its layer from
    /// `first` on. `takes`: a click in it brings the keyboard, as it does in Orca.
    pub fn end(&mut self, ui: &Ui, rect: Rect, first: usize, takes: bool) {
        let (ctx, layer) = (ui.ctx(), ui.layer_id());
        let Some(stop) = self.stop else { return };
        self.rect = Some(rect);
        self.all = ctx.viewport(|v| {
            let drawn = v.this_pass.widgets.get_layer(layer).skip(first);
            let stops = drawn.filter(|w| w.enabled && w.sense.is_focusable());
            stops.map(|w| w.id).collect()
        });
        let was = self.held;
        let mut focused = ctx.memory(|m| m.focused());
        if takes
            && focused.is_none()
            && ctx.input(|i| i.pointer.any_pressed())
            && ui.rect_contains_pointer(rect)
        {
            self.send(ctx, stop);
            focused = Some(stop);
        }
        self.held = focused.filter(|id| *id == stop || self.all.contains(id));
        if self.held.is_none() && was.is_none() {
            // Shift+Tab goes to what was announced last: to the card, not to its last button.
            ctx.memory_mut(|m| m.interested_in_focus(stop, layer));
        }
    }

    /// No card waits any more. The keyboard goes from it to the message box, but not at once: a
    /// second Enter must not send what is written there, and the next card may follow. Nor does it
    /// go there from a field of the card: the rest of the answer and its Enter would go along.
    pub fn over(&mut self, ui: &Ui, place: &Place) {
        let ctx = ui.ctx();
        let focused = ctx.memory(|m| m.focused());
        let ours = |id: Id| Some(id) == self.stop || self.all.contains(&id);
        let kept = self.held.is_some_and(|held| !typing(ctx, held))
            && focused.is_none_or(ours)
            && !covered(ctx)
            && !ctx.input(|i| i.pointer.any_pressed());
        let now = now(ctx);
        let Some(stop) = self.stop.filter(|_| kept) else {
            let wrote = self.held.is_some_and(|held| typing(ctx, held));
            *self = Self {
                trailed: wrote.then_some(now).or(self.trailed),
                ..Self::default()
            };
            return;
        };
        let rest = SETTLE - (now - *self.gone.get_or_insert(now));
        let enter = ctx.input(|i| i.key_down(Key::Enter) || i.key_pressed(Key::Enter));
        if rest > 0. && !words(ctx) || enter {
            let rect = Rect::from_min_size(ui.cursor().min, Vec2::ZERO);
            ui.interact(rect, stop, Sense::focusable_noninteractive());
            ctx.memory_mut(|m| m.request_focus(stop));
            later(ctx, rest.max(0.1));
            return;
        }
        *self = Self::default();
        if place.active {
            leave(ctx, place.field);
        }
    }

    /// Tells a screen reader what the card asks, what its keys are and what they just did.
    pub fn tell(&self, ui: &Ui, title: &str, hint: &str) {
        let Some(stop) = self.stop else { return };
        let ctx = ui.ctx();
        ctx.accesskit_node_builder(stop, |node| {
            node.set_role(Role::Group);
            node.set_label(title);
            node.set_description(hint);
        });
        let id = stop.with("said");
        let rect = Rect::from_min_size(ui.cursor().min, Vec2::ZERO);
        ui.interact(rect, id, Sense::hover());
        ctx.accesskit_node_builder(id, |node| {
            node.set_role(Role::Label);
            node.set_live(Live::Polite);
            if !self.said.is_empty() {
                node.set_value(self.said.as_str());
            }
        });
    }
}

/// Orca's number beside a choice, for the key that picks it.
pub(super) fn number(ui: &Ui, row: &Response, index: usize) {
    if index >= DIGITS.len() {
        return;
    }
    let digit = (index + 1).to_string();
    let ink = ui.visuals().weak_text_color();
    let at = pos2(row.rect.left() - 14., row.rect.center().y);
    controls::text(ui, at, 12., &digit, FontId::proportional(11.), ink);
    (ui.ctx()).accesskit_node_builder(row.id, |node| node.set_keyboard_shortcut(digit));
}

#[cfg(test)]
mod tests;
