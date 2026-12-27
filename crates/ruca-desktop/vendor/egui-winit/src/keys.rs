//! Ruca: which keys of the window are not for the widget with the keyboard.
use egui::{Context, Id, Key, Modifiers};
use std::time::Duration;
use web_time::Instant;
use winit::event::Ime;

/// How long after a syllable the key that ended it may come. A person takes longer for the next.
const LIMIT: Duration = Duration::from_millis(100);

/// The Enter or Escape that ends what an input method composes neither submits nor closes
/// anything. winit keeps it back on macOS, where every key that comes is for the window. On Linux
/// it comes after the text, now and then in a later frame. On Windows it comes even before the
/// text, which a field would lose with it, and may come again after it.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Syllable {
    #[default]
    None,
    Open,
    /// Its text came, or was given up, and whether a frame has shown that.
    Ended(Instant, bool),
    /// This key ended it, and is still down.
    Taken(Key),
}

impl Syllable {
    pub fn on_ime(&mut self, ctx: &Context, ime: &Ime, now: Instant) {
        if ctx.os() == egui::os::OperatingSystem::Mac {
            return;
        }
        let ended = match ime {
            // Without a place for the cursor it is hidden.
            Ime::Preedit(text, _) if !text.is_empty() => {
                *self = Self::Open;
                return;
            }
            Ime::Commit(_) => matches!(self, Self::Open | Self::Ended(..)),
            Ime::Preedit(..) | Ime::Disabled => *self == Self::Open,
            Ime::Enabled => false,
        };
        if ended {
            *self = Self::Ended(now, false);
        }
    }

    /// A frame is through, however long it took with the key waiting behind it.
    pub fn drawn(&mut self, now: Instant) {
        if let Self::Ended(at, shown @ false) = self {
            (*at, *shown) = (now, true);
        }
    }

    /// Whether the window must not see this key.
    pub fn takes(
        &mut self,
        ctx: &Context,
        key: Key,
        pressed: bool,
        modifiers: Modifiers,
        now: Instant,
    ) -> bool {
        let open = *self == Self::Open;
        let ends = matches!(key, Key::Enter | Key::Escape);
        if !pressed {
            // The key that ends a syllable is pressed before any is let go after the text.
            if ends && !open || matches!(self, Self::Ended(..)) {
                *self = Self::None;
            }
            return false;
        }
        let ours = ends
            && match *self {
                Self::None => false,
                Self::Open => true,
                Self::Ended(at, _) => now.saturating_duration_since(at) < LIMIT,
                Self::Taken(taken) => taken == key,
            };
        let focused = ctx.memory(|m| m.focused());
        // A terminal has rules of its own, also where a field with its id was before.
        let field = focused.is_none_or(|id| egui::TextEdit::load_state(ctx, id).is_some())
            && !program_has_keys(ctx);
        let shift = modifiers.shift && !modifiers.command && !modifiers.ctrl && !modifiers.alt;
        let line = !open
            && key == Key::Enter
            && ctx
                .data(|d| d.get_temp::<(Id, bool)>(lines_key()))
                .is_some_and(|(id, plain)| {
                    focused == Some(id) && (shift || plain && modifiers.is_none())
                });
        let takes = ours && field && !line;
        *self = if takes {
            Self::Taken(key)
        } else if open && !ends {
            // Windows reports the letters it composes as well.
            Self::Open
        } else {
            Self::None
        };
        takes
    }
}

fn lines_key() -> Id {
    Id::new("enter-writes-a-line")
}

/// `field` has several lines: the Enter that ends a syllable goes on to write one, as it does in
/// other apps. With `plain` it does so without Shift, too.
pub fn writes_lines(ctx: &Context, field: Id, plain: bool) {
    ctx.data_mut(|d| d.insert_temp(lines_key(), (field, plain)));
}

fn program_key() -> Id {
    Id::new("keys-of-a-program")
}

/// `terminal` hands its keys to a program until the next frame, in which it says so again. For
/// the program the Menu key is not F10.
pub fn for_a_program(ctx: &Context, terminal: Id) {
    let frame = ctx.cumulative_frame_nr() + 1;
    ctx.data_mut(|d| d.insert_temp(program_key(), (terminal, frame)));
}

fn program_has_keys(ctx: &Context) -> bool {
    let program = ctx.data(|d| d.get_temp::<(Id, u64)>(program_key()));
    let frame = ctx.cumulative_frame_nr();
    program.is_some_and(|(id, at)| at == frame && ctx.memory(|m| m.has_focus(id)))
}

/// What the Menu key does, for which egui has no name: the same as Shift+F10.
pub fn menu(ctx: &Context) -> Option<[egui::Event; 2]> {
    (!program_has_keys(ctx)).then(|| {
        [true, false].map(|pressed| egui::Event::Key {
            key: Key::F10,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::SHIFT,
        })
    })
}
