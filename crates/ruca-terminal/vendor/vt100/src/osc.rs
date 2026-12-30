//! vte recognizes BEL and ESC \ at the end of an OSC. Also accept the
//! C1 string terminator without splitting a Unicode title at a continuation
//! byte. Feed all other bytes to the regular parser unchanged.
use alloc::{borrow::Cow, vec::Vec};

/// How much of a clipboard write (OSC 52) is kept, its number and separators
/// included. One that reaches it was cut.
pub(crate) const MAX_COPY: usize = 1024 * 1024;
/// The same for every other OSC, as vte does without std.
const MAX_OSC: usize = 1024;

/// Finds the ends of OSC strings, and bounds what vte collects of one: a
/// program may never end it.
#[derive(Default)]
pub(crate) struct Boundaries {
    state: State,
    /// The length of the string so far, without controls, which vte skips.
    len: usize,
    /// Whether the string starts as a clipboard write.
    copy: bool,
    /// Whether it starts as a link.
    link: bool,
}

#[derive(Default)]
enum State {
    #[default]
    Ground,
    Escape,
    String,
    // Expected UTF-8 continuation bytes in a string.
    Continuations(u8),
    // A final C2 might start U+009C in the next read.
    Lead,
}

impl Boundaries {
    /// Counts a byte of a string. False when it is over the limit.
    fn fits(&mut self, b: u8) -> bool {
        if let Some(c) = b"52;".get(self.len) {
            self.copy = b == *c && (self.len == 0 || self.copy);
        }
        if let Some(c) = b"8;".get(self.len) {
            self.link = b == *c && (self.len == 0 || self.link);
        }
        self.len += 1;
        self.len
            <= match (self.copy, self.link) {
                (true, _) => MAX_COPY,
                (_, true) => crate::links::MAX_LINK,
                _ => MAX_OSC,
            }
    }

    pub(crate) fn feed<'a>(&mut self, bytes: &'a [u8]) -> Cow<'a, [u8]> {
        if bytes.is_empty()
            || (matches!(self.state, State::Ground) && !bytes.contains(&0x1b))
        {
            return Cow::Borrowed(bytes);
        }
        let mut out = Vec::new();
        let mut start = 0;
        let mut end = bytes.len();
        if matches!(self.state, State::Lead) {
            if bytes[0] == 0x9c {
                out.extend_from_slice(b"\x1b\\");
                self.state = State::Ground;
                start = 1;
            } else {
                if self.fits(0xc2) {
                    out.push(0xc2);
                }
                self.state = State::Continuations(1);
            }
        }
        let mut i = start;
        while i < end {
            let b = bytes[i];
            i += 1;
            match &mut self.state {
                State::Ground => {
                    if b == 0x1b {
                        self.state = State::Escape;
                    }
                    continue;
                }
                State::Escape => {
                    // As in vte's Escape state, C0 controls do not
                    // consume the introducer except CAN and SUB.
                    match b {
                        b']' => {
                            *self = Self {
                                state: State::String,
                                ..Self::default()
                            }
                        }
                        0x18 | 0x1a | 0x20..=0x7e => {
                            self.state = State::Ground;
                        }
                        _ => {}
                    }
                    continue;
                }
                State::Continuations(left) if b & 0xc0 == 0x80 => {
                    *left -= 1;
                    if *left == 0 {
                        self.state = State::String;
                    }
                }
                _ => {
                    self.state = match b {
                        0x07 | 0x18 | 0x1a => State::Ground,
                        0x1b => State::Escape,
                        0xc2 if i == end => {
                            end -= 1;
                            State::Lead
                        }
                        0x9c | 0xc2
                            if b == 0x9c || bytes.get(i) == Some(&0x9c) =>
                        {
                            out.extend_from_slice(&bytes[start..i - 1]);
                            out.extend_from_slice(b"\x1b\\");
                            i += usize::from(b == 0xc2);
                            start = i;
                            State::Ground
                        }
                        0xc2..=0xdf => State::Continuations(1),
                        0xe0..=0xef => State::Continuations(2),
                        0xf0..=0xf4 => State::Continuations(3),
                        _ => State::String,
                    };
                    if !matches!(
                        self.state,
                        State::String | State::Continuations(_)
                    ) {
                        continue;
                    }
                }
            }
            if b >= 0x20 && !self.fits(b) {
                out.extend_from_slice(&bytes[start..i - 1]);
                start = i;
            }
        }
        if out.is_empty() && start == 0 {
            Cow::Borrowed(&bytes[..end])
        } else {
            out.extend_from_slice(&bytes[start..end]);
            Cow::Owned(out)
        }
    }
}

/// Use the same OSC boundaries for a complete transcript as for live reads.
/// Raw logs and ordinary text require no rewriting.
#[must_use]
pub fn normalize_osc_terminators(bytes: &[u8]) -> Cow<'_, [u8]> {
    if !bytes.contains(&0x9c) {
        return Cow::Borrowed(bytes);
    }
    let mut boundaries = Boundaries::default();
    let mut result = boundaries.feed(bytes);
    if matches!(boundaries.state, State::Lead) {
        result.to_mut().push(0xc2);
    }
    result
}

/// Printable characters and line feeds completed in `next`, continuing
/// the same terminal stream as `before`. The parser retains any partial
/// UTF-8 character and terminal command across the boundary.
#[must_use]
pub fn printed_after(before: &[u8], next: &[u8]) -> alloc::string::String {
    struct Discard;
    impl vte::Perform for Discard {}

    struct Text(alloc::string::String);
    impl vte::Perform for Text {
        fn print(&mut self, c: char) {
            self.0.push(c);
        }

        fn execute(&mut self, byte: u8) {
            if byte == b'\n' {
                self.0.push('\n');
            }
        }
    }

    let mut parser = vte::Parser::new();
    let mut boundaries = Boundaries::default();
    let mut text = Text(alloc::string::String::new());
    parser.advance(&mut Discard, &boundaries.feed(before));
    let normalized = boundaries.feed(next);
    let mut rest = normalized.as_ref();
    // Finish a split scalar without letting the decoder's four-byte
    // scratch buffer also consume a following ASCII byte and UTF-8 lead.
    for _ in 0..3 {
        if !matches!(rest.first(), Some(0x80..=0xbf)) {
            break;
        }
        parser.advance(&mut text, &rest[..1]);
        rest = &rest[1..];
    }
    parser.advance(&mut text, rest);
    text.0
}
