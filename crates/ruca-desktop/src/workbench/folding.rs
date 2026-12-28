//! Fold indented blocks in the source editor. The text field always lays out and
//! owns the whole document. A hidden line only loses its height in the layout, so
//! offsets, copying, undo and line numbers never notice a fold.
use super::{Icon, Rect, Sense, Ui, WidgetInfo, WidgetType, egui, icons, theme};
use egui::{
    Galley,
    cache::{ComputerMut, FrameCache},
    epaint::text::Row,
    text::{CCursor, CCursorRange, LayoutJob, TAB_SIZE},
    text_edit::{TextEditOutput, TextEditState},
};
use std::{
    collections::HashMap,
    ops::{Range, RangeInclusive},
    sync::{Arc, Weak},
};

/// The first and last line of a block, counted from one. Folding keeps the first.
type Block = [usize; 2];

/// With clicks alone, the text field below would take the same press as a drag.
pub(super) const GRAB: Sense = Sense::CLICK.union(Sense::DRAG);

/// The room above a conflict in its review, and that in the place of a stretch folded there.
pub(super) const HEAD: u8 = 30;
pub(super) const BAND: u8 = 22;

/// How many lines around one that is asked for come out of such a stretch with it.
const AROUND: usize = 20;

#[derive(Clone, Default)]
pub(super) struct Folds {
    /// In the review of conflicts, the lines that they begin with. The folded lines are then the
    /// stretches between them instead of blocks, and no indentation counts.
    pub heads: Option<Vec<usize>>,
    /// The layout the folds were last checked with. Unchanged on most frames.
    job: Weak<LayoutJob>,
    /// Sorted by first line. Blocks nest and never cross.
    folded: Vec<Block>,
    /// The text the folds belong to, kept only while there are any.
    text: String,
    /// Lines to show at the next layout.
    reveal: Option<RangeInclusive<usize>>,
    follow: bool,
}

/// How far a line is indented, counted from one. A blank line is not.
fn indent(line: &str) -> Option<usize> {
    let start = line.trim_start();
    let mut indent = 1;
    for byte in line[..line.len() - start.len()].bytes() {
        indent += match byte {
            b'\t' => TAB_SIZE - (indent - 1) % TAB_SIZE,
            _ => 1,
        };
    }
    (!start.is_empty()).then_some(indent)
}

/// Monaco's indentation range of the line `text` begins with, whose number is `head`. Blank
/// lines after a block stay visible, as it does for Python: they separate blocks, and the end
/// of the file remains reachable.
fn block(text: &str, head: usize) -> Option<Block> {
    let mut lines = text.split('\n');
    let own = lines.next().and_then(indent)?;
    let mut end = head;
    for (number, line) in (head + 1..).zip(lines) {
        match indent(line) {
            Some(deeper) if deeper > own => end = number,
            Some(_) => break,
            None => {}
        }
    }
    (end > head).then_some([head, end])
}

/// Whether the line `text` begins with has such a range, wherever that ends.
fn begins_block(text: &str) -> bool {
    let mut lines = text.split('\n');
    let own = lines.next().and_then(indent);
    own.is_some_and(|own| lines.find_map(indent).is_some_and(|next| next > own))
}

fn newlines(text: &[u8]) -> usize {
    text.iter().filter(|b| **b == b'\n').count()
}

/// Where the blocks lie after an edit. One the edit reached into is not among them.
fn moved(old: &str, new: &str, blocks: impl Iterator<Item = Block>) -> Vec<Block> {
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let (same, tail) = super::text_layout::common_ends(old, new);
    let first = newlines(&a[..same]) + 1;
    let last = first + newlines(&a[same..a.len() - tail]);
    let now = first + newlines(&b[same..b.len() - tail]);
    blocks
        .filter_map(|[head, end]| {
            if last <= head {
                Some([head + now - last, end + now - last])
            } else {
                (first > end).then_some([head, end])
            }
        })
        .collect()
}

impl Folds {
    fn sync(&mut self, job: &Arc<LayoutJob>) {
        if self.folded.is_empty() || self.job.as_ptr() == Arc::as_ptr(job) {
            return;
        }
        self.job = Arc::downgrade(job);
        // A new width or font lays out the same text again.
        if self.text == job.text {
            return;
        }
        self.folded = moved(&self.text, &job.text, self.folded.iter().copied());
        // A block that now ends elsewhere would hide lines the user did not fold.
        let (mut line, mut rest) = (1, job.text.as_str());
        let given = self.heads.is_some();
        self.folded.retain(|&[head, end]| {
            if given {
                return true;
            }
            for _ in line..head {
                rest = rest.split_once('\n').map_or("", |(_, after)| after);
            }
            line = head;
            block(rest, head) == Some([head, end])
        });
        self.text.clone_from(&job.text);
    }

    /// Folds these stretches of the text's lines, which are counted from zero.
    pub fn give(&mut self, text: &str, stretches: Vec<Range<usize>>) {
        self.folded = stretches.iter().map(|s| [s.start, s.end]).collect();
        text.clone_into(&mut self.text);
    }

    /// Shows some lines of them again, counted the same.
    pub fn open(&mut self, lines: &Range<usize>) {
        let cut = |&[head, end]: &Block| {
            let [from, to] = [lines.start, lines.end].map(|at| at.clamp(head, end));
            [[head, from], [to, end]]
        };
        let folded = self.folded.iter().flat_map(cut);
        self.folded = folded.filter(|[head, end]| head < end).collect();
    }

    /// The stretches that are folded: each from after its first number to its second.
    pub fn stretches(&self) -> &[Block] {
        &self.folded
    }

    pub fn layout(&mut self, ui: &Ui, galley: Arc<Galley>) -> Arc<Galley> {
        self.sync(&galley.job);
        if let Some(lines) = self.reveal.take() {
            let hides = |[head, end]: &Block| head < lines.end() && lines.start() <= end;
            if self.heads.is_none() {
                self.folded.retain(|block| !hides(block));
            } else if self.folded.iter().any(hides) {
                self.open(&(lines.start().saturating_sub(1 + AROUND)..lines.end() + AROUND));
            }
            self.follow = true;
        }
        let heads = self.heads.as_deref().unwrap_or_default();
        if self.folded.is_empty() {
            self.text = String::new();
            if heads.is_empty() {
                return galley;
            }
        }
        let mut hidden: Vec<Block> = vec![];
        for &[head, end] in &self.folded {
            if hidden.last().is_none_or(|outer| outer[1] < head) {
                hidden.push([head + 1, end]);
            }
        }
        let mut rooms: Vec<(usize, u8)> = heads.iter().map(|line| (*line, HEAD)).collect();
        if self.heads.is_some() {
            rooms.extend(hidden.iter().map(|[first, _]| (*first, BAND)));
            rooms.sort();
        }
        let key = Key {
            galley: &galley,
            hidden: &hidden,
            rooms: &rooms,
        };
        ui.memory_mut(|m| {
            m.caches
                .cache::<FrameCache<Collapsed, Collapse>>()
                .get(key)
                .shown
        })
    }

    /// Unfolds what hides any of these lines, once the text is laid out next.
    pub fn reveal(&mut self, lines: RangeInclusive<usize>) {
        self.reveal = Some(lines);
    }

    /// Whether a fold was just opened to show the caret, whose place moved with it.
    pub fn follow(&mut self) -> bool {
        std::mem::take(&mut self.follow)
    }

    fn place(&self, line: usize) -> Result<usize, usize> {
        self.folded.binary_search_by_key(&line, |block| block[0])
    }

    pub fn is_folded(&self, line: usize) -> bool {
        self.heads.is_none() && self.place(line).is_ok()
    }

    /// Arrow keys and the pointer pass over a fold, as in Monaco.
    pub fn step_over(&self, ui: &Ui, output: &mut TextEditOutput, before: Option<CCursorRange>) {
        let (Some(mut range), Some(before)) = (output.state.cursor.char_range(), before) else {
            return;
        };
        let (at, from) = (range.primary.index, before.primary.index);
        if self.folded.is_empty() || at == from || output.response.changed() {
            return;
        }
        let rows = &output.galley.rows;
        let row = output.galley.layout_from_cursor(range.primary).row;
        if rows[row].height() > 0. {
            return;
        }
        let empty = range.is_empty();
        let pointer = output.response.interact_pointer_pos().is_some();
        let next = (row..rows.len()).find(|i| at > from && !pointer && rows[*i].height() > 0.);
        let index = if next.is_none() && at > from && !pointer && !empty {
            // Select All, or a selection extended past a fold that ends the file.
            output.galley.end().index
        } else {
            let Some(row) = next.or_else(|| (0..row).rev().find(|i| rows[*i].height() > 0.)) else {
                return;
            };
            let column = match range.h_pos.filter(|_| !pointer) {
                Some(x) => rows[row].char_at(x),
                None if next.is_some() => 0,
                None => rows[row].char_count_excluding_newline(),
            };
            let before = rows[..row].iter().map(|r| r.char_count_including_newline());
            before.sum::<usize>() + column
        };
        range.primary = CCursor {
            index,
            prefer_next_row: true,
        };
        if empty {
            range.secondary = range.primary;
        }
        output.state.cursor.set_char_range(Some(range));
        output.state.clone().store(ui.ctx(), output.response.id);
        ui.ctx().request_repaint();
    }

    /// Any other way for the caret into a fold opens it: an edit, undo or a bracket jump.
    pub fn uncover(&mut self, ui: &Ui, output: &TextEditOutput) {
        let Some(range) = output.state.cursor.char_range() else {
            return;
        };
        if self.folded.is_empty() || !(range.is_empty() || output.response.changed()) {
            return;
        }
        let rows = &output.galley.rows;
        let row = output.galley.layout_from_cursor(range.primary).row;
        if rows[row].height() == 0. {
            let line = rows[..row].iter().filter(|r| r.ends_with_newline).count() + 1;
            self.reveal(line..=line);
            ui.ctx().request_repaint();
        }
    }

    /// The gutter's chevron: under the pointer, and always while folded. `text` begins with
    /// the line.
    pub fn chevron(&self, ui: &Ui, line: usize, text: &str, lane: Rect, hovered: bool) -> bool {
        if self.heads.is_some() || !begins_block(text) {
            return false;
        }
        let folded = self.is_folded(line);
        let button = ui.interact(lane, ui.id().with(("fold", line)), GRAB);
        button.widget_info(|| {
            let verb = if folded { "Unfold" } else { "Fold" };
            WidgetInfo::labeled(
                WidgetType::Button,
                ui.is_enabled(),
                format!("{verb} line {line}"),
            )
        });
        if folded || hovered || button.has_focus() {
            let p = theme::palette(ui.ctx());
            let (icon, ink) = (
                if folded {
                    Icon::ChevronRight
                } else {
                    Icon::ChevronDown
                },
                if button.hovered() {
                    p.foreground
                } else {
                    p.muted_foreground
                },
            );
            let side = egui::Vec2::splat(lane.width());
            icons::paint(
                ui.painter(),
                Rect::from_center_size(lane.center(), side),
                icon,
                ink,
            );
        }
        button
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    }

    /// The marker after a folded line. `row` is the line's last row.
    pub fn marker(&self, ui: &Ui, line: usize, row: Rect) -> bool {
        let rect = marker_rect(row);
        let button = ui.interact(rect, ui.id().with(("folded", line)), GRAB);
        button.widget_info(|| {
            WidgetInfo::labeled(
                WidgetType::Button,
                ui.is_enabled(),
                format!("Show lines hidden by line {line}"),
            )
        });
        let p = theme::palette(ui.ctx());
        let alpha = if button.hovered() { 0.4 } else { 0.2 };
        ui.painter()
            .rect_filled(rect, 3., p.muted_foreground.gamma_multiply(alpha));
        let icon = Rect::from_center_size(rect.center(), egui::Vec2::splat(12.));
        icons::paint(ui.painter(), icon, Icon::Ellipsis, p.foreground);
        button
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Click to expand the range.")
            .clicked()
    }

    /// Folds or unfolds the block that starts at `line`. A caret inside goes to that
    /// line's end.
    pub fn toggle(&mut self, line: usize, galley: &Galley, state: &mut TextEditState) {
        match self.place(line) {
            Ok(at) => {
                self.folded.remove(at);
            }
            Err(at) => {
                let start = crate::find::line_start(galley.text(), line);
                let Some([head, end]) = block(&galley.text()[start..], line) else {
                    return;
                };
                self.folded.insert(at, [head, end]);
                galley.text().clone_into(&mut self.text);
                let mut lines = galley.text().split('\n').map(|l| l.chars().count() + 1);
                let from = lines.by_ref().take(head).sum::<usize>() - 1;
                let to = from + lines.take(end - head).sum::<usize>();
                let inside = |at: CCursor| from < at.index && at.index <= to;
                if let Some(range) = state.cursor.char_range()
                    && (inside(range.primary) || inside(range.secondary))
                {
                    let caret = CCursorRange::one(CCursor::new(from));
                    state.cursor.set_char_range(Some(caret));
                }
            }
        }
    }
}

pub(super) fn marker_rect(row: Rect) -> Rect {
    let size = egui::vec2(18., (row.height() - 4.).max(8.));
    Rect::from_center_size(egui::pos2(row.right() + 15., row.center().y), size)
}

#[derive(Clone, Copy)]
struct Key<'a> {
    galley: &'a Arc<Galley>,
    hidden: &'a [Block],
    /// The lines with room above them, and how much.
    rooms: &'a [(usize, u8)],
}

impl std::hash::Hash for Key<'_> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        Arc::as_ptr(self.galley).hash(state);
        self.hidden.hash(state);
        self.rooms.hash(state);
    }
}

#[derive(Clone)]
struct Collapsed {
    /// Held so that no other layout can take its address, which is the key.
    _source: Arc<Galley>,
    shown: Arc<Galley>,
}

#[cfg(test)]
thread_local! {
    /// How many rows were made flat.
    pub(super) static FLAT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Keeps the rows without height that the last layouts have, by the address of the row each was
/// made from: an edit changes a few, and may hide many thousands. The row they were made from is
/// kept for its address only, which no other one can have as long as somebody knows it.
#[derive(Default)]
struct Collapse(HashMap<usize, (Weak<Row>, Weak<Row>)>);

impl Collapse {
    fn flat(&mut self, row: &Arc<Row>) -> Arc<Row> {
        let kept = self.0.entry(Arc::as_ptr(row) as usize);
        let kept = kept.or_insert_with(|| (Arc::downgrade(row), Weak::new()));
        if let Some(flat) = kept.1.upgrade() {
            return flat;
        }
        #[cfg(test)]
        FLAT.set(FLAT.get() + 1);
        // The glyphs stay: egui counts them to turn a row into text offsets.
        let mut flat = (**row).clone();
        flat.size.y = 0.;
        flat.visuals = Default::default();
        let flat = Arc::new(flat);
        kept.1 = Arc::downgrade(&flat);
        flat
    }
}

impl ComputerMut<Key<'_>, Collapsed> for Collapse {
    fn compute(&mut self, key: Key<'_>) -> Collapsed {
        let mut shown = (**key.galley).clone();
        let mut hidden = key.hidden.iter().peekable();
        let mut rooms = key.rooms.iter().peekable();
        let (mut line, mut bottom, mut shift, mut skipped) = (1, 0., 0., false);
        for placed in &mut shown.rows {
            while hidden.next_if(|block| block[1] < line).is_some() {}
            let inside = hidden.peek().is_some_and(|block| block[0] <= line);
            let mut room = 0.;
            while let Some((_, height)) = rooms.next_if(|(at, _)| *at <= line) {
                room += f32::from(*height);
            }
            line += usize::from(placed.ends_with_newline);
            if inside {
                bottom += room;
                placed.pos.y = bottom;
                placed.row = self.flat(&placed.row);
                skipped = true;
            } else {
                if std::mem::take(&mut skipped) {
                    shift = placed.pos.y - bottom;
                }
                shift -= room;
                placed.pos.y -= shift;
                bottom = placed.max_y();
            }
        }
        self.0.retain(|_, (_, flat)| flat.strong_count() > 0);
        shown.rect.max.y = bottom;
        Collapsed {
            _source: key.galley.clone(),
            shown: Arc::new(shown),
        }
    }
}

#[cfg(test)]
mod tests;
