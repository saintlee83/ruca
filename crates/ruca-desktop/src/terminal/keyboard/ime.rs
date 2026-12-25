//! A terminal owns a native composition until it commits or loses focus.
//! Keep just its lifecycle per viewport, never a copy of the marked text.
use eframe::egui::{Context, Event, Id, ImeEvent, Key, PointerButton};
use std::sync::Arc;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Mark {
    #[default]
    None,
    Candidate,
    // winit's synthetic Preedit("", None) arrives as Disabled *before*
    // Commit. A plain edit instead of a commit ends this ambiguity.
    Cleared,
}

/// The physical confirmation may fall on either side of the discarded
/// commit, even across intervening redraws and the adapter's final clear.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Confirmation {
    #[default]
    None,
    ConsumedBeforeCommit,
    AwaitingEnter,
}

#[derive(Clone, Copy, Default)]
struct Composition {
    mark: Mark,
    cancelled: bool,
    confirmation: Confirmation,
}

impl Composition {
    fn leave(&mut self) {
        if !self.cancelled && self.mark != Mark::None {
            self.cancelled = true;
            // Only an update observed after leaving owns a subsequent
            // Enter. A quiet transfer must allow normal Enter immediately.
            if self.mark == Mark::Candidate {
                self.mark = Mark::None;
            }
        }
    }

    fn guarding(self) -> bool {
        self.cancelled || self.confirmation == Confirmation::AwaitingEnter
    }

    fn confirmation_pending(self, paired: bool) -> bool {
        self.confirmation == Confirmation::AwaitingEnter
            || (self.cancelled
                && self.confirmation == Confirmation::None
                && (self.mark == Mark::Candidate || paired))
    }

    /// Process a batch once, in platform order. The adapter appends a
    /// Disabled to every Commit, sometimes ahead of its physical Enter.
    fn filter(&mut self, events: &mut Vec<Event>) {
        if events.is_empty()
            || (!self.guarding()
                && self.mark == Mark::None
                && !events.iter().any(|event| matches!(event, Event::Ime(_))))
        {
            return;
        }
        let mut source = std::mem::take(events).into_iter().peekable();
        events.reserve(source.len());
        while let Some(event) = source.next() {
            if matches!(event, Event::WindowFocused(false)) {
                self.leave();
            }
            let paired = self.cancelled
                && matches!(
                    source.peek(),
                    Some(Event::Ime(
                        ImeEvent::Preedit(_) | ImeEvent::Commit(_) | ImeEvent::Disabled
                    ))
                );
            // Keyboard::key uses adjacency to suppress a printable key with
            // an IME partner. Never turn it into a standalone kitty report.
            if paired && printable(&event) {
                continue;
            }
            match &event {
                Event::Ime(ImeEvent::Enabled) => {
                    *self = Self::default();
                }
                Event::Ime(ImeEvent::Preedit(text)) => {
                    // A nonempty prediction can start without Enabled.
                    // Another empty clear cannot start a new composition.
                    if self.confirmation == Confirmation::AwaitingEnter {
                        if text.is_empty() {
                            continue;
                        }
                        self.confirmation = Confirmation::None;
                    }
                    self.mark = if text.is_empty() {
                        Mark::Cleared
                    } else {
                        Mark::Candidate
                    };
                    if self.cancelled {
                        continue;
                    }
                }
                Event::Ime(ImeEvent::Disabled) => {
                    if self.mark != Mark::None || self.cancelled {
                        self.mark = Mark::Cleared;
                    }
                    if self.cancelled {
                        continue;
                    }
                }
                Event::Ime(ImeEvent::Commit(_)) => {
                    let old = std::mem::take(self);
                    if old.cancelled {
                        if old.confirmation != Confirmation::ConsumedBeforeCommit {
                            self.confirmation = Confirmation::AwaitingEnter;
                        }
                        continue;
                    }
                }
                Event::Key {
                    key: Key::Enter,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.is_none() && self.confirmation_pending(paired) => {
                    self.confirmation = if self.cancelled {
                        Confirmation::ConsumedBeforeCommit
                    } else {
                        Confirmation::None
                    };
                    continue;
                }
                // A second Enter belongs to the user, but a delayed IME
                // commit still belongs to the old field.
                Event::Key {
                    key: Key::Enter,
                    modifiers,
                    ..
                } if modifiers.is_none() => (),
                Event::Text(_)
                | Event::Paste(_)
                | Event::Cut
                | Event::Key { pressed: true, .. } => {
                    if self.mark == Mark::Cleared
                        || self.confirmation == Confirmation::AwaitingEnter
                    {
                        *self = Self::default();
                    } else if self.cancelled {
                        self.mark = Mark::None;
                    }
                }
                _ => (),
            }
            events.push(event);
        }
    }
}

fn printable(event: &Event) -> bool {
    let Event::Key {
        pressed: true,
        key,
        modifiers,
        ..
    } = event
    else {
        return false;
    };
    !modifiers.ctrl && !modifiers.alt && !modifiers.mac_cmd && super::character(*key).is_some()
}

#[derive(Clone, Copy, Default)]
struct Stream {
    owner: Option<Id>,
    drawn: Option<Id>,
    handled: bool,
    composition: Composition,
}

impl Stream {
    fn key(ctx: &Context) -> Id {
        ctx.viewport_id().0.with("terminal-ime")
    }
    fn get(ctx: &Context) -> Self {
        let key = Self::key(ctx);
        ctx.data(|d| d.get_temp(key).unwrap_or_default())
    }
    fn store(self, ctx: &Context) {
        let key = Self::key(ctx);
        let install = ctx.data_mut(|d| {
            d.insert_temp(key, self);
            let installed = d.get_temp_mut_or_default::<bool>(Id::new("terminal-ime-filter"));
            !std::mem::replace(installed, true)
        });
        if install {
            ctx.on_begin_pass("terminal-ime", Arc::new(begin));
        }
    }
    fn process(&mut self, ctx: &Context, away: bool) {
        if self.handled {
            return;
        }
        if away {
            self.composition.leave();
        }
        ctx.input_mut(|i| self.composition.filter(&mut i.events));
        self.handled = true;
    }
}

// Find and other editors can draw before the grid. Check pointer transfers
// here, and window events even if no grid will draw in the unfocused pass.
fn begin(ctx: &Context) {
    let mut stream = Stream::get(ctx);
    if stream.owner.is_none() && !stream.composition.guarding() {
        return;
    }
    // TextEdit resolves pointer focus before reading the batch. Even IME
    // updates queued just before that click would reach its new recipient.
    let away = stream.owner.is_some_and(|id| {
        if ctx.memory(|m| m.focused() != Some(id)) {
            return true;
        }
        if !ctx.input(|i| i.pointer.button_pressed(PointerButton::Primary)) {
            return false;
        }
        let rect = ctx.read_response(id).map(|r| r.interact_rect);
        ctx.input(|i| {
            i.events.iter().any(|event| {
                matches!(event,
            Event::PointerButton{pos,pressed:true,button:PointerButton::Primary,..}
                if rect.is_none_or(|r|!r.contains(*pos)))
            })
        })
    });
    if away
        || stream.composition.guarding()
        || ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, Event::WindowFocused(false)))
        })
    {
        stream.process(ctx, away);
        stream.store(ctx);
    }
}

/// A shortcut can transfer focus after begin but before the new recipient
/// processes input. The linked chat is a text field, not another grid.
pub(in crate::terminal) fn before_input(ctx: &Context, grid: Option<Id>) {
    let mut stream = Stream::get(ctx);
    if grid.is_none() && stream.owner.is_none() {
        return;
    }
    stream.process(ctx, stream.owner != grid);
    stream.drawn = grid;
    stream.store(ctx);
}

/// Whether a composition may still bring its text: one that is cleared commits right after, or
/// was given up.
pub(in crate::terminal) fn unsettled(ctx: &Context) -> bool {
    Stream::get(ctx).composition.mark != Mark::None
}

/// Only a grid that actually saw input and retained keyboard focus can
/// carry its candidate forward. Return whether hidden panes need cleanup.
pub(super) fn finish(ctx: &Context) -> bool {
    let mut stream = Stream::get(ctx);
    if stream.owner.is_none() && !stream.handled {
        return false;
    }
    let drawn = stream.drawn.take();
    let current = drawn.filter(|id| ctx.input(|i| i.focused) && ctx.memory(|m| m.has_focus(*id)));
    if !stream.handled {
        // A shortcut hid the grid and no other terminal replaced it.
        stream.process(ctx, true);
    }
    if drawn.is_some() && current.is_none() {
        stream.composition.leave();
    }
    if current.is_none() && !stream.composition.guarding() {
        stream.composition = Composition::default();
    }
    let changed = current != stream.owner || current != drawn;
    stream.owner = current;
    stream.handled = false;
    stream.store(ctx);
    changed
}
