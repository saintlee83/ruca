//! What Monaco marks in the text by itself: the line with the cursor, the other places of the
//! selected word or the one at the cursor, characters that mislead, and the problems of a JSON
//! file. All are found anew in each frame, and only in the rows and columns in view.
mod misleading;

use super::{
    egui,
    json_problems::Problem,
    text_layout::{Layout, Place},
    typing,
};
use crate::{find::Find, theme};
use egui::{
    Color32, Context, Id, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui,
    epaint::text::Row, text::CCursorRange, vec2,
};
use regex::Regex;
use std::{
    ops::Range,
    sync::{Arc, LazyLock},
};

/// Monaco looks for no longer text elsewhere, in characters.
const LONGEST: usize = 200;
/// How much of a row is looked at, in bytes. Only one with thousands of characters that have no
/// width shows more.
const WIDEST: usize = 20_000;

/// `at` with up to `by` bytes more on both sides, as far as its lines go.
fn around(text: &str, at: Range<usize>, by: usize) -> Range<usize> {
    let from = text.floor_char_boundary(at.start.saturating_sub(by));
    let to = text.ceil_char_boundary((at.end + by).min(text.len()));
    let line = text[from..at.start].rfind('\n');
    let end = text[at.end..to].find('\n');
    line.map_or(from, |line| from + line + 1)..end.map_or(to, |end| at.end + end)
}

/// The word around the caret at `at`, or the one it touches.
fn word_at(text: &str, at: usize) -> Option<Range<usize>> {
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w+").expect("a valid pattern"));
    // A character has up to four bytes.
    let line = around(text, at..at, 4 * LONGEST);
    let mut words = WORD.find_iter(&text[line.clone()]);
    let word = words.find(|word| line.start + word.end() >= at)?;
    let word = line.start + word.start()..line.start + word.end();
    let short = text[word.clone()].chars().count() <= LONGEST;
    (word.start <= at && short).then_some(word)
}

/// The pattern for `text`, kept while it is the same one.
fn pattern(ctx: &Context, id: Id, text: &str, word: bool, case: bool) -> Option<Arc<Regex>> {
    // A copy of the pattern itself would search without what the first one has prepared.
    type Kept = (String, [bool; 2], Arc<Regex>);
    let id = id.with("elsewhere");
    let kept = ctx.data(|d| d.get_temp::<Kept>(id));
    if let Some((_, _, pattern)) =
        kept.filter(|(of, options, _)| of == text && *options == [word, case])
    {
        return Some(pattern);
    }
    let pattern = Arc::new(Find::elsewhere(text, word, case)?);
    let kept: Kept = (text.to_owned(), [word, case], pattern.clone());
    ctx.data_mut(|d| d.insert_temp(id, kept));
    Some(pattern)
}

pub(super) struct Look {
    id: Id,
    p: theme::Palette,
    /// The start and end of the selection. In a long line it takes a while to find them.
    pub ends: Option<[Place; 2]>,
    /// The line with the cursor, unless something is selected.
    line: Option<usize>,
    band: Option<Rect>,
    /// What finds a word elsewhere, how many bytes it can have, and what is selected of it.
    word: Option<(Arc<Regex>, usize, Range<usize>)>,
    /// Characters that look like others are marked.
    pub alike: bool,
    pub problems: Arc<Vec<Problem>>,
    under: Vec<Shape>,
    over: Vec<Shape>,
    pointer: Option<Pos2>,
    /// What the pointer is on, and what is said of it.
    said: Option<(Rect, Vec<String>)>,
}

impl Look {
    /// `case` tells whether the search is for the same capitals, and `current` which match of it
    /// is selected.
    pub fn new(
        ui: &Ui,
        field: &Response,
        cursor: Option<CCursorRange>,
        laid: &Layout,
        case: bool,
        current: Option<&Range<usize>>,
    ) -> Self {
        let (ctx, id, text) = (ui.ctx(), field.id, laid.text());
        // What an input method composes is selected, but the cursor is still behind it.
        let composing = typing::composing(ctx, id);
        let ends = cursor.map(|range| {
            let start = laid.place(range.sorted_cursors()[0].index);
            let end = range.sorted_cursors()[1].index;
            let end = if end == start.char {
                start
            } else {
                laid.place(end)
            };
            [start, end]
        });
        let line = ends.filter(|[start, end]| composing || start == end);
        let word = ends.filter(|_| !composing && field.has_focus());
        let word = word.and_then(|[start, end]| {
            let selected = start.byte..end.byte;
            let (range, whole, case) = if selected.is_empty() {
                (word_at(text, start.byte)?, true, true)
            } else if start.line == end.line
                && end.char - start.char <= LONGEST
                && current != Some(&selected)
                && !text[selected.clone()].trim().is_empty()
            {
                (selected.clone(), false, case)
            } else {
                return None;
            };
            // A letter and its capital can have a different number of bytes.
            let longest = 3 * range.len() + 4;
            Some((
                pattern(ctx, id, &text[range], whole, case)?,
                longest,
                selected,
            ))
        });
        Self {
            id,
            p: theme::palette(ctx),
            ends,
            line: line.map(|[_, end]| end.line),
            band: None,
            word,
            alike: true,
            problems: Arc::default(),
            under: vec![],
            over: vec![],
            pointer: ctx.pointer_hover_pos().filter(|_| field.contains_pointer()),
            said: None,
        }
    }

    /// The color of a line's number.
    pub fn number(&self, line: usize) -> Color32 {
        if self.line == Some(line) {
            self.p.foreground
        } else {
            self.p.muted_foreground
        }
    }

    /// Marks what is in a row, whose characters from `column` on are the bytes `seen` of `text`.
    pub fn row(
        &mut self,
        text: &str,
        line: usize,
        row: &Row,
        rect: Rect,
        column: usize,
        seen: Range<usize>,
    ) {
        if self.line == Some(line) {
            self.band = Some(self.band.map_or(rect, |band| band.union(rect)));
        }
        let end = text.floor_char_boundary(seen.end.min(seen.start + WIDEST));
        let seen = seen.start..end;
        // The place of some bytes in this row, at least as wide as `least`.
        let place = |at: Range<usize>, least: f32| {
            let [from, to] = [at.start, at.end].map(|at| {
                let at = at.clamp(seen.start, seen.end);
                rect.left() + row.x_offset(column + text[seen.start..at].chars().count())
            });
            let least = ((least - (to - from)) / 2.).max(0.);
            Rect::from_x_y_ranges(from - least..=to + least, rect.y_range())
        };
        if let Some((word, longest, selected)) = &self.word {
            let around = around(text, seen.clone(), *longest);
            for found in word.find_iter(&text[around.clone()]) {
                let found = around.start + found.start()..around.start + found.end();
                let here = found.start < seen.end && found.end > seen.start;
                let is_selected = found.start < selected.end && found.end > selected.start;
                if !here || !selected.is_empty() && is_selected {
                    continue;
                }
                let at = place(found, 0.);
                self.under
                    .push(Shape::rect_filled(at, 2., self.p.wash(0.08)));
                let edge = Stroke::new(1., self.p.wash(0.35));
                self.under
                    .push(Shape::rect_stroke(at, 2., edge, StrokeKind::Inside));
            }
        }
        let mut run = None::<(Range<usize>, Vec<String>)>;
        let mut runs = vec![];
        for mark in misleading::find(text, seen.clone(), self.alike) {
            let end = mark.at + mark.char.len_utf8();
            match &mut run {
                Some((at, said)) if at.end == mark.at => {
                    at.end = end;
                    said.push(mark.to_string());
                }
                _ => runs.extend(run.replace((mark.at..end, vec![mark.to_string()]))),
            }
        }
        for (at, mut said) in runs.into_iter().chain(run) {
            let at = place(at, 5.);
            let color = self.p.status_warning;
            self.over
                .push(Shape::rect_filled(at, 1., color.gamma_multiply(0.2)));
            let edge = Stroke::new(1., color);
            self.over
                .push(Shape::rect_stroke(at, 1., edge, StrokeKind::Inside));
            let more = said.len().saturating_sub(8);
            if more > 0 {
                said.truncate(8);
                said.push(format!("and {more} more"));
            }
            say(&mut self.said, self.pointer, at, said);
        }
        for problem in self.problems.iter() {
            let Range { start, end } = problem.at;
            if start < seen.end && end > seen.start {
                let at = place(start..end, 6.);
                let color = problem.color(&self.p);
                self.over.push(wave(at, color));
                let said = vec![problem.message.to_owned()];
                say(&mut self.said, self.pointer, at, said);
            }
        }
    }

    /// All marks in the order they are painted, with those of others between them. Says what is
    /// under the pointer.
    pub fn finish(self, ui: &Ui, clip: Rect, others: Vec<Shape>) -> Vec<Shape> {
        let mut shapes = vec![];
        if let Some(band) = self.band {
            let band = Rect::from_x_y_ranges(clip.x_range(), band.y_range());
            shapes.push(Shape::rect_filled(band, 0., self.p.wash(0.04)));
            let edge = Stroke::new(1., self.p.wash(0.12));
            for y in [band.top() + 0.5, band.bottom() - 0.5] {
                shapes.push(Shape::hline(band.x_range(), y, edge));
            }
        }
        shapes.extend(self.under);
        shapes.extend(others);
        shapes.extend(self.over);
        if let Some((at, said)) = self.said {
            ui.interact(at, self.id.with("marked"), Sense::hover())
                .on_hover_text(said.join("\n"));
        }
        shapes
    }
}

fn say(said: &mut Option<(Rect, Vec<String>)>, pointer: Option<Pos2>, at: Rect, what: Vec<String>) {
    // A thin mark is hard to hit.
    let near = at.expand2(vec2(2., 0.));
    if pointer.is_some_and(|pointer| near.contains(pointer)) {
        said.get_or_insert((near, vec![])).1.extend(what);
    }
}

/// Monaco's wavy line below an error.
fn wave(at: Rect, color: Color32) -> Shape {
    let steps = (at.width() / 2.).ceil() as usize;
    let points = (0..=steps).map(|step| {
        let up = if step % 2 == 0 { 0. } else { 2. };
        egui::pos2(at.left() + 2. * step as f32, at.bottom() - 1. - up)
    });
    Shape::line(points.collect(), Stroke::new(1., color))
}
