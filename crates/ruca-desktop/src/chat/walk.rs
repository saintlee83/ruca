//! The messages of a chat or a room for the keyboard. They are one stop of Tab, in front of the
//! composer: from there the arrows go from message to message, and Tab through what a message
//! offers. The ring around the focus and the keys within an open menu come from [`focus`].
use super::{find::Body, transcript};
use crate::{chat::asks, focus, markdown::search_text, terminal::image_paste};
use eframe::egui::{
    self, Align, Context, Event, EventFilter, Id, ImeEvent, Key, Modifiers, Popup, Rect, Response,
    Sense, TextEdit, Ui, WidgetRect, accesskit, os::OperatingSystem,
};

/// A message by its turn and its part in it, as Find names them, so that it stays the same one
/// whatever comes above or below. One sent into a running turn goes by its own ID.
pub(super) fn name(turn: u64, part: usize) -> Id {
    Id::new((turn, part))
}

/// What a screen reader is told of a message's text. The rest is on screen.
const SPOKEN: usize = 500;

/// Views to scroll by to be at the end from anywhere.
const TO_END: f32 = -1e6;

struct Drawn {
    name: Id,
    rect: Rect,
    /// How many widgets of the layer came before the message and what belongs to it.
    from: usize,
}

#[derive(Default)]
pub(super) struct Walk {
    /// The composer of the conversation shown, and whether it can be written in.
    field: Option<Id>,
    editable: bool,
    /// Whether the composer gets what is typed while nothing has the keyboard, and whether the
    /// digits are then for a question that waits.
    idle: bool,
    asked: bool,
    /// As last drawn, and where.
    messages: Vec<Drawn>,
    view: Option<Rect>,
    drawing: Vec<Drawn>,
    /// The widgets before all of them, and before the one drawn next.
    first: usize,
    from: Option<usize>,
    marked: Option<Id>,
    /// The message Tab stops at: the marked one, or else the last one in view.
    stop: Option<Id>,
    /// The controls of the marked message, in the order of Tab.
    actions: Vec<Id>,
    /// The marked message or its control that has the focus.
    held: Option<Id>,
    /// Scroll to the marked message; one taller than the view is aligned so.
    reveal: Option<Align>,
    /// Views to scroll by.
    page: f32,
    menu: bool,
    /// The arrows went here in the last frame.
    moved: Option<Id>,
    /// The mark or a selection has stopped the view from following new output.
    paused: bool,
    selected: bool,
    /// How far the view is scrolled, and whether that is new.
    offset: f32,
    scrolled: bool,
    /// Typed at a message, for the composer once it has the focus, and the pass that is.
    typed: (u64, Vec<Event>),
}

impl Walk {
    fn id(&self, name: Id) -> Id {
        self.field.unwrap_or(Id::NULL).with(("message", name))
    }

    /// Whether the message shows its actions as under the pointer.
    pub fn on(&self, turn: u64, part: usize) -> bool {
        self.marked == Some(name(turn, part))
    }

    /// Whether a message is marked. All of them are drawn then: the mark would leave one that is
    /// not, also while a dialog has the keys.
    pub fn marks(&self) -> bool {
        self.marked.is_some()
    }

    /// Reads the keys. Called just before the composer is drawn, whose stops of Tab follow.
    /// `idle`: the composer gets what is typed while nothing has the keyboard. `asked`: a question
    /// is open, whose answers go by number.
    pub fn begin(&mut self, ui: &Ui, field: Id, editable: bool, idle: bool, asked: bool) {
        let ctx = ui.ctx();
        if self.field != Some(field) {
            if self.marked.is_some() && editable {
                ctx.memory_mut(|m| m.request_focus(field));
            }
            *self = Self {
                field: Some(field),
                ..Default::default()
            };
        }
        self.editable = editable;
        let (due, typed) = std::mem::take(&mut self.typed);
        // A conversation that was out of sight since does not get it.
        if due == ctx.cumulative_pass_nr() && ctx.memory(|m| m.has_focus(field)) {
            ctx.input_mut(|i| drop(i.events.splice(0..0, typed)));
        }
        // Menus and dialogs have the keys to themselves, and give them back to the message.
        let over = Popup::is_any_open(ctx) || ctx.memory(|m| m.top_modal_layer().is_some());
        self.idle = editable && idle && !over && !focus::claimed(ctx);
        self.asked = asked;
        if over {
            self.moved = None;
        } else if self.follow(ui) {
            // Tab has left their last control, for the composer and not for their stop.
            self.stop = None;
            return;
        }
        self.stop = self
            .marked
            .or_else(|| self.in_view().map(|at| self.messages[at].name));
        let message = self.messages.iter().find(|m| Some(m.name) == self.stop);
        if let Some(message) = message {
            // Tab goes by the order in which widgets are made.
            self.place(ui, message);
        }
    }

    /// Whether the composer gets what was just typed elsewhere.
    pub fn hands_over(&self) -> bool {
        !self.typed.1.is_empty()
    }

    /// Whether what is typed goes into the composer: it has the keyboard, or nothing has.
    pub fn types(&self, ctx: &Context) -> bool {
        ctx.memory(|m| m.focused().map_or(self.idle, |id| Some(id) == self.field))
    }

    /// Makes the message a widget where it was last drawn. One out of view is not scrolled to.
    fn place(&self, ui: &Ui, message: &Drawn) -> Id {
        let id = self.id(message.name);
        if let Some(view) = self.view {
            let rect = message.rect.expand(4.).intersect(view);
            let rect = if rect.is_positive() {
                rect
            } else {
                Rect::from_pos(view.center())
            };
            ui.interact(rect, id, Sense::focusable_noninteractive());
        }
        id
    }

    fn in_view(&self) -> Option<usize> {
        let bottom = self.view?.bottom() - 16.;
        let seen = |message: &Drawn| message.rect.top() < bottom;
        let last = self.messages.iter().rposition(seen);
        last.or((!self.messages.is_empty()).then_some(0))
    }

    /// Whether Tab leaves the messages.
    fn follow(&mut self, ui: &Ui) -> bool {
        let ctx = ui.ctx();
        if ctx.input(|i| i.pointer.any_pressed()) {
            if let Some(marked) = self.marked.take() {
                let id = self.id(marked);
                ctx.memory_mut(|m| m.surrender_focus(id));
            }
            // The scroll bar may be what is pressed. A selection ends with any press.
            let at = ctx.input(|i| i.pointer.interact_pos());
            self.paused &= self.selected
                || !at
                    .zip(self.view)
                    .is_some_and(|(at, view)| view.contains(at));
            self.held = None;
            self.moved = None;
            return false;
        }
        let Some(focused) = ctx.memory(|m| m.focused()) else {
            // egui has taken the focus away for Escape already.
            let typing = |id| TextEdit::load_state(ctx, id).is_some();
            let stop = self.marked.map(|marked| self.id(marked));
            if let Some(held) = self.held.take().filter(|id| !typing(*id))
                && (self.editable || Some(held) != stop)
                && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
            {
                if self.editable {
                    self.marked = None;
                    self.write(ctx);
                } else if let Some(stop) = stop {
                    // Without a message box a control still leads back to its message.
                    self.held = Some(stop);
                    ctx.memory_mut(|m| m.request_focus(stop));
                }
            }
            self.moved = None;
            self.unfocused(ui);
            return false;
        };
        // egui sends the focus along with an arrow that comes before its filter below.
        let focused = match self.moved.take().map(|name| self.id(name)) {
            Some(id) if id != focused => {
                ctx.memory_mut(|m| m.request_focus(id));
                id
            }
            _ => focused,
        };
        let at = self.messages.iter().find(|m| self.id(m.name) == focused);
        if let Some(message) = at {
            self.marked = Some(message.name);
        } else if !self.actions.contains(&focused) {
            self.marked = None;
        }
        self.held = self.marked.map(|_| focused);
        self.marked
            .is_some_and(|marked| self.keys(ui, marked, focused))
    }

    fn write(&self, ctx: &Context) {
        if let Some(field) = self.field.filter(|_| self.editable) {
            ctx.memory_mut(|m| m.request_focus(field));
        }
    }

    /// The first letter typed outside of the composer is composed as well, for the composer.
    fn compose(&self, ui: &Ui) {
        if self.editable {
            let view = self.view.unwrap_or_else(|| ui.max_rect());
            let cursor_rect = Rect::from_min_size(view.left_bottom(), egui::vec2(1., 16.));
            let ime = egui::output::IMEOutput {
                rect: view,
                cursor_rect,
            };
            ui.output_mut(|o| o.ime = Some(ime));
        }
    }

    /// Typing and pasting while nothing has the keyboard is for the composer, as in Orca.
    fn unfocused(&mut self, ui: &Ui) {
        let ctx = ui.ctx();
        if !self.idle || ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        self.compose(ui);
        if focus::taken(ctx) {
            return;
        }
        // Alt writes other characters on a Mac. Elsewhere it is for menus.
        let alt = ctx.os() != OperatingSystem::Mac && ctx.input(|i| i.modifiers.alt);
        let answers = self.asked && !asks::words(ctx);
        let typed = |event: &Event| match event {
            Event::Text(_) => !(alt || answers),
            event => written(event),
        };
        // Before the first letter these only go to the text, whose cursor was out of sight.
        let deletes = |event: &Event| {
            matches!(event, Event::Key { key: Key::Backspace | Key::Delete, pressed: true, modifiers, .. }
                if modifiers.is_none())
        };
        let deleted = ctx.input_mut(|i| {
            let (all, mut begun) = (i.events.len(), false);
            i.events.retain(|event| {
                begun |= typed(event);
                begun || !deletes(event)
            });
            i.events.len() < all
        });
        // A picture is pasted in this very frame, or its marker has expired.
        let picture = |event: &Event| matches!(event, Event::Paste(text) if text.is_empty());
        if ctx.input(|i| i.events.iter().any(picture)) {
            self.write(ctx);
        } else {
            self.hand_over(ctx, typed);
            if deleted {
                self.write(ctx);
            }
        }
    }

    fn keys(&mut self, ui: &Ui, marked: Id, held: Id) -> bool {
        let ctx = ui.ctx();
        let stop = self.id(marked);
        let field = TextEdit::load_state(ctx, held).is_some();
        if !field {
            focus::no_field(ctx, held);
            self.compose(ui);
        }
        let action = self.actions.iter().position(|id| *id == held);
        let tab = ctx.input_mut(|i| {
            if i.consume_key(Modifiers::SHIFT, Key::Tab) {
                Some(true)
            } else {
                i.consume_key(Modifiers::NONE, Key::Tab).then_some(false)
            }
        });
        if let Some(back) = tab {
            let next = match action {
                Some(0) if back => Some(stop),
                Some(at) if back => Some(self.actions[at - 1]),
                None if back => None,
                at => self.actions.get(at.map_or(0, |at| at + 1)).copied(),
            };
            // egui gives the focus to what is announced after the holder, or before it for
            // Shift+Tab. From their one stop it goes on by itself.
            let layer = ui.layer_id();
            ctx.memory_mut(|m| match next {
                Some(next) if back => {
                    m.interested_in_focus(next, layer);
                    m.interested_in_focus(held, layer);
                }
                Some(next) => {
                    m.interested_in_focus(held, layer);
                    m.interested_in_focus(next, layer);
                }
                None if held != stop => m.interested_in_focus(held, layer),
                None => {}
            });
            return next.is_none() && held != stop;
        }
        if field {
            return false;
        }
        let arrows = EventFilter {
            vertical_arrows: true,
            ..Default::default()
        };
        ctx.memory_mut(|m| m.set_focus_lock_filter(held, arrows));
        let last = self.messages.len().saturating_sub(1);
        let at = self.messages.iter().position(|m| m.name == marked);
        // Paging can have left the marked message behind.
        let near = at.filter(|at| {
            self.view
                .is_some_and(|v| v.intersects(self.messages[*at].rect))
        });
        let step = |by: isize| match near {
            Some(at) => at.saturating_add_signed(by).min(last),
            None => self.in_view().unwrap_or_default(),
        };
        // A tool's output scrolls within itself.
        let own = focus::has_keys(ctx, held);
        // Alt with an arrow is another command.
        let plain = ctx.input(|i| !i.modifiers.alt) && !own;
        let to = ctx.input_mut(|i| {
            [
                (Key::ArrowUp, step(-1), Align::TOP),
                (Key::ArrowDown, step(1), Align::TOP),
                (Key::Home, 0, Align::TOP),
                (Key::End, last, Align::BOTTOM),
            ]
            .into_iter()
            .find(|(key, ..)| plain && i.consume_key(Modifiers::NONE, *key))
        });
        if let Some((_, to, align)) = to {
            let name = self.messages[to].name;
            let id = self.id(name);
            self.marked = Some(name);
            self.held = Some(id);
            match align {
                // Steps and errors can stand below the last message.
                Align::BOTTOM => self.go_to_end(),
                _ => self.reveal = Some(align),
            }
            self.moved = Some(name);
            ctx.memory_mut(|m| m.request_focus(id));
            return false;
        }
        // Space presses a control.
        let space = held == stop;
        self.menu = ctx.input_mut(|i| {
            if own {
                return false;
            }
            if i.consume_key(Modifiers::NONE, Key::PageUp)
                || space && i.consume_key(Modifiers::SHIFT, Key::Space)
            {
                self.page = 0.9;
            } else if i.consume_key(Modifiers::NONE, Key::PageDown)
                || space && i.consume_key(Modifiers::NONE, Key::Space)
            {
                self.page = -0.9;
            }
            // A control can have a menu of its own.
            space && i.consume_key(Modifiers::SHIFT, Key::F10)
        });
        self.hand_over(ctx, |event| match event {
            Event::Text(text) => text != " ",
            event => written(event),
        });
        false
    }

    /// Moves the keyboard to the composer, with all that was typed, if any of it is `typed`.
    fn hand_over(&mut self, ctx: &Context, typed: impl Fn(&Event) -> bool) {
        if self.editable && ctx.input(|i| i.events.iter().any(typed)) {
            self.marked = None;
            self.write(ctx);
            // A field drops what an input method sends in the frame it gets the focus, so all of
            // it waits for the next one.
            let keys = |event: &Event| {
                let text = matches!(event, Event::Text(_) | Event::Paste(_) | Event::Ime(_));
                text || matches!(event, Event::Key { .. })
            };
            let ime = |event: &Event| matches!(event, Event::Ime(_));
            let mut typed: Vec<_> = ctx.input_mut(|i| {
                let (typed, rest) = std::mem::take(&mut i.events).into_iter().partition(keys);
                i.events = rest;
                typed
            });
            // It can have been switched on a frame earlier.
            let on = Event::Ime(ImeEvent::Enabled);
            if let Some(at) = typed.iter().position(ime).filter(|at| typed[*at] != on) {
                typed.insert(at, on);
            }
            self.typed = (ctx.cumulative_pass_nr() + 1, typed);
            image_paste::keep_html(ctx);
            ctx.request_repaint();
        }
    }

    fn widgets(ui: &Ui) -> usize {
        let layer = ui.layer_id();
        ui.ctx()
            .viewport(|v| v.this_pass.widgets.get_layer(layer).count())
    }

    /// Whether the view follows new output, which it does so far by `following`. Not while an
    /// earlier message is marked or text is `selected`, which that would carry away: afterwards
    /// it goes on from the end.
    pub fn follows(&mut self, ctx: &Context, following: bool, selected: bool) -> bool {
        self.selected = selected;
        let marked = self.held.is_some() && self.marked != self.messages.last().map(|m| m.name);
        if marked || selected || self.paused && pressing(ctx) {
            self.paused |= following;
            return false;
        }
        if std::mem::take(&mut self.paused) {
            self.go_to_end();
        }
        following && !self.scrolls()
    }

    /// Scrolls to the end. An offset beyond it, set before the content is laid out, leaves the
    /// view blank when it is as large as [`f32::MAX`].
    pub fn go_to_end(&mut self) {
        self.page = TO_END;
    }

    /// Whether the view is scrolled in this frame. An animation would go on to the old place when
    /// older turns arrive, and end where new output is followed.
    pub fn scrolls(&self) -> bool {
        self.reveal.is_some() || self.page != 0.
    }

    /// The reader has asked for the newest message, and a mark goes along. So does the focus of a
    /// button that only the mark or the pointer showed.
    pub fn latest(&self, ui: &Ui) {
        let Some(focused) = ui.memory(|m| m.focused()) else {
            return;
        };
        let gone = !ui.ctx().viewport(|v| v.this_pass.widgets.contains(focused));
        if gone || self.messages.iter().any(|m| self.id(m.name) == focused) {
            self.give(ui, self.messages.last());
        }
    }

    /// Hands the focus to a message that may not be the stop yet: a screen reader is never told
    /// of a focus that is not there.
    fn give(&self, ui: &Ui, message: Option<&Drawn>) {
        let Some(message) = message else {
            return self.write(ui.ctx());
        };
        let id = self.place(ui, message);
        focus::no_field(ui.ctx(), id);
        ui.memory_mut(|m| m.request_focus(id));
    }

    /// Called first in the scrolled content.
    pub fn scroll(&mut self, ui: &Ui) {
        let page = std::mem::take(&mut self.page);
        let wheel = ui.input(|i| i.smooth_scroll_delta.y != 0.);
        if page != 0. || wheel && ui.rect_contains_pointer(ui.clip_rect()) {
            // Somewhere else on purpose.
            self.paused = false;
        }
        if page != 0. {
            ui.scroll_with_delta(egui::vec2(0., page * ui.clip_rect().height()));
        }
        let offset = ui.clip_rect().top() - ui.max_rect().top();
        self.scrolled = (offset - std::mem::replace(&mut self.offset, offset)).abs() > 0.5;
        self.first = Self::widgets(ui);
    }

    /// What is drawn from here on belongs to the next message.
    pub fn start(&mut self, ui: &Ui) {
        self.from = Some(Self::widgets(ui));
    }

    /// A message whose text was just drawn as `response`. Its context menu comes next.
    pub fn message(
        &mut self,
        ui: &Ui,
        name: Id,
        who: &str,
        at: Option<u64>,
        body: Body<'_>,
        response: &Response,
    ) {
        let from = self.from.take().unwrap_or_else(|| Self::widgets(ui));
        self.drawing.push(Drawn {
            name,
            rect: response.rect,
            from,
        });
        if self.stop != Some(name) {
            return;
        }
        let (ctx, id) = (ui.ctx(), self.id(name));
        ctx.accesskit_node_builder(id, |node| {
            node.set_role(accesskit::Role::Article);
            node.set_label(spoken(who, at, body));
        });
        if self.marked != Some(name) {
            return;
        }
        if std::mem::take(&mut self.menu) {
            let seen = response.rect.intersect(ui.clip_rect());
            focus::open_at(ctx, Popup::default_response_id(response), seen);
        }
        if let Some(align) = self.reveal.take() {
            let mut rect = response.rect.expand(4.);
            let tall = rect.height() > ui.clip_rect().height();
            // Its actions stand below.
            rect.max.y += if tall { 0. } else { 32. };
            self.paused &= ui.clip_rect().contains_rect(rect);
            ui.scroll_to_rect(rect, tall.then_some(align));
        }
    }

    /// Called last in the scrolled content.
    pub fn end(&mut self, ui: &Ui) {
        let ctx = ui.ctx();
        let place = |messages: &[Drawn]| {
            let marked = messages.iter().find(|m| Some(m.name) == self.marked);
            marked.map(|m| m.rect)
        };
        if place(&self.messages) != place(&self.drawing) {
            ctx.request_repaint();
        }
        // By the scroll bar or a jump to a match. Older turns above leave the messages in place.
        if self.paused && self.scrolled {
            let stays = |now: &Drawn| {
                let same = |m: &&Drawn| m.name == now.name;
                let before = self.messages.iter().find(same);
                before.is_some_and(|m| (m.rect.top() - now.rect.top()).abs() < 1.)
            };
            self.paused = self.drawing.iter().any(stays);
        }
        let before = std::mem::replace(&mut self.messages, std::mem::take(&mut self.drawing));
        self.view = Some(ui.clip_rect());
        self.menu = false;
        self.reveal = None;
        self.from = None;
        let Some(marked) = self.marked else {
            self.actions.clear();
            return;
        };
        let focused = self.held.is_some() && ctx.memory(|m| m.focused()) == self.held;
        let Some(at) = self.messages.iter().position(|m| m.name == marked) else {
            // It was taken back, or left with older turns: on to the one after it, or the last.
            let kept = |name: &Id| self.messages.iter().any(|m| m.name == *name);
            let mut after = before.iter().map(|m| m.name).skip_while(|n| *n != marked);
            let next = after.find(kept);
            let next = self.messages.iter().find(|m| Some(m.name) == next);
            let next = next.or(self.messages.last());
            if focused {
                self.give(ui, next);
            }
            self.marked = next.map(|m| m.name);
            self.actions.clear();
            ctx.request_repaint();
            return;
        };
        // What stands above the first message or below the last is reached from those.
        let from = if at == 0 {
            self.first
        } else {
            self.messages[at].from
        };
        let to = self.messages.get(at + 1).map_or(usize::MAX, |m| m.from);
        let stop = self.id(marked);
        let mut actions: Vec<WidgetRect> = ctx.viewport(|v| {
            let drawn = v.this_pass.widgets.get_layer(ui.layer_id()).enumerate();
            drawn
                .filter(|(index, w)| (from..to).contains(index) && w.enabled)
                .filter(|(_, w)| w.sense.is_focusable() && w.sense.senses_click())
                .map(|(_, w)| *w)
                .collect()
        });
        actions.retain(|w| !focus::idle(ctx, w));
        self.actions = actions.into_iter().map(|w| w.id).collect();
        if focused
            && self
                .held
                .is_some_and(|id| id != stop && !self.actions.contains(&id))
        {
            ctx.memory_mut(|m| m.request_focus(stop));
        }
    }
}

/// Whether the pointer may be about to select text, or a word with a second click.
fn pressing(ctx: &Context) -> bool {
    let again = ctx.options(|o| o.input_options.max_double_click_delay) as f32;
    let (down, click) = ctx.input(|i| {
        let down = i.pointer.any_down() || i.pointer.any_released();
        (down, i.pointer.time_since_last_click())
    });
    if click < again {
        ctx.request_repaint_after_secs(again - click);
    }
    down || click < again
}

/// Whether the event writes something, but for a plain letter.
fn written(event: &Event) -> bool {
    match event {
        Event::Ime(ImeEvent::Preedit(text) | ImeEvent::Commit(text)) => !text.is_empty(),
        event => matches!(event, Event::Paste(_)),
    }
}

fn spoken(who: &str, at: Option<u64>, body: Body<'_>) -> String {
    let raw = match body {
        Body::Prompt(raw) | Body::Reply(raw, _) => raw,
    };
    // Only its start is read: a message can be megabytes, and this is every frame.
    let end = raw
        .char_indices()
        .nth(4 * SPOKEN)
        .map_or(raw.len(), |c| c.0);
    let start = &raw[..end];
    let text = match body {
        Body::Prompt(_) => start.to_owned(),
        Body::Reply(..) => search_text(start, false),
    };
    let mut words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut = words.char_indices().nth(SPOKEN).map(|c| c.0);
    if let Some(cut) = cut {
        words.truncate(cut);
    }
    if cut.is_some() || end < raw.len() {
        words.push('…');
    }
    let when = at.and_then(|ms| transcript::local_time(ms, &jiff::Zoned::now()));
    let when = when.map_or_else(String::new, |(short, _)| format!(", {short}"));
    if words.is_empty() {
        // A picture on its own.
        return format!("{who}{when}");
    }
    format!("{who}{when}: {words}")
}

#[cfg(test)]
pub(super) mod tests;
