//! Find in a text that is drawn by many labels, such as Markdown: where its matches are, and the
//! comments of a page of diffs with theirs.
use super::mark;
use crate::markdown::search_text;
use eframe::egui::{self, Id, Rect, Response, Shape, Ui, Vec2};
use regex::Regex;
use std::sync::Arc;

/// Lays all of a text out on a layer nobody sees, as what is out of sight is not painted, and says
/// where its matches are, by their number and from its own corner on. `source` is what of it is
/// searched.
pub(crate) fn measure(
    ui: &Ui,
    id: Id,
    bounds: Rect,
    source: &str,
    pattern: &Regex,
    draw: impl FnOnce(&mut Ui) -> Response,
) -> Vec<(usize, Rect)> {
    let layer = egui::LayerId::new(egui::Order::Background, id);
    let mut measure = Ui::new(
        ui.ctx().clone(),
        layer.id,
        egui::UiBuilder::new()
            .layer_id(layer)
            .layout(*ui.layout())
            .style(ui.style().clone())
            .max_rect(bounds)
            .disabled(),
    );
    measure.set_clip_rect(Rect::EVERYTHING);
    // A screen reader would meet the text twice in this pass.
    let ctx = ui.ctx();
    ctx.accesskit_node_builder(layer.id, |node| node.set_hidden());
    let drawn = ctx.with_accessibility_parent(layer.id, || draw(&mut measure));
    let origin = drawn.rect.min.to_vec2();
    let list = ctx.graphics_mut(|g| std::mem::take(g.entry(layer)));
    let mut found = vec![];
    marks(&list, source, pattern, |n, rect| {
        found.push((n, rect.translate(-origin)));
    });
    found
}

/// Turn non-overlapping byte matches into one rectangle per wrapped line.
/// Walk glyphs once, even for a one-letter query in a large code block.
fn marks(
    list: &egui::layers::PaintList,
    source: &str,
    pattern: &Regex,
    mut emit: impl FnMut(usize, egui::Rect),
) {
    let found = pattern.find_iter(source).filter(|hit| !hit.is_empty());
    let mut found = found.enumerate().peekable();
    let mut cursor = 0;
    for shape in list.all_entries() {
        let egui::Shape::Text(text) = &shape.shape else {
            continue;
        };
        let run = text.galley.text();
        // Consume labels in order, skipping the paragraph separators in
        // the projection and decorative controls in the paint list. Never
        // seek forward to a different occurrence with the same words.
        if run.is_empty() || run == "\n" || text.galley.job.halign == egui::Align::RIGHT {
            continue;
        }
        let mut remaining = &source[cursor..];
        if !remaining.starts_with(run) {
            remaining = remaining.trim_start_matches('\n');
        }
        if !remaining.starts_with(run) {
            continue;
        }
        let mut byte = source.len() - remaining.len();
        cursor = byte + run.len();
        while found.peek().is_some_and(|(_, hit)| hit.end() <= byte) {
            found.next();
        }
        for row in &text.galley.rows {
            if found.peek().is_none_or(|(_, hit)| hit.start() >= cursor) {
                break;
            }
            let mut mark = egui::Rect::NOTHING;
            let origin = text.pos.to_vec2() + row.pos.to_vec2();
            for glyph in &row.glyphs {
                let Some(&(n, hit)) = found.peek() else { break };
                if byte >= hit.start() {
                    mark = mark.union(glyph.logical_rect());
                }
                byte += glyph.chr.len_utf8();
                if byte >= hit.end() {
                    emit(n, mark.translate(origin));
                    mark = egui::Rect::NOTHING;
                    found.next();
                }
            }
            // A single hit can continue on the next line or in the next
            // styled label. Advance its index only at its final glyph.
            if mark.is_positive()
                && let Some(&(n, _)) = found.peek()
            {
                emit(n, mark.translate(origin));
            }
            byte += usize::from(row.ends_with_newline);
        }
    }
}

/// How many matches a pattern has in a text.
fn count(pattern: &Regex, source: &str) -> usize {
    let found = pattern.find_iter(source).filter(|hit| !hit.is_empty());
    found.count()
}

/// The search as a card between the lines marks it in its comments, one after the other.
pub(crate) struct InCard {
    pattern: Regex,
    /// Tells this question from others.
    asked: Id,
    /// The match gone to, by its number in the card.
    current: Option<usize>,
    /// It is on its way into view, so what hides it opens.
    going: bool,
    /// How many are in the comments before.
    before: usize,
    /// Where the match gone to was drawn.
    pub at: Option<Rect>,
}

/// The matches of one comment: how many there are, and which one is the match gone to.
#[derive(Clone, Copy)]
pub(crate) struct Here {
    count: usize,
    current: Option<usize>,
}

/// Where the matches of one comment were when it was laid out for this question and size.
#[derive(Clone)]
struct Measured {
    of: (Id, Id, Vec2),
    marks: Arc<Vec<(usize, Rect)>>,
}

impl InCard {
    pub fn new(pattern: Regex, asked: Id, current: Option<usize>, going: bool) -> Self {
        Self {
            pattern,
            asked,
            current,
            going,
            before: 0,
            at: None,
        }
    }

    /// Whether the match gone to is to come into view here.
    pub fn opens(&self) -> bool {
        self.going && self.current.is_some()
    }

    /// The next comment, whether or not it is drawn.
    pub fn next(&mut self, body: &str) -> Here {
        let count = count(&self.pattern, &search_text(body, false));
        let current = self.current.and_then(|at| at.checked_sub(self.before));
        self.before += count;
        let current = current.filter(|at| *at < count);
        Here { count, current }
    }

    /// Whether the match gone to is to come into view in this comment.
    pub fn opens_for(&self, here: Here) -> bool {
        self.going && here.current.is_some()
    }

    /// Draws a comment with its matches behind the text. `draw` takes whether all that is folded
    /// in it is to be open.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        body: &str,
        here: Here,
        mut draw: impl FnMut(&mut Ui, bool) -> Response,
    ) {
        if here.count == 0 {
            draw(ui, false);
            return;
        }
        let bounds = ui.available_rect_before_wrap();
        let behind = ui.painter().add(Shape::Noop);
        let id = ui.id().with(("find-in-comment", self.before));
        let rect = draw(ui, true).rect;
        let of = (self.asked, Id::new(body), rect.size());
        let known = ui.data(|d| d.get_temp::<Measured>(id));
        let known = known.filter(|known| known.of == of);
        let marks = known.map_or_else(
            || {
                let source = search_text(body, false);
                let draw = |ui: &mut Ui| draw(ui, true);
                let marks = measure(ui, id, bounds, &source, &self.pattern, draw);
                let marks = Arc::new(marks);
                // A new table is only measured in its first pass, and drawn in the next.
                if !ui.ctx().will_discard() {
                    let marks = marks.clone();
                    ui.data_mut(|d| d.insert_temp(id, Measured { of, marks }));
                }
                marks
            },
            |known| known.marks,
        );
        let origin = rect.min.to_vec2();
        let mut shapes = vec![];
        for (n, at) in marks.iter() {
            mark(&mut shapes, at.translate(origin), here.current == Some(*n));
        }
        ui.painter().set(behind, Shape::Vec(shapes));
        if let Some(current) = here.current {
            let place = marks.iter().find(|(n, _)| *n == current);
            self.at = Some(place.map_or(rect, |(_, at)| at.translate(origin)));
        }
    }
}
