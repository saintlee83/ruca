//! Pictures that programs print, as far as Orca shows them: Sixel, iTerm2's `File=` and kitty's
//! graphics protocol. The owner of a session and the windows that show it read them from the
//! same bytes and give them the same cells, or their text would not stay in step. Only a window
//! keeps what it draws. Nothing here trusts what a string says: it may come from any file.
mod kitty;
mod sixel;
mod size;

use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::{Engine, alphabet, read::DecoderReader};
use flate2::read::{DeflateDecoder, ZlibDecoder};
use std::any::Any;
use std::io::Read;
use std::sync::{Arc, Mutex, Weak};
use vt100::{Color, PictureCursor, PictureString, Screen, Strip};

/// Orca's limits: the pixels of a picture, and the memory of all pictures in a terminal.
const PIXELS: u32 = 8_000_000;
const MEMORY: usize = 32_000_000;
/// The base64 of 8 MiB, in as many strings as the program takes for it.
const DATA: usize = 8 * 1024 * 1024 / 3 * 4;
/// The longest side, as for the other pictures that Ruca shows.
const SIDE: u32 = 8192;
/// What the smallest picture counts, so that their number has a limit too.
const LEAST: usize = 64 * 1024;
/// The rows that pictures may scroll away besides one for each byte of theirs, so that a few
/// bytes, sent again and again, hold the window no longer than as many newlines.
const ROWS: usize = 10_000;
/// How many places of one image are kept at least. Each of them costs time when it is moved or
/// deleted.
const PLACES: usize = 1024;

const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Format {
    /// With the color of what it does not draw on.
    Sixel(Color),
    File,
    Rgb,
    Rgba,
}

/// What a program sent, until it is drawn.
#[derive(Debug)]
pub struct Image {
    /// Its width and height in pixels, as its string says.
    pub size: [u32; 2],
    format: Format,
    zlib: bool,
    data: Mutex<Vec<u8>>,
}

pub enum Pixels {
    /// A PNG, JPEG, GIF or WebP, or something else that calls itself one.
    File(Vec<u8>),
    /// Four bytes for each pixel of [`Image::size`].
    Rgba(Vec<u8>),
}

impl Image {
    /// Decodes what was sent, once. This takes a while for a large picture.
    pub fn take(&self, color: impl Fn(Color) -> [u8; 3]) -> Option<Pixels> {
        let data = std::mem::take(&mut *self.data.lock().unwrap());
        let count = self.size[0] as usize * self.size[1] as usize;
        let (parts, limit) = match self.format {
            Format::Sixel(background) => {
                let background = match background {
                    Color::Default => [0; 4],
                    other => {
                        let [r, g, b] = color(other);
                        [r, g, b, 255]
                    }
                };
                return Some(Pixels::Rgba(sixel::decode(&data, self.size, background)));
            }
            Format::File => (0, MEMORY),
            Format::Rgb => (3, count * 3),
            Format::Rgba => (4, count * 4),
        };
        let mut data = BASE64.decode(data).ok()?;
        if self.zlib {
            data = inflate(&data, limit)?;
        }
        if parts == 0 {
            return Some(Pixels::File(data));
        }
        if data.len() < limit {
            return None;
        }
        data.truncate(limit);
        if parts == 3 {
            let opaque = |pixel: &[u8]| [pixel[0], pixel[1], pixel[2], 255];
            data = data.chunks_exact(3).flat_map(opaque).collect();
        }
        Some(Pixels::Rgba(data))
    }
}

/// The first `limit` bytes, or as many as there are. Some programs leave out the header of zlib.
fn inflate(data: &[u8], limit: usize) -> Option<Vec<u8>> {
    let read = |from: &mut dyn Read| {
        let mut out = Vec::new();
        let done = from.take(limit as u64).read_to_end(&mut out);
        done.is_ok().then_some(out)
    };
    read(&mut ZlibDecoder::new(data)).or_else(|| read(&mut DeflateDecoder::new(data)))
}

/// An image in its cells.
#[derive(Debug)]
pub struct Picture {
    /// None once it was deleted, though its cells may still name it.
    image: Mutex<Option<Arc<Image>>>,
    /// Where it is drawn, in cells from its first one: left, top, width and height.
    pub area: [f32; 4],
    /// The part of the image that is drawn, each number as a share of it.
    pub part: [f32; 4],
    pub under_text: bool,
}

impl Picture {
    /// What a strip of a [`Screen`] shows.
    pub fn of(strip: &Strip) -> Option<&Self> {
        strip.picture.downcast_ref()
    }

    pub fn image(&self) -> Option<Arc<Image>> {
        self.image.lock().unwrap().clone()
    }
}

/// How many cells a picture takes, and what is drawn there.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    cols: u16,
    rows: u16,
    area: [f32; 4],
    part: [f32; 4],
    under_text: bool,
}

/// The cells that so many of them take. A tiny rest comes from calculating.
fn cells(count: f32) -> u16 {
    (count - 0.001).ceil().max(1.0) as u16
}

impl Layout {
    fn new([width, height]: [f32; 2], cell: [f32; 2]) -> Self {
        let (width, height) = (width / cell[0], height / cell[1]);
        Self {
            cols: cells(width),
            rows: cells(height),
            area: [0.0, 0.0, width, height],
            part: [0.0, 0.0, 1.0, 1.0],
            under_text: false,
        }
    }

    fn picture(&self, image: Option<&Arc<Image>>) -> Arc<Picture> {
        Arc::new(Picture {
            image: Mutex::new(image.cloned()),
            area: self.area,
            part: self.part,
            under_text: self.under_text,
        })
    }
}

/// Whether a picture of this size is shown.
fn fits([width, height]: [u32; 2]) -> bool {
    (1..=SIDE).contains(&width) && (1..=SIDE).contains(&height) && width * height <= PIXELS
}

/// An image that is still used somewhere, and where it stands.
#[derive(Clone)]
struct Kept {
    image: Weak<Image>,
    cost: usize,
    /// Each with kitty's placement number, or None for a picture of another protocol.
    places: Vec<(Option<u32>, Weak<Picture>)>,
}

fn hide(place: &Weak<Picture>) {
    if let Some(picture) = place.upgrade() {
        *picture.image.lock().unwrap() = None;
    }
}

impl Kept {
    /// Deletes the pictures whose number is one of these.
    fn delete(&mut self, which: impl Fn(Option<u32>) -> bool) {
        self.places.retain(|(number, place)| {
            let goes = which(*number);
            if goes {
                hide(place);
            }
            !goes
        });
    }

    fn add(&mut self, placement: Option<u32>, picture: &Arc<Picture>) {
        let places = &mut self.places;
        if places.len() == places.capacity() {
            places.retain(|(_, place)| place.strong_count() > 0);
            let many = places.len().saturating_sub(PLACES);
            places.drain(..many).for_each(|(_, place)| hide(&place));
            // The next time only after as many more.
            places.reserve(places.len());
        }
        places.push((placement, Arc::downgrade(picture)));
    }
}

/// The pictures of one terminal.
#[derive(Clone, Default)]
pub struct Pictures {
    /// The size of a cell in points, or None while pictures are off.
    cell: Option<[f32; 2]>,
    /// Whether to keep images, to draw them.
    window: bool,
    /// The images in memory, the oldest first.
    kept: Vec<Kept>,
    kitty: kitty::Store,
    /// iTerm2's arguments and data so far, of a file that comes in parts.
    file: Option<(String, Vec<u8>)>,
    /// Whether Sixel pictures stand at the top left (DECSDM).
    fixed: bool,
    /// The rows they scrolled away, less the bytes they came in. See [`ROWS`].
    scrolled: usize,
    /// Whether the string of a picture came since the window last asked.
    came: bool,
}

impl Pictures {
    /// For a window, which draws them.
    pub fn for_window() -> Self {
        Self {
            window: true,
            ..Self::default()
        }
    }

    /// Takes over the size of a cell, or without one takes away every picture.
    pub fn set_cell(&mut self, cell: Option<[f32; 2]>) {
        self.cell = cell.filter(|cell| cell.iter().all(|side| (1.0..=1000.0).contains(side)));
        if self.cell.is_none() {
            self.reset();
        }
    }

    /// Takes away every picture, as a reset of the terminal does.
    pub fn reset(&mut self) {
        self.kept
            .drain(..)
            .for_each(|mut kept| kept.delete(|_| true));
        (self.kitty, self.file, self.fixed) = Default::default();
    }

    /// Forgets a picture whose rest was missed.
    pub fn drop_partial(&mut self) {
        self.file = None;
        self.kitty.pending = None;
    }

    /// Whether a picture came since this was last asked. The owner of the session may have given it
    /// other cells: it knows images from before the window followed it.
    pub fn take_came(&mut self) -> bool {
        std::mem::take(&mut self.came)
    }

    /// Shows what a program printed at the cursor, and returns the answer to it.
    pub fn print(&mut self, screen: &mut Screen, kind: PictureString, mut data: Vec<u8>) -> String {
        self.came = true;
        let Some(cell) = self.cell else {
            return String::new();
        };
        self.scrolled = self.scrolled.saturating_sub(data.len());
        if kind != PictureString::Sixel {
            data.retain(|b| !matches!(b, b'\r' | b'\n'));
        }
        match kind {
            PictureString::Sixel => self.sixel(screen, cell, data),
            PictureString::Iterm => self.iterm(screen, cell, data),
            PictureString::Kitty => return self.kitty(screen, cell, data),
        }
        String::new()
    }

    /// Takes a control sequence that is about pictures, and returns the answer to it.
    pub fn csi(
        &mut self,
        screen: &Screen,
        prefix: Option<u8>,
        second: Option<u8>,
        params: &[&[u16]],
        op: char,
    ) -> String {
        match (prefix, second, op) {
            (Some(b'?'), None, 'h' | 'l') if params.contains(&&[80][..]) => {
                self.fixed = op == 'h';
            }
            (Some(b'!'), None, 'p') => self.reset(),
            _ => {}
        }
        let Some([width, height]) = self.cell.map(|cell| cell.map(|side| side.round().max(1.0)))
        else {
            return String::new();
        };
        let (rows, cols) = screen.size();
        let whole = [
            width as u32 * u32::from(cols.get()),
            height as u32 * u32::from(rows.get()),
        ];
        match (prefix, params, op) {
            (None, [[14]], 't') => format!("\x1b[4;{};{}t", whole[1], whole[0]),
            (None, [[16]], 't') => format!("\x1b[6;{height};{width}t"),
            // XTSMGRAPHICS: how many colors Sixel has, and how large such a picture can be.
            (Some(b'?'), [[item], [action], rest @ ..], 'S') => {
                let (status, value) = match (item, action) {
                    (1, 1 | 2 | 4) => (0, format!(";{}", sixel::REGISTERS)),
                    // A program that wants fewer gets as many as it wants.
                    (1, 3) => match rest {
                        [[wanted]] if usize::from(*wanted) <= sixel::REGISTERS => {
                            (0, format!(";{wanted}"))
                        }
                        _ => (2, String::new()),
                    },
                    (2, 1) if whole[0].saturating_mul(whole[1]) <= PIXELS => {
                        (0, format!(";{};{}", whole[0], whole[1]))
                    }
                    (2, 1 | 4) => {
                        let side = PIXELS.isqrt();
                        (0, format!(";{side};{side}"))
                    }
                    (1 | 2, _) => (2, String::new()),
                    _ => (1, String::new()),
                };
                format!("\x1b[?{item};{status}{value}S")
            }
            _ => String::new(),
        }
    }

    /// Answers iTerm2's question for the size of a cell.
    pub fn osc(&self, params: &[&[u8]]) -> String {
        match (self.cell, params) {
            (Some([width, height]), [b"1337", b"ReportCellSize"]) => {
                // A pixel of a picture is a point, also on a screen that has more.
                format!("\x1b]1337;ReportCellSize={height:.1};{width:.1};1.0\x1b\\")
            }
            _ => String::new(),
        }
    }

    /// The picture that kitty's placeholder characters show for an image, and its size in cells.
    pub fn placeholder(&self, image: u32) -> Option<(&Picture, [u16; 2])> {
        self.kitty.placeholder(image)
    }

    /// Whether there is any for such a character to show.
    pub fn has_placeholders(&self) -> bool {
        self.kitty.has_placeholders()
    }

    /// Keeps an image, and gives up the oldest ones for it.
    fn keep(&mut self, image: Image) -> Option<Arc<Image>> {
        if !self.window {
            return None;
        }
        let pixels = image.size[0] as usize * image.size[1] as usize * 4;
        let sent = image.data.lock().unwrap().len();
        let image = Arc::new(image);
        self.kept.retain(|kept| kept.image.strong_count() > 0);
        self.kept.push(Kept {
            image: Arc::downgrade(&image),
            cost: pixels.max(sent).max(LEAST),
            places: Vec::new(),
        });
        let mut total: usize = self.kept.iter().map(|kept| kept.cost).sum();
        while total > MEMORY {
            let mut oldest = self.kept.remove(0);
            total -= oldest.cost;
            oldest.delete(|_| true);
            self.kitty.give_up(&oldest.image);
        }
        Some(image)
    }

    /// Gives a picture its cells. Without an image, as for the owner of a session, only the
    /// cursor and the rows move.
    fn place(
        &mut self,
        screen: &mut Screen,
        image: Option<&Arc<Image>>,
        layout: Layout,
        placement: Option<u32>,
        cursor: PictureCursor,
    ) {
        let left = u16::try_from(ROWS - self.scrolled).unwrap_or(u16::MAX);
        let rows = layout.rows.min(left.saturating_add(1));
        let picture = image.map(|image| {
            let picture = layout.picture(Some(image));
            let kept = self.kept.iter_mut().rev();
            let mut kept = kept.filter(|kept| std::ptr::eq(kept.image.as_ptr(), &**image));
            if let Some(kept) = kept.next() {
                kept.add(placement, &picture);
            }
            picture as Arc<dyn Any + Send + Sync>
        });
        let scrolled = screen.put_picture(picture.as_ref(), (layout.cols, rows), cursor);
        self.scrolled += usize::from(scrolled);
    }

    fn sixel(&mut self, screen: &mut Screen, cell: [f32; 2], mut data: Vec<u8>) {
        let start = data.iter().position(|b| *b == b'q').map_or(0, |q| q + 1);
        let body = data.split_off(start);
        let size = sixel::size(&body);
        if !fits(size) {
            return;
        }
        // The second parameter says whether what is not drawn stays as it was.
        let clear = data.split(|b| matches!(b, b';' | b'q')).nth(1) == Some(&b"1"[..]);
        let background = match (clear, screen.inverse()) {
            (true, _) => Color::Default,
            (_, true) => screen.fgcolor(),
            _ => screen.bgcolor(),
        };
        let image = self.keep(Image {
            size,
            format: Format::Sixel(background),
            zlib: false,
            data: Mutex::new(body),
        });
        let layout = Layout::new(size.map(|side| side as f32), cell);
        let cursor = if self.fixed {
            PictureCursor::Home
        } else {
            PictureCursor::Below
        };
        self.place(screen, image.as_ref(), layout, None, cursor);
    }

    fn iterm(&mut self, screen: &mut Screen, cell: [f32; 2], mut data: Vec<u8>) {
        if let Some(part) = data.strip_prefix(b"FilePart=") {
            if let Some((_, whole)) = &mut self.file {
                whole.extend_from_slice(part);
                if whole.len() > DATA {
                    self.file = None;
                }
            }
            return;
        }
        let (head, body) = if data == b"FileEnd" {
            let Some(file) = self.file.take() else { return };
            file
        } else {
            let end = data.iter().position(|b| *b == b':').unwrap_or(data.len());
            let body = data.split_off((end + 1).min(data.len()));
            let head = String::from_utf8_lossy(&data[..end]);
            if let Some(head) = head.strip_prefix("MultipartFile=") {
                self.file = Some((head.to_owned(), body));
                return;
            }
            let Some(head) = head.strip_prefix("File=") else {
                return;
            };
            (head.to_owned(), body)
        };
        let value = |wanted: &str| {
            let mut pairs = head.split(';').filter_map(|pair| pair.split_once('='));
            pairs.find_map(|(key, value)| (key == wanted).then_some(value))
        };
        if value("inline") != Some("1") {
            return;
        }
        let size = size::of(DecoderReader::new(&body[..], &BASE64), false);
        let Some(size) = size.filter(|size| fits(*size)) else {
            return;
        };
        let (rows, cols) = screen.size();
        let shown = resized(
            size.map(|side| side as f32),
            [value("width"), value("height")],
            value("preserveAspectRatio") != Some("0"),
            cell,
            [f32::from(cols.get()), f32::from(rows.get())],
        );
        let [width, height] = shown;
        if !(width > 0.0 && height > 0.0 && width * height <= PIXELS as f32) {
            return;
        }
        let image = self.keep(Image {
            size,
            format: Format::File,
            zlib: false,
            data: Mutex::new(body),
        });
        let layout = Layout::new(shown, cell);
        self.place(screen, image.as_ref(), layout, None, PictureCursor::Behind);
    }
}

/// The size in which iTerm2's arguments want a picture, in points. Without any it fits on the
/// screen, with a row left for the text after it.
fn resized(
    [width, height]: [f32; 2],
    wanted: [Option<&str>; 2],
    keep_shape: bool,
    cell: [f32; 2],
    screen: [f32; 2],
) -> [f32; 2] {
    let side = |at: usize| {
        let wanted: &str = wanted[at].filter(|wanted| *wanted != "auto")?;
        let digits = wanted.trim_end_matches(|c: char| !c.is_ascii_digit());
        let number = digits.parse::<u32>().ok()? as f32;
        Some(match &wanted[digits.len()..] {
            "%" => number * cell[at] * screen[at] / 100.0,
            "px" => number,
            _ => number * cell[at],
        })
    };
    match (side(0), side(1)) {
        (None, None) => {
            let room = [cell[0] * screen[0], cell[1] * (screen[1] - 1.0).max(1.0)];
            let scale = (room[0] / width).min(room[1] / height).min(1.0);
            [width * scale, height * scale]
        }
        (Some(wide), Some(high)) if !keep_shape => [wide, high],
        (Some(wide), _) => [wide, height * wide / width],
        (None, Some(high)) => [width * high / height, high],
    }
}

#[cfg(test)]
mod tests;
