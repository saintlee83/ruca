//! Encode the keyboard events supplied by egui for the negotiated kitty mode.
//! See the [kitty keyboard protocol](https://sw.kovidgoyal.net/kitty/keyboard-protocol/).
pub(super) mod ime;
use super::{key_char, key_input};
use eframe::egui::{Event, Id, ImeEvent, Key, Modifiers};
use ruca_terminal::KeyboardModes as Flags;
use std::fmt::Write as _;

#[derive(Clone, Copy)]
pub(super) struct Mode {
    pub flags: u8,
    pub application_cursor: bool,
    /// macOS can either compose a character with Option or forward Alt.
    pub option_as_alt: bool,
}

impl Mode {
    fn enabled(self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    /// An IME commit can carry several code points and have no keyboard key.
    pub(super) fn text(self, text: &str) -> Vec<u8> {
        if self.enabled(Flags::ALL_KEYS) && self.enabled(Flags::ASSOCIATED_TEXT) {
            let mut bytes = String::from("\x1b[0");
            if !append_text(&mut bytes, text) {
                return vec![];
            }
            bytes.push('u');
            bytes.into_bytes()
        } else {
            text.as_bytes().to_vec()
        }
    }
}

/// Only send a release for a press this pane reported. An application command,
/// paste, selection copy or IME might have consumed the corresponding press.
#[derive(Default)]
pub(super) struct Keyboard {
    /// The last frame in which this grid processed its own input in order.
    pub(super) input_frame: u64,
    held: Vec<Held>,
    flags: u8,
}

struct Held {
    key: Key,
    physical_key: Option<Key>,
    code: Code,
}

impl Held {
    fn matches(&self, key: Key, physical: Option<Key>) -> bool {
        match (self.physical_key, physical) {
            (Some(a), Some(b)) => a == b,
            _ => self.key == key,
        }
    }
}

impl crate::Desktop {
    /// Tabs and whole workspaces can leave the screen while a key is held.
    /// Forget releases they missed, without sending input to a hidden PTY.
    pub(crate) fn finish_terminal_keys(&mut self, ctx: &eframe::egui::Context) {
        let frame = ctx.cumulative_frame_nr();
        let previous = ime::owner(ctx);
        let focused = ctx.memory(|m| m.focused());
        let mut current = None;
        let mut ended = false;
        ctx.input(|input| {
            let events = &input.raw.events;
            if previous.is_none()
                && !events.iter().any(|e| {
                    matches!(
                        e,
                        Event::Key { pressed: false, .. }
                            | Event::WindowFocused(false)
                            | Event::Ime(_)
                    )
                })
            {
                return;
            }
            // An explicit start also supersedes the previous owner, even
            // if the first candidate will arrive in a separate frame.
            let focused = focused.filter(|_| input.focused);
            let blur = events
                .iter()
                .any(|event| matches!(event, Event::WindowFocused(false)));
            ended = events.iter().any(|event| match event {
                Event::Ime(ImeEvent::Enabled | ImeEvent::Commit(_) | ImeEvent::Disabled) => true,
                // Plain input in the *same* field after a blank prediction
                // must not arm cancellation for a future unrelated commit.
                Event::Text(_) | Event::Paste(_) => previous == focused && !blur,
                _ => false,
            });
            let continuing = previous.filter(|_| !ended && !blur);
            for split in self
                .benches
                .values_mut()
                .flat_map(|tabs| tabs.terminals_mut())
            {
                split.release_hidden_keys(frame, events, focused, continuing, &mut current);
            }
        });
        ime::finish(ctx, previous, current, ended);
    }
}

impl crate::split::Split<super::Terminal> {
    // Visit in place so releasing a key never allocates a list of terminal panes.
    fn release_hidden_keys(
        &mut self,
        frame: u64,
        events: &[Event],
        focused: Option<Id>,
        continuing: Option<Id>,
        current: &mut Option<Id>,
    ) {
        match self {
            Self::Branch { first, second, .. } => {
                first.release_hidden_keys(frame, events, focused, continuing, current);
                second.release_hidden_keys(frame, events, focused, continuing, current);
            }
            Self::Leaf(pane) => {
                // The first side of a split can lose focus after it drew.
                // A hidden tab does not draw at all.
                if pane.keyboard.input_frame == frame && focused == Some(pane.input_id()) {
                    // Some IMEs first send an empty preedit, then commit in
                    // the next frame. An empty string alone is not a blur.
                    if !pane.preedit.is_empty() || continuing == focused {
                        *current = focused;
                    }
                } else {
                    pane.preedit.clear();
                }
                let keyboard = &mut pane.keyboard;
                // A focused pane may already have pressed the key again after
                // its release in this same frame. Its final state is authoritative.
                if keyboard.input_frame != frame {
                    keyboard.held.retain(|held| {
                        !events.iter().any(|event| match event {
                            Event::WindowFocused(false) => true,
                            Event::Key {
                                key,
                                physical_key,
                                pressed: false,
                                ..
                            } => held.matches(*key, *physical_key),
                            _ => false,
                        })
                    });
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Code {
    number: u32,
    suffix: char,
    shifted: Option<char>,
    physical: Option<char>,
}

impl Code {
    fn function(key: Key) -> Option<Self> {
        let (number, suffix) = match key {
            Key::ArrowUp => (1, 'A'),
            Key::ArrowDown => (1, 'B'),
            Key::ArrowRight => (1, 'C'),
            Key::ArrowLeft => (1, 'D'),
            Key::Home => (1, 'H'),
            Key::End => (1, 'F'),
            Key::Escape => (27, 'u'),
            Key::Enter => (13, 'u'),
            Key::Tab => (9, 'u'),
            Key::Backspace => (127, 'u'),
            Key::Insert => (2, '~'),
            Key::Delete => (3, '~'),
            Key::PageUp => (5, '~'),
            Key::PageDown => (6, '~'),
            Key::F1 => (1, 'P'),
            Key::F2 => (1, 'Q'),
            // CSI R is a cursor position report.
            Key::F3 => (13, '~'),
            Key::F4 => (1, 'S'),
            _ => match key.name().strip_prefix('F')?.parse::<u32>().ok()? {
                f @ 5..=12 => ([15, 17, 18, 19, 20, 21, 23, 24][(f - 5) as usize], '~'),
                f @ 13..=35 => (57376 + f - 13, 'u'),
                _ => return None,
            },
        };
        Some(Self {
            number,
            suffix,
            shifted: None,
            physical: None,
        })
    }

    fn printable(key: Key, physical: Option<Key>, shift: bool, text: Option<&str>) -> Option<Self> {
        let logical = character(key)?;
        let physical = physical.and_then(character);
        let typed = text.and_then(|s| {
            let mut chars = s.chars();
            let c = chars.next()?;
            (chars.next().is_none() && !c.is_control()).then_some(c)
        });
        let shifted_symbol = shift
            && matches!(
                key,
                Key::Plus
                    | Key::OpenCurlyBracket
                    | Key::CloseCurlyBracket
                    | Key::Exclamationmark
                    | Key::Colon
                    | Key::Questionmark
                    | Key::Pipe
            );
        // egui can fall back to a physical key for non-Latin input. Prefer
        // the actual printable scalar when the OS supplied one.
        let base = match typed {
            Some(c) if !c.is_ascii() => c.to_lowercase().next()?,
            _ if shifted_symbol => physical.unwrap_or(logical),
            _ => logical,
        };
        let shifted = if shift {
            typed
                .or_else(|| {
                    if shifted_symbol {
                        Some(logical)
                    } else {
                        key_char(key, true)
                    }
                })
                .filter(|&v| v != base)
        } else {
            None
        };
        Some(Self {
            number: base as u32,
            suffix: 'u',
            shifted,
            physical: physical.filter(|&v| v != base),
        })
    }

    fn encode(self, mode: Mode, modifiers: Modifiers, kind: u8, text: Option<&str>) -> Vec<u8> {
        let mods = 1
            + u8::from(modifiers.shift)
            + 2 * u8::from(modifiers.alt)
            + 4 * u8::from(modifiers.ctrl);
        let event = mode.enabled(Flags::EVENT_TYPES) && kind != 1;
        let mut result = String::from("\x1b[");
        if self.number != 1 || mods != 1 || event {
            write!(result, "{}", self.number).unwrap();
        }
        if mode.enabled(Flags::ALTERNATE_KEYS) {
            let shifted = self.shifted.filter(|_| modifiers.shift);
            if shifted.is_some() || self.physical.is_some() {
                result.push(':');
                if let Some(c) = shifted {
                    write!(result, "{}", c as u32).unwrap();
                }
                if let Some(c) = self.physical {
                    write!(result, ":{}", c as u32).unwrap();
                }
            }
        }
        if mods != 1 || event {
            write!(result, ";{mods}").unwrap();
            if event {
                write!(result, ":{kind}").unwrap();
            }
        }
        if mode.enabled(Flags::ALL_KEYS)
            && mode.enabled(Flags::ASSOCIATED_TEXT)
            && let Some(text) = text
        {
            append_text(&mut result, text);
        }
        result.push(self.suffix);
        result.into_bytes()
    }
}

/// The modifier field may be empty. A text-only report still needs both separators.
fn append_text(result: &mut String, text: &str) -> bool {
    let mut codes = text.chars().filter(|c| !c.is_control());
    let Some(first) = codes.next() else {
        return false;
    };
    if !result.contains(';') {
        result.push(';');
    }
    write!(result, ";{}", first as u32).unwrap();
    for c in codes {
        write!(result, ":{}", c as u32).unwrap();
    }
    true
}

fn character(key: Key) -> Option<char> {
    match key {
        Key::Space => Some(' '),
        Key::Quote => Some('\''),
        Key::Minus => Some('-'),
        _ => key_char(key, false),
    }
}

impl Keyboard {
    pub(super) fn clear(&mut self) {
        self.held.clear();
    }

    /// egui-winit emits the matching Text immediately after its printable
    /// key. Take just that partner, leaving IME, Paste and later input alone.
    pub(super) fn key(
        &mut self,
        event: Event,
        following: &mut std::iter::Peekable<impl Iterator<Item = Event>>,
        mode: Mode,
    ) -> Vec<u8> {
        let Event::Key {
            key,
            physical_key,
            pressed,
            repeat,
            modifiers: m,
        } = event
        else {
            return vec![];
        };
        if self.flags != mode.flags {
            self.clear();
            self.flags = mode.flags;
        }
        let held = self
            .held
            .iter()
            .position(|held| held.matches(key, physical_key))
            .map(|i| self.held.swap_remove(i).code);
        if !pressed {
            return held
                .map(|code| code.encode(mode, m, 3, None))
                .unwrap_or_default();
        }
        if m.mac_cmd {
            return vec![];
        }
        let all = mode.enabled(Flags::ALL_KEYS);
        let enhanced = all || mode.enabled(Flags::DISAMBIGUATE);
        let events = mode.enabled(Flags::EVENT_TYPES);
        // Event reporting can be requested independently. Non-text shortcuts
        // need an encoded press to track subsequent repeats and releases.
        let report = enhanced || events;
        let kind = if repeat { 2 } else { 1 };
        let mut text = None;
        let code = if let Some(code) = Code::function(key) {
            if !report && key == Key::Enter && m.shift && !m.alt && !m.ctrl {
                return b"\x1b\r".to_vec();
            }
            let plain = !m.ctrl && !m.shift && !m.alt;
            if !report
                || (!all && plain && matches!(key, Key::Enter | Key::Tab | Key::Backspace))
                || (!enhanced && plain && key == Key::Escape)
            {
                return key_input(key, m, mode.application_cursor);
            }
            code
        } else {
            let Some(base) = character(key) else {
                return vec![];
            };
            if !m.ctrl
                && matches!(following.peek(), Some(Event::Text(_)))
                && let Some(Event::Text(partner)) = following.next()
            {
                text = Some(partner);
            }
            if !m.ctrl
                && !m.alt
                && text.is_none()
                && matches!(following.peek(), Some(Event::Ime(_)))
            {
                return vec![];
            }
            if m.alt && !m.ctrl && cfg!(target_os = "macos") && !mode.option_as_alt {
                return text.map(|s| mode.text(&s)).unwrap_or_default();
            }
            if m.alt && mode.option_as_alt && !m.ctrl {
                text = None;
                if !report {
                    return vec![
                        0x1b,
                        if m.shift {
                            base.to_ascii_uppercase()
                        } else {
                            base
                        } as u8,
                    ];
                }
            }
            if !all && !m.ctrl && (!m.alt || !report) {
                return text.map(|s| s.into_bytes()).unwrap_or_default();
            }
            if !report {
                return key_input(key, m, mode.application_cursor);
            }
            let Some(code) = Code::printable(key, physical_key, m.shift, text.as_deref()) else {
                return vec![];
            };
            code
        };
        if events && (all || !matches!(key, Key::Enter | Key::Tab | Key::Backspace)) {
            self.held.push(Held {
                key,
                physical_key,
                code,
            });
        }
        code.encode(mode, m, kind, text.as_deref())
    }

    /// Only actual Ctrl+C/X presses reach the PTY. A menu command, dedicated
    /// Copy key, macOS Command+C or Windows Ctrl+Insert must not interrupt a shell.
    pub(super) fn control(&mut self, action: &Event, mut source: Event, mode: Mode) -> Vec<u8> {
        let Event::Key {
            key,
            physical_key,
            modifiers,
            pressed: true,
            repeat,
        } = &mut source
        else {
            return vec![];
        };
        if modifiers.mac_cmd
            || !modifiers.ctrl
            || !matches!((action, *key), (Event::Copy, Key::C) | (Event::Cut, Key::X))
        {
            return vec![];
        }
        *repeat |= self.flags == mode.flags
            && self
                .held
                .iter()
                .any(|held| held.matches(*key, *physical_key));
        self.key(source, &mut std::iter::empty().peekable(), mode)
    }
}

#[cfg(test)]
mod tests;
