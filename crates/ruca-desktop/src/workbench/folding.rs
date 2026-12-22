//! Fold indented blocks in the source editor. The text field always lays out and
//! owns the whole document. A hidden line only loses its height in the layout, so
//! offsets, copying, undo and line numbers never notice a fold.
use super::{Icon, Rect, Sense, Ui, WidgetInfo, WidgetType, egui, icons, theme};
use egui::{
    Galley,
    cache::{ComputerMut, FrameCache},
    text::{CCursor, CCursorRange, LayoutJob, TAB_SIZE},
    text_edit::{TextEditOutput, TextEditState},
};
use std::{
    ops::RangeInclusive,
    sync::{Arc, Weak},
};

/// The first and last line of a block, counted from one. Folding keeps the first.
type Block = [usize; 2];

/// With clicks alone, the text field below would take the same press as a drag.
const GRAB: Sense = Sense::CLICK.union(Sense::DRAG);

#[derive(Clone, Default)]
pub(super) struct Folds {
    /// The layout the blocks were read from. Unchanged on most frames.
    job: Weak<LayoutJob>,
    /// Sorted by first line. Blocks nest and never cross.
    blocks: Vec<Block>,
    /// The first lines of the folded blocks, sorted.
    folded: Vec<usize>,
    /// The text the folds belong to, kept only while there are any.
    text: String,
    /// Lines to show at the next layout.
    reveal: Option<RangeInclusive<usize>>,
    follow: bool,
}

/// Monaco's indentation ranges. Blank lines after a block stay visible, as it does
/// for Python: they separate blocks, and the end of the file remains reachable.
fn blocks(text: &str) -> Vec<Block> {
    let mut number = text.bytes().filter(|b| *b == b'\n').count() + 1;
    let mut blocks = vec![];
    // Indentation, counted from one, and the line a block above it would end before.
    let mut below = vec![(0, number + 1)];
    for line in text.rsplit('\n') {
        let start = line.trim_start();
        let mut indent = 1;
        for byte in line[..line.len() - start.len()].bytes() {
            indent += match byte {
                b'\t' => TAB_SIZE - (indent - 1) % TAB_SIZE,
                _ => 1,
            };
        }
        let last = below.len() - 1;
        if start.is_empty() {
            below[last].1 = number;
        } else {
            if below[last].0 > indent {
                below.retain(|(deeper, _)| *deeper <= indent);
                blocks.push([number, below[below.len() - 1].1 - 1]);
            }
            let last = below.len() - 1;
            if below[last].0 == indent {
                below[last].1 = number;
            } else {
                below.push((indent, number));
            }
        }
        number -= 1;
    }
    blocks.reverse();
    blocks
}

fn newlines(text: &[u8]) -> usize {
    text.iter().filter(|b| **b == b'\n').count()
}

/// Where the blocks lie after an edit. One the edit reached into is not among them.
fn moved(old: &str, new: &str, blocks: impl Iterator<Item = Block>) -> Vec<Block> {
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let same = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    let tail = a[same..]
        .iter()
        .rev()
        .zip(b[same..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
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
    fn block(&self, head: usize) -> Option<Block> {
        let at = self.blocks.binary_search_by_key(&head, |b| b[0]).ok()?;
        Some(self.blocks[at])
    }

    fn sync(&mut self, job: &Arc<LayoutJob>) {
        if self.job.as_ptr() == Arc::as_ptr(job) {
            return;
        }
        self.job = Arc::downgrade(job);
        // A new width or font lays out the same text again.
        if !self.folded.is_empty() && self.text == job.text {
            return;
        }
        let folded = self.folded.iter().filter_map(|head| self.block(*head));
        let kept = moved(&self.text, &job.text, folded);
        self.blocks = blocks(&job.text);
        // A block that now ends elsewhere would hide lines the user did not fold.
        self.folded = kept
            .into_iter()
            .filter(|b| self.block(b[0]) == Some(*b))
            .map(|b| b[0])
            .collect();
        self.text.clear();
        if !self.folded.is_empty() {
            self.text.push_str(&job.text);
        }
    }

    pub fn layout(&mut self, ui: &Ui, galley: Arc<Galley>) -> Arc<Galley> {
        self.sync(&galley.job);
        if let Some(lines) = self.reveal.take() {
            let mut folded = std::mem::take(&mut self.folded);
            folded.retain(|head| {
                self.block(*head)
                    .is_some_and(|[head, end]| *lines.end() <= head || end < *lines.start())
            });
            self.folded = folded;
            self.follow = true;
        }
        if self.folded.is_empty() {
            return galley;
        }
        let mut hidden: Vec<Block> = vec![];
        for [head, end] in self.folded.iter().filter_map(|head| self.block(*head)) {
            if hidden.last().is_none_or(|outer| outer[1] < head) {
                hidden.push([head + 1, end]);
            }
        }
        let key = Key {
            galley: &galley,
            hidden: &hidden,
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

    pub fn is_folded(&self, line: usize) -> bool {
        self.folded.binary_search(&line).is_ok()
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

    /// The gutter's chevron: under the pointer, and always while folded.
    pub fn chevron(&self, ui: &Ui, line: usize, lane: Rect, hovered: bool) -> bool {
        if self.block(line).is_none() {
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
        match self.folded.binary_search(&line) {
            Ok(at) => {
                self.folded.remove(at);
            }
            Err(at) => {
                let Some([head, end]) = self.block(line) else {
                    return;
                };
                self.folded.insert(at, line);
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
}

impl std::hash::Hash for Key<'_> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        Arc::as_ptr(self.galley).hash(state);
        self.hidden.hash(state);
    }
}

#[derive(Clone)]
struct Collapsed {
    /// Held so that no other layout can take its address, which is the key.
    _source: Arc<Galley>,
    shown: Arc<Galley>,
}

#[derive(Default)]
struct Collapse;

impl ComputerMut<Key<'_>, Collapsed> for Collapse {
    fn compute(&mut self, key: Key<'_>) -> Collapsed {
        let mut shown = (**key.galley).clone();
        let mut hidden = key.hidden.iter().peekable();
        let (mut line, mut bottom, mut shift, mut skipped) = (1, 0., 0., false);
        for placed in &mut shown.rows {
            while hidden.next_if(|block| block[1] < line).is_some() {}
            let inside = hidden.peek().is_some_and(|block| block[0] <= line);
            line += usize::from(placed.ends_with_newline);
            if inside {
                // The glyphs stay: egui counts them to turn a row into text offsets.
                placed.pos.y = bottom;
                let row = Arc::make_mut(&mut placed.row);
                row.size.y = 0.;
                row.visuals = Default::default();
                skipped = true;
            } else {
                if std::mem::take(&mut skipped) {
                    shift = placed.pos.y - bottom;
                }
                placed.pos.y -= shift;
                bottom = placed.max_y();
            }
        }
        shown.rect.max.y = bottom;
        Collapsed {
            _source: key.galley.clone(),
            shown: Arc::new(shown),
        }
    }
}

#[cfg(test)]
mod tests;
