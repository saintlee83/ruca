//! Pictures that programs print: Sixel, iTerm2's OSC 1337 and kitty's graphics
//! protocol. This crate only takes their strings out of the text, and keeps the
//! cells that a picture was given. What a string says is for its embedder.
use alloc::{sync::Arc, vec::Vec};
use core::any::Any;

/// The most bytes of one string that are kept, the base64 of 8 MiB, as in
/// Orca. Of a longer one nothing is.
const MAX_STRING: usize = 8 * 1024 * 1024 / 3 * 4;
/// The most bytes that name a picture before its data.
const MAX_HEAD: usize = 4096;

/// The protocol of a picture's string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureString {
    /// The parameters of the DCS, a `q` and the data.
    Sixel,
    /// What follows `1337;`, from `File=`, `MultipartFile=`, `FilePart=` or
    /// `FileEnd` on.
    Iterm,
    /// What follows the `G` of the APC.
    Kitty,
}

const ITERM: [&[u8]; 4] = [
    b"]1337;File=",
    b"]1337;MultipartFile=",
    b"]1337;FilePart=",
    b"]1337;FileEnd",
];

/// The string that begins with `start`, the bytes after an ESC, or an error
/// when none does. `Ok(None)` waits for more.
fn starts(start: &[u8]) -> Result<Option<PictureString>, ()> {
    match start {
        // Most sequences, so this comes first.
        [first, ..] if !matches!(first, b'P' | b']' | b'_') => Err(()),
        [b'_', b'G'] => Ok(Some(PictureString::Kitty)),
        [b'P', params @ .., b'q']
            if params.iter().all(|b| b.is_ascii_digit() || *b == b';') =>
        {
            Ok(Some(PictureString::Sixel))
        }
        [b'_'] => Ok(None),
        [b'P', params @ ..]
            if params.len() < 32
                && params
                    .iter()
                    .all(|b| b.is_ascii_digit() || *b == b';') =>
        {
            Ok(None)
        }
        _ if ITERM.contains(&start) => Ok(Some(PictureString::Iterm)),
        _ if ITERM.iter().any(|name| name.starts_with(start)) => Ok(None),
        _ => Err(()),
    }
}

/// What became of the bytes that [`Pictures::feed`] took.
pub enum Taken {
    /// They are for the parser.
    Text,
    /// They belong to the string of a picture.
    Data,
    /// The string ends here.
    Picture(PictureString, Vec<u8>),
}

/// Takes the data of pictures out of the output. It can be long, may never end,
/// and vte keeps no APC. The parser gets what is before and after the data, and
/// is in the same string meanwhile. So a broken one hides what it always did,
/// and whoever prints between the parts of a picture does not turn the rest of
/// it into text.
#[derive(Default)]
pub struct Pictures {
    state: State,
    /// The string so far, or what follows the ESC that may start one.
    data: Vec<u8>,
    /// Whether an iTerm2 string still names the picture.
    head: bool,
    /// Whether the string is too long, or its start was missed.
    dropped: bool,
}

#[derive(Default)]
enum State {
    #[default]
    Text,
    Start,
    /// None for the rest of one whose start was missed.
    String(Option<PictureString>),
}

/// Whether `b` can be a part of the data. With another byte there is no
/// picture.
fn is_data(kind: Option<PictureString>, b: u8) -> bool {
    let base64 = b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=');
    matches!(b, b'\n' | b'\r')
        || match kind {
            // What means nothing in it is left out.
            Some(PictureString::Sixel) => matches!(b, b' '..=b'~'),
            Some(PictureString::Iterm) => base64,
            // With what stands before the data.
            Some(PictureString::Kitty) => {
                base64 || matches!(b, b',' | b'-' | b';' | b'_')
            }
            None => {
                base64 || matches!(b, b'!'..=b'$' | b'-' | b';' | b'?'..=b'~')
            }
        }
}

/// How many bytes at the start are the rest of a picture's string, in output
/// from the middle of what a program printed.
#[must_use]
pub fn picture_rest(bytes: &[u8]) -> usize {
    let end = bytes.iter().position(|b| !is_data(None, *b));
    let end = end.unwrap_or(bytes.len());
    let mut lines = bytes[..end].split(|b| *b == b'\n');
    match &bytes[end..] {
        [0x9c, ..] => end + 1,
        [0x1b, b'\\', ..] => end + 2,
        // A bell also rings after a list of words.
        [0x07, ..] if !bytes[..end].contains(&b'\n') => end + 1,
        // No line of text goes on for so long without a space.
        _ if lines.any(|line| line.len() >= MAX_HEAD) => end,
        _ => 0,
    }
}

impl Pictures {
    /// For output from the middle of what a program printed.
    pub fn starting_in(bytes: &[u8]) -> Self {
        Self {
            state: if picture_rest(bytes) > 0 {
                State::String(None)
            } else {
                State::Text
            },
            dropped: true,
            ..Self::default()
        }
    }

    /// Takes the first of `bytes`, and says how many.
    pub fn feed(&mut self, bytes: &[u8]) -> (usize, Taken) {
        if let State::String(kind) = self.state {
            return self.string(kind, bytes);
        }
        let mut at = 0;
        while at < bytes.len() {
            if matches!(self.state, State::Text) {
                let rest = &bytes[at..];
                let Some(esc) = rest.iter().position(|b| *b == 0x1b) else {
                    break;
                };
                self.state = State::Start;
                self.data.clear();
                at += esc + 1;
                continue;
            }
            self.data.push(bytes[at]);
            match starts(&self.data) {
                Ok(None) => at += 1,
                Ok(Some(kind)) => {
                    match kind {
                        PictureString::Sixel => drop(self.data.drain(..1)),
                        PictureString::Iterm => drop(self.data.drain(..6)),
                        PictureString::Kitty => self.data.clear(),
                    }
                    self.head = kind == PictureString::Iterm
                        && !self.data.starts_with(b"FilePart=");
                    self.state = State::String(Some(kind));
                    self.dropped = false;
                    return (at + 1, Taken::Text);
                }
                // This byte may be the next ESC.
                Err(()) => self.state = State::Text,
            }
        }
        (bytes.len(), Taken::Text)
    }

    fn string(
        &mut self,
        kind: Option<PictureString>,
        bytes: &[u8],
    ) -> (usize, Taken) {
        let mut from = 0;
        for b in bytes.iter().take_while(|b| matches!(b, b' '..=b'~')) {
            if !self.head || self.data.len() >= MAX_HEAD {
                break;
            }
            self.data.push(*b);
            self.head = *b != b':';
            from += 1;
        }
        let mut end = from;
        if !self.head {
            end += bytes[from..]
                .iter()
                .take_while(|b| is_data(kind, **b))
                .count();
        }
        if self.data.len() + end - from > MAX_STRING {
            self.dropped = true;
        }
        if self.dropped {
            self.data = Vec::new();
        } else {
            self.data.extend_from_slice(&bytes[from..end]);
        }
        let Some(b) = bytes.get(end) else {
            return (end, Taken::Data);
        };
        self.state = State::Text;
        let data = core::mem::take(&mut self.data);
        // As for the parser, which this byte is left to.
        let ends = match b {
            0x1b => true,
            0x07 => matches!(kind, None | Some(PictureString::Iterm)),
            0x9c => kind != Some(PictureString::Kitty),
            _ => false,
        };
        match kind {
            Some(kind) if ends && !self.dropped => {
                (end, Taken::Picture(kind, data))
            }
            // The parser is in no string there, so only an ESC is left to it.
            None if ends && *b != 0x1b => (end + 1, Taken::Data),
            _ => (end, Taken::Data),
        }
    }
}

/// Some of the cells of a picture, in one row.
#[derive(Clone, Debug)]
pub struct Strip {
    /// What [`Screen::put_picture`](crate::Screen::put_picture) was given.
    pub picture: Arc<dyn Any + Send + Sync>,
    /// The first column on the screen. The strip may go on past the last one.
    pub col: u16,
    /// How many columns.
    pub cols: u16,
    /// Which cell of the picture stands in the first column: its row and its
    /// column.
    pub cell: (u16, u16),
}

/// Where a picture leaves the cursor. Without `Home` it starts at the cursor,
/// and scrolls the screen where it needs more rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureCursor {
    /// In its last row, behind it.
    Behind,
    /// In its last row, in the column of its first cell.
    Below,
    /// On the text where it was.
    Stay,
    /// The picture stands at the top left without scrolling. The cursor stays.
    Home,
}

/// The pictures of a row. No two strips share a column.
#[derive(Clone, Debug, Default)]
pub struct Strips(Vec<Strip>);

impl Strips {
    pub fn iter(&self) -> core::slice::Iter<'_, Strip> {
        self.0.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0 = Vec::new();
    }

    /// Makes `col` the first column of the strip that stands in it.
    fn split(&mut self, col: u16) {
        let crossing = |s: &&mut Strip| {
            s.col < col && col < s.col.saturating_add(s.cols)
        };
        if let Some(strip) = self.0.iter_mut().find(crossing) {
            let left = col - strip.col;
            let mut right = strip.clone();
            right.col = col;
            right.cols -= left;
            right.cell.1 += left;
            strip.cols = left;
            self.0.push(right);
        }
    }

    /// The cells of these columns were written or cleared.
    pub fn cut(&mut self, from: u16, to: u16) {
        if self.0.is_empty() {
            return;
        }
        self.split(from);
        self.split(to);
        self.0.retain(|s| s.col < from || s.col >= to);
    }

    pub fn add(&mut self, strip: Strip) {
        self.cut(strip.col, strip.col.saturating_add(strip.cols));
        self.0.push(strip);
    }

    /// `count` cells were put in at `at` in a row of `cols`.
    pub fn insert(&mut self, at: u16, count: u16, cols: u16) {
        if self.0.is_empty() {
            return;
        }
        self.split(at);
        self.shift(|s| {
            let count = if s.col >= at { count } else { 0 };
            s.col.checked_add(count).filter(|col| *col < cols)
        });
    }

    /// These cells were taken out.
    pub fn remove(&mut self, from: u16, to: u16) {
        self.cut(from, to);
        self.shift(|s| {
            Some(if s.col >= to {
                s.col - (to - from)
            } else {
                s.col
            })
        });
    }

    /// The strips at the rows and columns that `to` gives their columns, cut
    /// where these do not stay side by side.
    pub fn moved(
        &self,
        to: impl Fn(u16) -> Option<(usize, usize)>,
    ) -> Vec<(usize, Strip)> {
        let mut moved: Vec<(usize, Strip)> = Vec::new();
        for strip in &self.0 {
            let mut next = None;
            for at in 0..strip.cols {
                let place = strip.col.checked_add(at).and_then(&to);
                let Some((row, col)) = place else { break };
                match moved.last_mut() {
                    Some((_, piece)) if next == Some((row, col)) => {
                        piece.cols += 1;
                    }
                    _ => {
                        let Ok(col) = u16::try_from(col) else { break };
                        let piece = Strip {
                            picture: strip.picture.clone(),
                            col,
                            cols: 1,
                            cell: (strip.cell.0, strip.cell.1 + at),
                        };
                        moved.push((row, piece));
                    }
                }
                next = Some((row, col + 1));
            }
        }
        moved
    }

    /// Moves every strip to the column that `to` names, or drops it.
    fn shift(&mut self, to: impl Fn(&Strip) -> Option<u16>) {
        self.0.retain_mut(|s| {
            to(s).is_some_and(|col| {
                s.col = col;
                true
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The columns of the strips, and the columns of the picture they show.
    fn shown(strips: &Strips) -> Vec<(u16, u16, u16)> {
        let mut shown: Vec<_> =
            strips.iter().map(|s| (s.col, s.cols, s.cell.1)).collect();
        shown.sort_unstable();
        shown
    }

    fn strips() -> Strips {
        let mut strips = Strips::default();
        strips.add(Strip {
            picture: Arc::new(()),
            col: 2,
            cols: 6,
            cell: (0, 0),
        });
        strips
    }

    #[test]
    fn a_strip_keeps_the_cells_that_nothing_took() {
        let mut row = strips();
        row.cut(4, 5);
        assert_eq!(shown(&row), [(2, 2, 0), (5, 3, 3)]);
        row.cut(0, 3);
        assert_eq!(shown(&row), [(3, 1, 1), (5, 3, 3)]);
        row.cut(0, u16::MAX);
        assert!(row.is_empty());

        let mut row = strips();
        row.insert(4, 3, 20);
        assert_eq!(shown(&row), [(2, 2, 0), (7, 4, 2)]);
        row.remove(1, 8);
        assert_eq!(shown(&row), [(1, 3, 3)]);
        row.insert(0, 5, 6);
        assert!(row.is_empty());
    }

    #[test]
    fn a_new_picture_takes_the_cells_of_the_one_before() {
        let mut row = strips();
        row.add(Strip {
            picture: Arc::new(()),
            col: 5,
            cols: 9,
            cell: (1, 0),
        });
        assert_eq!(shown(&row), [(2, 3, 0), (5, 9, 0)]);
    }
}
