//! Keep one terminal composition per viewport. A native commit, its
//! clearing event and the confirmation key can straddle several frames.
use eframe::egui::{Context, Event, Id, ImeEvent, Key, PointerButton, Rect};
use std::sync::Arc;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tail {
    #[default]
    None,
    // Ignore a late update or commit, but allow independent input.
    Pending,
    // A discarded candidate still owns its confirmation key.
    Candidate,
    // winit's Preedit("", None) is translated to Disabled, immediately
    // before Commit. The adapter emits a second Disabled after it.
    Cleared,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Stream {
    pub owner: Option<Id>,
    tail: Tail,
    pub transferred: bool,
}

impl Stream {
    fn key(ctx: &Context) -> Id {
        ctx.viewport_id().0.with("terminal-ime")
    }
    pub fn get(ctx: &Context) -> Self {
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
            // The next recipient may draw before the terminal, e.g. Find.
            ctx.on_begin_pass("terminal-ime", Arc::new(begin));
        }
    }

    pub fn finish(mut self, ctx: &Context, current: Option<Id>, ended: bool) {
        if !self.transferred && self.owner.is_none() && current.is_none() {
            return;
        }
        if !self.transferred && self.owner.is_some() && current.is_none() && !ended {
            // Keyboard navigation hid the old pane without another grid
            // taking its place. Guard the next pass's first recipient.
            self.tail = Tail::Pending;
        }
        self.owner = current.filter(|_| self.tail == Tail::None);
        self.transferred = false;
        if self.owner.is_some() || self.tail != Tail::None {
            self.store(ctx);
        } else {
            let key = Self::key(ctx);
            ctx.data_mut(|d| d.remove::<Self>(key));
        }
    }
}

// A printable press with no text partner is normally suppressed by
// Keyboard::key when the next event is IME. Keep that pairing intact.
fn paired(event: &Event) -> bool {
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

fn transfer(event: &Event, rect: Option<Rect>) -> bool {
    match event {
        Event::WindowFocused(false) => true,
        Event::PointerButton {
            pos,
            pressed: true,
            button: PointerButton::Primary,
            ..
        } => rect.is_some_and(|r| !r.contains(*pos)),
        _ => false,
    }
}

fn begin(ctx: &Context) {
    let stream = Stream::get(ctx);
    if stream.owner.is_none() && stream.tail == Tail::None {
        return;
    }
    let rect = stream
        .owner
        .and_then(|id| ctx.read_response(id))
        .map(|r| r.interact_rect);
    let away = stream
        .owner
        .is_some_and(|id| ctx.memory(|m| m.focused() != Some(id)));
    route(ctx, stream, away, rect);
}

/// A shortcut can change focus after the pass began, before either
/// terminal has had a chance to see this batch.
pub(in crate::terminal) fn before_input(ctx: &Context, field: Id) {
    let stream = Stream::get(ctx);
    if !stream.transferred {
        route(
            ctx,
            stream,
            stream.owner.is_some_and(|id| id != field),
            None,
        );
    }
}

fn route(ctx: &Context, mut stream: Stream, away: bool, rect: Option<Rect>) {
    let mut active = stream.owner.is_some();
    if away {
        stream.tail = Tail::Pending;
        active = false;
    }
    if !away
        && !ctx.input(|i| {
            !i.events.is_empty()
                && (stream.tail != Tail::None || i.events.iter().any(|e| transfer(e, rect)))
        })
    {
        return;
    }
    stream.transferred = true;
    let mut after_commit = false;
    ctx.input_mut(|input| {
        let mut events = std::mem::take(&mut input.events).into_iter().peekable();
        let mut kept = Vec::with_capacity(events.len());
        while let Some(event) = events.next() {
            if transfer(&event, rect) && active {
                stream.tail = Tail::Pending;
                active = false;
            }
            let stale_partner = stream.tail != Tail::None
                && matches!(
                    events.peek(),
                    Some(Event::Ime(
                        ImeEvent::Preedit(_) | ImeEvent::Commit(_) | ImeEvent::Disabled
                    ))
                );
            if stale_partner && paired(&event) {
                continue;
            }
            match &event {
                Event::Ime(ImeEvent::Enabled) => {
                    stream.tail = Tail::None;
                    after_commit = false;
                    active = false;
                }
                Event::Ime(ImeEvent::Preedit(_)) if stream.tail != Tail::None => {
                    stream.tail = Tail::Candidate;
                    continue;
                }
                Event::Ime(ImeEvent::Disabled) if stream.tail != Tail::None => {
                    stream.tail = Tail::Cleared;
                    continue;
                }
                Event::Ime(ImeEvent::Commit(_)) if stream.tail != Tail::None => {
                    stream.tail = Tail::None;
                    after_commit = true;
                    continue;
                }
                Event::Ime(ImeEvent::Commit(_)) => {
                    active = false;
                    after_commit = false;
                }
                // Disabled alone can be the adapter's pre-commit clear.
                Event::Ime(ImeEvent::Disabled) => after_commit = false,
                Event::Ime(ImeEvent::Preedit(_)) => active = true,
                Event::Key {
                    key: Key::Enter,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.is_none()
                    && (after_commit || stale_partner || stream.tail == Tail::Candidate) =>
                {
                    continue;
                }
                Event::Text(_)
                | Event::Paste(_)
                | Event::Cut
                | Event::Key { pressed: true, .. } => {
                    after_commit = false;
                    stream.tail = match stream.tail {
                        Tail::Candidate => Tail::Pending,
                        Tail::Cleared => Tail::None,
                        other => other,
                    };
                }
                _ => (),
            }
            kept.push(event);
        }
        input.events = kept;
    });
    stream.store(ctx);
}
