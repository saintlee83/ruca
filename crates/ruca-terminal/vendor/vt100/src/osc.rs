//! vte recognizes BEL and ESC \ at the end of an OSC. Also accept the
//! C1 string terminator without splitting a Unicode title at a continuation
//! byte. Feed all other bytes to the regular parser unchanged.
use alloc::{borrow::Cow, vec::Vec};

#[derive(Default)]
pub(crate) enum Boundaries {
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
    pub(crate) fn feed<'a>(&mut self, bytes: &'a [u8]) -> Cow<'a, [u8]> {
        if bytes.is_empty()
            || (matches!(self, Self::Ground) && !bytes.contains(&0x1b))
        {
            return Cow::Borrowed(bytes);
        }
        let mut out = Vec::new();
        let mut start = 0;
        let mut end = bytes.len();
        if matches!(self, Self::Lead) {
            if bytes[0] == 0x9c {
                out.extend_from_slice(b"\x1b\\");
                *self = Self::Ground;
                start = 1;
            } else {
                out.push(0xc2);
                *self = Self::Continuations(1);
            }
        }
        let mut i = start;
        while i < end {
            let b = bytes[i];
            i += 1;
            match self {
                Self::Ground => {
                    if b == 0x1b {
                        *self = Self::Escape;
                    }
                    continue;
                }
                Self::Escape => {
                    // As in vte's Escape state, C0 controls do not
                    // consume the introducer except CAN and SUB.
                    match b {
                        b']' => *self = Self::String,
                        0x18 | 0x1a | 0x20..=0x7e => *self = Self::Ground,
                        _ => {}
                    }
                    continue;
                }
                Self::Continuations(left) if b & 0xc0 == 0x80 => {
                    *left -= 1;
                    if *left == 0 {
                        *self = Self::String;
                    }
                    continue;
                }
                _ => {}
            }
            *self = match b {
                0x07 | 0x18 | 0x1a => Self::Ground,
                0x1b => Self::Escape,
                0xc2 if i == end => {
                    end -= 1;
                    Self::Lead
                }
                0x9c | 0xc2 if b == 0x9c || bytes.get(i) == Some(&0x9c) => {
                    out.extend_from_slice(&bytes[start..i - 1]);
                    out.extend_from_slice(b"\x1b\\");
                    i += usize::from(b == 0xc2);
                    start = i;
                    Self::Ground
                }
                0xc2..=0xdf => Self::Continuations(1),
                0xe0..=0xef => Self::Continuations(2),
                0xf0..=0xf4 => Self::Continuations(3),
                _ => Self::String,
            };
        }
        if out.is_empty() {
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
    if matches!(boundaries, Boundaries::Lead) {
        result.to_mut().push(0xc2);
    }
    result
}
