//! What the source editor keeps of a text between frames: its layout and where each row
//! begins in the text. egui would hash and copy the whole text in every frame to find its
//! layout again, and hold the triangles of all of its characters. Here an edit lays out only
//! the lines it changed, and only the characters in view are painted.
pub(crate) mod colors;
mod paint;

use super::{egui, json_problems::Problems};
use crate::editor_text::Line;
use colors::Colors;
use egui::{
    Color32, Context, FontId, Galley, Id, Rect, Ui,
    cache::FramePublisher,
    emath::GuiRounding as _,
    epaint::text::{LayoutJob, PlacedRow, Row, TextFormat, layout},
};
pub(super) use paint::{columns_in_view, rows_in_view};
use std::{collections::HashMap, ops::Range, sync::Arc};

/// egui adds triangles to each character of what it lays out at once, more than twice the
/// size of the character itself. They are dropped after each part of about this many bytes.
const PART: usize = 64 * 1024;

/// Store one relative byte offset per 1,024 characters of a long non-ASCII
/// row. The offsets can follow reused rows even when earlier lines change.
const STEP: usize = 1024;
type Offsets = HashMap<usize, Arc<[usize]>>;

/// A place in the text. Lines are counted from one, the rest from zero.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Place {
    pub byte: usize,
    pub char: usize,
    pub line: usize,
}

/// The layout of a text, without what paints it.
#[derive(Clone)]
pub(super) struct Layout {
    pub galley: Arc<Galley>,
    /// Where each row begins, and at last where the text ends.
    starts: Arc<Vec<Place>>,
    offsets: Arc<Offsets>,
    /// Whether a line may begin a conflict.
    pub conflicts: bool,
    /// One character in the same font. egui lays it out anew when its glyphs have moved.
    probe: Arc<Galley>,
    line: Line,
    wrap: f32,
}

/// An editor's text as its last frame left it. A closed or hidden one is gone a frame later.
#[derive(Clone, Default)]
pub(super) struct Kept {
    pub layout: Option<Layout>,
    pub colors: Colors,
    pub problems: Problems,
}

type Cache = FramePublisher<Id, Kept>;

impl Kept {
    pub fn load(ctx: &Context, id: Id) -> Self {
        ctx.memory_mut(|m| m.caches.cache::<Cache>().get(&id).cloned())
            .unwrap_or_default()
    }

    pub fn store(self, ctx: &Context, id: Id) {
        ctx.memory_mut(|m| m.caches.cache::<Cache>().set(id, self));
    }
}

/// How many bytes two texts share at their start and, after that, at their end.
pub(super) fn common_ends(a: &str, b: &str) -> (usize, usize) {
    // Blocks first: they are compared many times faster than single bytes.
    const BLOCK: usize = 4096;
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let blocks = a.chunks(BLOCK).zip(b.chunks(BLOCK));
    let mut head = BLOCK * blocks.take_while(|(a, b)| a == b).count();
    head = head.min(a.len()).min(b.len());
    let bytes = a[head..].iter().zip(&b[head..]);
    head += bytes.take_while(|(a, b)| a == b).count();
    let (a, b) = (&a[head..], &b[head..]);
    let blocks = a.rchunks(BLOCK).zip(b.rchunks(BLOCK));
    let mut tail = BLOCK * blocks.take_while(|(a, b)| a == b).count();
    tail = tail.min(a.len()).min(b.len());
    let bytes = a[..a.len() - tail]
        .iter()
        .rev()
        .zip(b[..b.len() - tail].iter().rev());
    tail += bytes.take_while(|(a, b)| a == b).count();
    (head, tail)
}

impl Layout {
    /// Lays `text` out in the editor's font, taking from `old` every line that is in it, too.
    pub fn of(ui: &Ui, old: Option<&Self>, text: &str, wrap: f32) -> Self {
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        // As egui does, for a width that differs by a rounding error only.
        let wrap = wrap.round();
        let probe = ui.fonts(|fonts| {
            fonts.layout_no_wrap("0".to_owned(), font.clone(), Color32::PLACEHOLDER)
        });
        let line = Line::of(ui.ctx(), &font);
        let old =
            old.filter(|old| Arc::ptr_eq(&old.probe, &probe) && old.line.height == line.height);
        if let Some(old) = old
            && old.wrap == wrap
            && old.text() == text
        {
            return old.clone();
        }
        let mut rows = Rows::new(ui, font, line, wrap);
        // The lines the edit touched, without the newline after the last one.
        let (mut from, mut to) = (0, text.len());
        let mut lines = HashMap::new();
        let mut after = 0..0;
        if let Some(old) = old {
            // At another width any line may be wrapped elsewhere.
            let same = old.wrap == wrap;
            let (head, tail) = if same {
                common_ends(old.text(), text)
            } else {
                (0, 0)
            };
            let tail = old.text().len() - tail;
            let count = old.galley.rows.len();
            let ends = |row: usize| old.galley.rows[row].ends_with_newline;
            let mut first = old.starts[..count].partition_point(|s| s.byte <= head) - 1;
            while first > 0 && !ends(first - 1) {
                first -= 1;
            }
            // A line is the same only if its beginning is, the newline before it.
            let mut last = old.starts[..count].partition_point(|s| s.byte <= tail);
            while last < count && !ends(last - 1) {
                last += 1;
            }
            rows.keep(old, 0..first, true);
            from = old.starts[first].byte;
            if last < count {
                to -= old.text().len() - old.starts[last].byte + 1;
                after = last..count;
            }
            // Between the ends, as after Replace all, most lines may still be the old ones. So
            // are those of one row that fit in another width, too.
            let fits = |row: &PlacedRow| row.glyphs.last().is_none_or(|g| g.max_x() <= wrap);
            if text[from..to].contains('\n') {
                let mut row = first;
                while row < last {
                    let next = (row..last)
                        .find(|row| ends(*row))
                        .map_or(last, |row| row + 1);
                    let end = old.starts[next].byte - usize::from(ends(next - 1));
                    if same || next == row + 1 && fits(&old.galley.rows[row]) {
                        lines.insert(&old.text()[old.starts[row].byte..end], (old, row..next));
                    }
                    row = next;
                }
            }
        }
        let mut fresh = None::<Range<usize>>;
        let mut at = from;
        for line in text[from..to].split('\n') {
            let end = at + line.len();
            if let Some((old, same)) = lines.get(line) {
                if let Some(fresh) = fresh.take() {
                    rows.lay(&text[fresh], true);
                }
                rows.keep(old, same.clone(), end < to || !after.is_empty());
            } else {
                fresh = Some(fresh.map_or(at, |fresh| fresh.start)..end);
            }
            at = end + 1;
        }
        if let Some(fresh) = fresh {
            rows.lay(&text[fresh], !after.is_empty());
        }
        if let Some(old) = old
            && !after.is_empty()
        {
            rows.keep(old, after, false);
        }
        rows.finish(text, probe)
    }

    pub fn text(&self) -> &str {
        self.galley.text()
    }

    pub fn row_height(&self) -> f32 {
        self.line.height
    }

    /// Where a row begins; the one after the last begins where the text ends.
    pub fn start(&self, row: usize) -> Place {
        self.starts[row]
    }

    pub fn end(&self) -> Place {
        self.starts[self.starts.len() - 1]
    }

    /// The place of the character at `index`, or the end of the text.
    pub fn place(&self, index: usize) -> Place {
        let next = self.starts.partition_point(|s| s.char <= index);
        let Some(limit) = self.starts.get(next) else {
            return self.end();
        };
        let mut start = self.starts[next - 1];
        // The next row (or the end marker) gives us both lengths. When
        // they match every character in this row is a single byte.
        if limit.byte - start.byte == limit.char - start.char {
            return Place {
                byte: start.byte + (index - start.char),
                char: index,
                ..start
            };
        }
        let steps = (index - start.char) / STEP;
        if steps > 0
            && let Some(offsets) = self.offsets.get(&(next - 1))
        {
            start.char += steps * STEP;
            start.byte += offsets[steps - 1];
        }
        // Count only the remaining characters within this block.
        let mut rest = self.text()[start.byte..].chars();
        if index > start.char && rest.nth(index - start.char - 1).is_none() {
            return self.end();
        }
        Place {
            byte: self.text().len() - rest.as_str().len(),
            char: index,
            ..start
        }
    }

    /// The last row of a line, or of the text when it has fewer lines.
    pub fn last_row(&self, line: usize) -> usize {
        let rows = &self.starts[..self.starts.len() - 1];
        rows.partition_point(|start| start.line <= line).max(1) - 1
    }
}

/// Rows put under one another, as egui does with the lines of a text.
struct Rows<'a> {
    ui: &'a Ui,
    font: FontId,
    line: Line,
    wrap: f32,
    pixels_per_point: f32,
    placed: Vec<PlacedRow>,
    starts: Vec<Place>,
    offsets: Offsets,
    end: Place,
    rect: Rect,
}

impl<'a> Rows<'a> {
    fn new(ui: &'a Ui, font: FontId, line: Line, wrap: f32) -> Self {
        Self {
            ui,
            font,
            line,
            wrap,
            pixels_per_point: ui.ctx().pixels_per_point(),
            placed: vec![],
            starts: vec![],
            offsets: Offsets::new(),
            end: Place {
                byte: 0,
                char: 0,
                line: 1,
            },
            rect: Rect::ZERO,
        }
    }

    /// `bytes` is the length of the row's text without its newline.
    fn push(&mut self, x: f32, row: Arc<Row>, bytes: usize) {
        let y = self.rect.bottom().round_to_pixels(self.pixels_per_point);
        let pos = egui::pos2(x, y);
        self.starts.push(self.end);
        self.rect |= Rect::from_min_size(pos, row.size);
        self.end.byte += bytes + usize::from(row.ends_with_newline);
        self.end.char += row.char_count_including_newline();
        self.end.line += usize::from(row.ends_with_newline);
        self.placed.push(PlacedRow { pos, row });
    }

    /// Takes whole lines from another layout. `more` says that a line follows them here.
    fn keep(&mut self, old: &Layout, rows: Range<usize>, more: bool) {
        self.placed.reserve(rows.len());
        self.starts.reserve(rows.len());
        for index in rows.clone() {
            let placed = &old.galley.rows[index];
            let ended = placed.ends_with_newline;
            let bytes = old.starts[index + 1].byte - old.starts[index].byte;
            let mut row = placed.row.clone();
            let ends = if index + 1 == rows.end { more } else { ended };
            if ends != ended {
                Arc::make_mut(&mut row).ends_with_newline = ends;
            }
            if placed.glyphs.len() >= STEP
                && let Some(offsets) = old.offsets.get(&index)
            {
                self.offsets.insert(self.starts.len(), offsets.clone());
            }
            self.push(placed.pos.x, row, bytes - usize::from(ended));
        }
    }

    /// Lays out whole lines. `more` says that another one follows them.
    fn lay(&mut self, mut text: &str, more: bool) {
        loop {
            let cut = PART.min(text.len());
            let end = text.as_bytes()[cut..].iter().position(|b| *b == b'\n');
            let part = end.map_or(text, |end| &text[..cut + end]);
            let mut job = LayoutJob::default();
            job.wrap.max_width = self.wrap;
            let mut format = TextFormat::simple(self.font.clone(), Color32::PLACEHOLDER);
            format.line_height = self.line.set();
            // A section for each line: within one, egui kerns the first character of a line
            // with the last one of the line above.
            let mut lines = part.split_inclusive('\n');
            job.append(lines.next().unwrap_or_default(), 0., format.clone());
            for line in lines {
                job.append(line, 0., format.clone());
            }
            // Not `Fonts::layout_job`: its cache would keep these rows, triangles and all.
            let galley = self
                .ui
                .fonts(|fonts| layout(&mut fonts.lock().fonts, Arc::new(job)));
            let count = galley.rows.len();
            // Much shorter to read again than the laid out ones.
            let mut chars = part.chars();
            for (index, placed) in galley.rows.into_iter().enumerate() {
                let mut row = placed.row;
                let own = Arc::make_mut(&mut row);
                own.visuals = Default::default();
                own.glyphs.shrink_to_fit();
                // Build offsets during the same pass that measures this row.
                let glyphs = own.glyphs.len();
                let mut bytes = 0;
                if glyphs >= STEP {
                    let mut offsets = Vec::with_capacity(glyphs / STEP);
                    for _ in 0..glyphs / STEP {
                        bytes += chars.by_ref().take(STEP).map(char::len_utf8).sum::<usize>();
                        offsets.push(bytes);
                    }
                    bytes += chars
                        .by_ref()
                        .take(glyphs % STEP)
                        .map(char::len_utf8)
                        .sum::<usize>();
                    if bytes != glyphs {
                        self.offsets.insert(self.starts.len(), offsets.into());
                    }
                } else {
                    bytes = chars.by_ref().take(glyphs).map(char::len_utf8).sum();
                }
                if own.ends_with_newline {
                    chars.next();
                }
                if index + 1 == count {
                    own.ends_with_newline = more || end.is_some();
                }
                self.push(placed.pos.x, row, bytes);
            }
            match end {
                Some(end) => text = &text[cut + end + 1..],
                None => return,
            }
        }
    }

    fn finish(self, text: &str, probe: Arc<Galley>) -> Layout {
        let Self {
            font,
            line,
            wrap,
            pixels_per_point,
            placed,
            mut starts,
            end,
            rect,
            ..
        } = self;
        let conflicts = starts
            .iter()
            .any(|start| text[start.byte..].starts_with("<<<<<<<"));
        starts.push(end);
        // The color is not painted: `paint` gives the characters in view their own.
        let job = LayoutJob::simple(text.to_owned(), font, Color32::GRAY, wrap);
        let mut galley = Galley::concat(Arc::new(job), &[], pixels_per_point);
        galley.rows = placed;
        galley.rect = rect.round_ui();
        // egui reports a text wrapped at a width as no wider, if it is a rounding error.
        if rect.width() <= wrap + 1. {
            galley.rect.max.x = galley.rect.right().min(wrap).floor_ui();
        }
        galley.mesh_bounds = galley.rect;
        Layout {
            galley: Arc::new(galley),
            starts: Arc::new(starts),
            offsets: Arc::new(self.offsets),
            conflicts,
            probe,
            line,
            wrap,
        }
    }
}

#[cfg(test)]
mod tests;
