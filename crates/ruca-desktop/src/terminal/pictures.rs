//! Draws the pictures that programs print in a terminal. Where they stand is known to
//! `ruca-terminal`; here they are decoded, beside the frames, and only those in view.
use super::{Pos2, Screen, Vec2, color, preview::Crop, theme};
use crate::job::Job;
use eframe::egui::{self, Color32, ColorImage, Context, Mesh, Painter, Rect, Shape, TextureHandle};
use ruca_terminal::{Color, Image, Picture, Pictures, Pixels};
use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Weak};

/// The size of a cell of a terminal.
pub(super) fn cell(ctx: &Context) -> Vec2 {
    let font = theme::terminal_font(ctx);
    let line_height = theme::terminal_prefs(ctx).line_height.max(0.8);
    ctx.fonts(|f| egui::vec2(f.glyph_width(&font, 'M'), f.row_height(&font) * line_height))
}

/// That size for a session, unless the settings leave pictures out.
pub(super) fn told(ctx: &Context) -> Option<[f32; 2]> {
    let on = theme::terminal_prefs(ctx).feel.inline_images;
    on.then(|| cell(ctx).into())
}

/// kitty's placeholder: a character that stands for a cell of a picture. The marks on it name
/// the row and the column there, and its color the picture.
const PLACEHOLDER: char = '\u{10eeee}';

/// Whether a cell holds a placeholder, which is no text to show.
pub(super) fn holds_place(text: &str) -> bool {
    text.starts_with(PLACEHOLDER)
}

/// Text to copy, without placeholders.
pub(super) fn without_places(text: String) -> String {
    if !text.contains(PLACEHOLDER) {
        return text;
    }
    let mut marks = 0;
    let keep = |c: &char| {
        marks = match *c {
            PLACEHOLDER => 3,
            c if marks > 0 && mark(c).is_some() => marks - 1,
            _ => {
                marks = 0;
                return true;
            }
        };
        false
    };
    text.chars().filter(keep).collect()
}

/// The number that a mark stands for.
fn mark(c: char) -> Option<u16> {
    let at = MARKS.binary_search(&u32::from(c)).ok()?;
    u16::try_from(at).ok()
}

/// A picture's cell under a placeholder. Where it says less, it goes on from the one before.
#[derive(Clone, Copy)]
struct Place {
    color: u32,
    row: u16,
    col: u16,
    high: u16,
}

impl Place {
    fn read(text: &str, ink: Color, before: Option<Self>) -> Option<Self> {
        let color = match ink {
            Color::Default => return None,
            Color::Idx(number) => number.into(),
            Color::Rgb(r, g, b) => u32::from_be_bytes([0, r, g, b]),
        };
        let mut said = [None; 3];
        for (said, c) in said.iter_mut().zip(text.chars().skip(1)) {
            *said = Some(mark(c)?);
        }
        let [row, col, high] = said;
        let goes_on = before.filter(|before| {
            before.color == color
                && row.is_none_or(|row| row == before.row)
                && col.is_none_or(|col| col == before.col + 1)
                && high.is_none_or(|high| high == before.high)
        });
        Some(match goes_on {
            Some(before) => Self {
                col: before.col + 1,
                ..before
            },
            None => Self {
                color,
                row: row.unwrap_or(0),
                col: col.unwrap_or(0),
                high: high.unwrap_or(0),
            },
        })
    }

    fn image(self) -> u32 {
        self.color | u32::from(self.high) << 24
    }
}

/// Where a part of an image is drawn, and which.
struct Quad {
    image: Arc<Image>,
    rect: Rect,
    part: Rect,
    /// The row whose text it lies under.
    under: Option<u16>,
}

/// The cells `cols` of a picture's `row`, whose first one stands at `at`.
fn quad(picture: &Picture, row: u16, cols: [u16; 2], at: Pos2, cell: Vec2) -> Option<Quad> {
    let [left, top, width, height] = picture.area;
    let area = Rect::from_min_size(egui::pos2(left, top), egui::vec2(width, height));
    let cells = Rect::from_x_y_ranges(
        f32::from(cols[0])..=f32::from(cols[1]),
        f32::from(row)..=f32::from(row) + 1.0,
    );
    let drawn = cells.intersect(area);
    if !drawn.is_positive() {
        return None;
    }
    let [x, y, wide, high] = picture.part;
    let shares = Rect::from_min_size(egui::pos2(x, y), egui::vec2(wide, high));
    let within = |rect: Rect, of: Rect, to: Rect| {
        egui::emath::RectTransform::from_to(of, to).transform_rect(rect)
    };
    let here = Rect::from_min_size(at, cells.size() * cell);
    Some(Quad {
        image: picture.image()?,
        rect: within(drawn, cells, here),
        part: within(drawn, area, shares),
        under: None,
    })
}

/// How long the pictures before are shown while new ones in their place are decoded, in seconds.
const STAY: f64 = 0.25;

/// A frame of pictures that were all there, and what keeps them.
struct Before {
    /// Where the rows stood.
    at: (usize, usize, Rect),
    time: f64,
    over: Vec<Arc<Mesh>>,
    _textures: Vec<TextureHandle>,
}

type Decoding = Job<Vec<(usize, Option<ColorImage>)>>;

/// The pictures of a pane that were in view.
#[derive(Default)]
pub(super) struct Shown {
    /// By the address of their image, which stays taken while it is named here. None while it is
    /// decoded, and for good when it can not be.
    textures: HashMap<usize, (Weak<Image>, Option<TextureHandle>)>,
    decoding: Option<Decoding>,
    before: Option<Before>,
}

/// What of them one frame draws.
#[derive(Default)]
pub(super) struct Layer {
    under: Vec<(u16, Mesh)>,
    over: Vec<Arc<Mesh>>,
}

impl Layer {
    /// The pictures under the text of a row, over its background.
    pub(super) fn paint_under(&self, painter: &Painter, row: u16) {
        for (_, mesh) in self.under.iter().filter(|(under, _)| *under == row) {
            painter.add(Shape::mesh(mesh.clone()));
        }
    }

    pub(super) fn paint(&self, painter: &Painter) {
        painter.extend(self.over.iter().cloned().map(Shape::Mesh));
    }
}

impl Shown {
    /// The pane is out of sight.
    pub(super) fn hide(&mut self) {
        self.before = None;
    }

    /// Lets go of pictures that are gone.
    pub(super) fn forget(&mut self) {
        self.textures
            .retain(|_, (image, _)| image.strong_count() > 0);
    }

    /// Lays out the pictures of the rows in view, or in the part of the screen that a preview
    /// shows, and has those decoded that are new.
    pub(super) fn layer(
        &mut self,
        ctx: &Context,
        (screen, pictures): (&Screen, &Pictures),
        crop: Option<Crop>,
        (origin, cell): (Pos2, Vec2),
        ansi: &[u32; 16],
    ) -> Layer {
        let quads = if theme::terminal_prefs(ctx).feel.inline_images {
            quads(screen, pictures, crop, origin, cell)
        } else {
            Vec::new()
        };
        self.forget();
        self.decode(ctx, &quads, *ansi);
        let mut layer = Layer::default();
        // By their row, if they lie under its text, and their texture. No two quads share a place,
        // so that their order does not matter.
        let mut meshes = HashMap::new();
        let mut textures = Vec::new();
        let mut waits = false;
        for quad in quads {
            let Some((_, Some(texture))) = self.textures.get(&address(&quad.image)) else {
                waits |= self.decoding.is_some();
                continue;
            };
            let mesh = meshes.entry((quad.under, texture.id()));
            let mesh = mesh.or_insert_with(|| {
                textures.push(texture.clone());
                Mesh::with_texture(texture.id())
            });
            mesh.add_rect_with_uv(quad.rect, quad.part, Color32::WHITE);
        }
        for ((under, _), mesh) in meshes {
            match under {
                Some(row) => layer.under.push((row, mesh)),
                None => layer.over.push(Arc::new(mesh)),
            }
        }
        // A program that draws one picture after the other in a place would flicker.
        let at = (
            screen.scrolled_rows(),
            screen.scrollback(),
            Rect::from_min_size(origin, cell),
        );
        let time = ctx.input(|i| i.time);
        if waits {
            if let Some(before) = &self.before
                && before.at == at
                && time - before.time < STAY
            {
                layer.over.splice(0..0, before.over.iter().cloned());
            }
        } else {
            self.before = (!layer.over.is_empty()).then(|| Before {
                at,
                time,
                over: layer.over.clone(),
                _textures: textures,
            });
        }
        layer
    }

    /// Takes over what was decoded, and starts with what else is in view.
    fn decode(&mut self, ctx: &Context, quads: &[Quad], ansi: [u32; 16]) {
        if let Some(done) = self.decoding.as_ref().and_then(Job::poll) {
            self.decoding = None;
            // After a failure they stay without a texture.
            for (address, pixels) in done.unwrap_or_default() {
                if let Some((_, texture)) = self.textures.get_mut(&address)
                    && let Some(pixels) = pixels
                {
                    let options = egui::TextureOptions::LINEAR;
                    *texture = Some(ctx.load_texture("terminal picture", pixels, options));
                }
            }
        }
        if self.decoding.is_some() {
            return;
        }
        let mut new = Vec::new();
        for quad in quads {
            let address = address(&quad.image);
            self.textures.entry(address).or_insert_with(|| {
                let image = Arc::downgrade(&quad.image);
                new.push((address, image.clone()));
                (image, None)
            });
        }
        if new.is_empty() {
            return;
        }
        let side = ctx.input(|i| i.max_texture_side) as u32;
        self.decoding = Some(Job::start(ctx, move || {
            let pixels = |image: Weak<Image>| decode(&*image.upgrade()?, side, &ansi);
            let decoded = new.into_iter().map(|(at, image)| (at, pixels(image)));
            io::Result::Ok(decoded.collect())
        }));
    }
}

fn address(image: &Arc<Image>) -> usize {
    Arc::as_ptr(image) as usize
}

fn quads(
    screen: &Screen,
    pictures: &Pictures,
    crop: Option<Crop>,
    origin: Pos2,
    cell: Vec2,
) -> Vec<Quad> {
    let (rows, cols) = screen.size();
    let area = crop.unwrap_or(Crop {
        top: 0,
        left: 0,
        rows: rows.get(),
        cols: cols.get(),
    });
    let at = |row: u16, col: u16| {
        let col = f32::from(col) - f32::from(area.left);
        origin + egui::vec2(col, f32::from(row - area.top)) * cell
    };
    let shown = area.top..area.top + area.rows;
    let strips = screen.pictures(crop.is_some()).filter_map(|(row, strip)| {
        let picture = Picture::of(strip).filter(|_| shown.contains(&row))?;
        let width = strip.cols.min(cols.get().saturating_sub(strip.col));
        let (line, first) = strip.cell;
        let place = at(row, strip.col);
        let quad = quad(picture, line, [first, first + width], place, cell)?;
        let under = picture.under_text.then_some(row - area.top);
        Some(Quad { under, ..quad })
    });
    let mut quads: Vec<_> = strips.collect();
    if !pictures.has_placeholders() {
        return quads;
    }
    for row in shown.clone() {
        let mut before = None;
        for col in 0..cols.get() {
            let held = if crop.is_some() {
                screen.live_cell(row, col)
            } else {
                screen.cell(row, col)
            };
            before = held
                .filter(|held| holds_place(held.contents()))
                .and_then(|held| Place::read(held.contents(), held.fgcolor(), before));
            if let Some(place) = before
                && let Some((picture, size)) = pictures.placeholder(place.image())
                && place.col < size[0]
                && place.row < size[1]
            {
                let cols = [place.col, place.col + 1];
                quads.extend(quad(picture, place.row, cols, at(row, col), cell));
            }
        }
    }
    quads
}

fn decode(image: &Image, side: u32, ansi: &[u32; 16]) -> Option<ColorImage> {
    let palette = |ink: Color| {
        let [r, g, b, _] = color(ink, Color32::BLACK, ansi).to_array();
        [r, g, b]
    };
    let [width, height] = image.size;
    let mut pixels = match image.take(palette)? {
        Pixels::Rgba(pixels) => image::RgbaImage::from_raw(width, height, pixels)?,
        Pixels::File(file) => crate::image_decode::decode(&file).ok()?.into_rgba8(),
    };
    // A file whose header lied would be drawn out of shape.
    if pixels.dimensions() != (width, height) {
        return None;
    }
    let longest = width.max(height);
    if longest > side {
        let short = |length: u32| (length * side / longest).max(1);
        pixels = image::imageops::thumbnail(&pixels, short(width), short(height));
    }
    let size = [pixels.width() as usize, pixels.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, &pixels))
}

/// kitty's marks for the numbers from 0 on, in the order of the protocol.
const MARKS: [u32; 297] = [
    0x305, 0x30d, 0x30e, 0x310, 0x312, 0x33d, 0x33e, 0x33f, 0x346, 0x34a, 0x34b, 0x34c, 0x350,
    0x351, 0x352, 0x357, 0x35b, 0x363, 0x364, 0x365, 0x366, 0x367, 0x368, 0x369, 0x36a, 0x36b,
    0x36c, 0x36d, 0x36e, 0x36f, 0x483, 0x484, 0x485, 0x486, 0x487, 0x592, 0x593, 0x594, 0x595,
    0x597, 0x598, 0x599, 0x59c, 0x59d, 0x59e, 0x59f, 0x5a0, 0x5a1, 0x5a8, 0x5a9, 0x5ab, 0x5ac,
    0x5af, 0x5c4, 0x610, 0x611, 0x612, 0x613, 0x614, 0x615, 0x616, 0x617, 0x657, 0x658, 0x659,
    0x65a, 0x65b, 0x65d, 0x65e, 0x6d6, 0x6d7, 0x6d8, 0x6d9, 0x6da, 0x6db, 0x6dc, 0x6df, 0x6e0,
    0x6e1, 0x6e2, 0x6e4, 0x6e7, 0x6e8, 0x6eb, 0x6ec, 0x730, 0x732, 0x733, 0x735, 0x736, 0x73a,
    0x73d, 0x73f, 0x740, 0x741, 0x743, 0x745, 0x747, 0x749, 0x74a, 0x7eb, 0x7ec, 0x7ed, 0x7ee,
    0x7ef, 0x7f0, 0x7f1, 0x7f3, 0x816, 0x817, 0x818, 0x819, 0x81b, 0x81c, 0x81d, 0x81e, 0x81f,
    0x820, 0x821, 0x822, 0x823, 0x825, 0x826, 0x827, 0x829, 0x82a, 0x82b, 0x82c, 0x82d, 0x951,
    0x953, 0x954, 0xf82, 0xf83, 0xf86, 0xf87, 0x135d, 0x135e, 0x135f, 0x17dd, 0x193a, 0x1a17,
    0x1a75, 0x1a76, 0x1a77, 0x1a78, 0x1a79, 0x1a7a, 0x1a7b, 0x1a7c, 0x1b6b, 0x1b6d, 0x1b6e, 0x1b6f,
    0x1b70, 0x1b71, 0x1b72, 0x1b73, 0x1cd0, 0x1cd1, 0x1cd2, 0x1cda, 0x1cdb, 0x1ce0, 0x1dc0, 0x1dc1,
    0x1dc3, 0x1dc4, 0x1dc5, 0x1dc6, 0x1dc7, 0x1dc8, 0x1dc9, 0x1dcb, 0x1dcc, 0x1dd1, 0x1dd2, 0x1dd3,
    0x1dd4, 0x1dd5, 0x1dd6, 0x1dd7, 0x1dd8, 0x1dd9, 0x1dda, 0x1ddb, 0x1ddc, 0x1ddd, 0x1dde, 0x1ddf,
    0x1de0, 0x1de1, 0x1de2, 0x1de3, 0x1de4, 0x1de5, 0x1de6, 0x1dfe, 0x20d0, 0x20d1, 0x20d4, 0x20d5,
    0x20d6, 0x20d7, 0x20db, 0x20dc, 0x20e1, 0x20e7, 0x20e9, 0x20f0, 0x2cef, 0x2cf0, 0x2cf1, 0x2de0,
    0x2de1, 0x2de2, 0x2de3, 0x2de4, 0x2de5, 0x2de6, 0x2de7, 0x2de8, 0x2de9, 0x2dea, 0x2deb, 0x2dec,
    0x2ded, 0x2dee, 0x2def, 0x2df0, 0x2df1, 0x2df2, 0x2df3, 0x2df4, 0x2df5, 0x2df6, 0x2df7, 0x2df8,
    0x2df9, 0x2dfa, 0x2dfb, 0x2dfc, 0x2dfd, 0x2dfe, 0x2dff, 0xa66f, 0xa67c, 0xa67d, 0xa6f0, 0xa6f1,
    0xa8e0, 0xa8e1, 0xa8e2, 0xa8e3, 0xa8e4, 0xa8e5, 0xa8e6, 0xa8e7, 0xa8e8, 0xa8e9, 0xa8ea, 0xa8eb,
    0xa8ec, 0xa8ed, 0xa8ee, 0xa8ef, 0xa8f0, 0xa8f1, 0xaab0, 0xaab2, 0xaab3, 0xaab7, 0xaab8, 0xaabe,
    0xaabf, 0xaac1, 0xfe20, 0xfe21, 0xfe22, 0xfe23, 0xfe24, 0xfe25, 0xfe26, 0x10a0f, 0x10a38,
    0x1d185, 0x1d186, 0x1d187, 0x1d188, 0x1d189, 0x1d1aa, 0x1d1ab, 0x1d1ac, 0x1d1ad, 0x1d242,
    0x1d243, 0x1d244,
];

#[cfg(test)]
mod tests;
