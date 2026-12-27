//! Pad the live editor's *layout* for deletions and wrapped HEAD lines.
//! No prefix, filler, old text or synthetic newline enters the text buffer
//! or the selection/undo model, including while an IME is composing.
use crate::{
    editor_text, egui,
    find::{self, Find, Gone},
    theme,
    workbench::disk_change::lines::Lines,
};
use egui::{Galley, Id, Rect, Shape, Ui, pos2, text::LayoutJob, vec2};
use std::{
    ops::Range,
    sync::{Arc, Weak},
};

// Orca bounds the number of lines per side and the combined UTF-16 length.
const MAX_LINES: usize = 120_000;
const MAX_CHARS: usize = 6_000_000;

pub(crate) struct Display {
    original: String,
    version: Id,
    pub reveal: bool,
    /// The line of the cursor is what is revealed, and not the first change.
    pub at_cursor: bool,
    /// The widest original line seen. What can be scrolled to must not change with those in view.
    widest: f32,
    plan: Option<Plan>,
}

struct Plan {
    /// The layout this was made for. It stays the same one while its text does.
    source: Weak<Galley>,
    key: Id,
    lines: Lines,
    bands: Vec<Band>,
    // Vertical displacement of each real, possibly wrapped editor row.
    offsets: Vec<f32>,
    extra: f32,
    wrap: f32,
}

struct Band {
    top: f32,
    height: f32,
    old: u32,
    /// How many lines of the text there is now are above it.
    above: usize,
    added: bool,
    removed: bool,
}

/// A line of the original as it is shown.
fn laid(ui: &Ui, text: &str, font: &egui::FontId, wrap: f32) -> Arc<Galley> {
    let line = editor_text::Line::of(ui.ctx(), font);
    let ink = egui::Color32::WHITE;
    let mut job = LayoutJob::simple(text.to_owned(), font.clone(), ink, wrap);
    job.sections[0].format.line_height = line.set();
    ui.fonts(|f| f.layout_job(job))
}

impl Plan {
    fn new(ui: &Ui, key: Id, old: &str, galley: &Arc<Galley>, split: bool, wrap: f32) -> Self {
        let new = galley.text();
        let lines = Lines::comparing(old, new, crate::diff::show_whitespace(ui.ctx()));
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        let line = editor_text::Line::of(ui.ctx(), &font);
        let height = line.height;
        let mut offsets = Vec::with_capacity(galley.rows.len());
        let mut bands = vec![];
        let mut extra = 0.;
        let mut above = 0;
        let top = |i: usize| galley.rows.get(i).map_or(galley.size().y, |row| row.pos.y);
        let mut push = |left: u32, right: u32, changed: bool| {
            let left = if old.is_empty() { 0 } else { left };
            let y = top(offsets.len());
            let right_height = if right == 0 {
                0.
            } else {
                for row in &galley.rows[offsets.len()..] {
                    offsets.push(extra);
                    if row.ends_with_newline {
                        break;
                    }
                }
                top(offsets.len()) - y
            };
            // A trimmed match can still wrap differently. Avoid laying out
            // exact matches a second time on every edit.
            let left_height = if left == 0
                || (!changed && (!wrap.is_finite() || lines.exact(old, new, [left, right])))
            {
                0.
            } else if wrap.is_finite() {
                let text = lines.original(old, left);
                laid(ui, text, &font, wrap).size().y.max(height)
            } else {
                height
            };
            let h = left_height.max(right_height);
            bands.push(Band {
                top: y + extra,
                height: h,
                old: left,
                above,
                added: changed && right != 0 && !new.is_empty(),
                removed: changed && left != 0,
            });
            extra += h - right_height;
            above += usize::from(right != 0);
        };
        if split {
            for ([a, b], changed) in lines.aligned(old, new) {
                push(a, b, changed)
            }
        } else {
            // Unified hunks display all removed lines before the additions.
            let mut additions = vec![];
            for ([a, b], changed) in lines.aligned(old, new) {
                if changed {
                    if a != 0 {
                        push(a, 0, true)
                    }
                    if b != 0 {
                        additions.push(b)
                    }
                } else {
                    for n in additions.drain(..) {
                        push(0, n, true)
                    }
                    push(0, b, false);
                }
            }
            for n in additions {
                push(0, n, true)
            }
        }
        Self {
            source: Arc::downgrade(galley),
            key,
            lines,
            bands,
            offsets,
            extra,
            wrap,
        }
    }
}

/// Where some characters of a line laid out from `corner` on are, in each of its rows.
fn places(galley: &Galley, at: &Range<usize>, corner: egui::Pos2) -> Vec<Rect> {
    let mut before = 0;
    let place = |row| {
        let found = find::place((row, before), corner, at);
        before += row.glyphs.len();
        found
    };
    galley.rows.iter().filter_map(place).collect()
}

impl Display {
    pub fn new(original: String, reveal: bool) -> Self {
        Self {
            version: Id::new(&original),
            reveal,
            at_cursor: false,
            widest: 0.,
            original,
            plan: None,
        }
    }

    /// Has the cursor in view once this is drawn, whose rows are not where they were without it.
    pub fn seek_cursor(&mut self) {
        (self.reveal, self.at_cursor) = (true, true);
    }

    /// Goes on with what was shown until now, as after a save. If the text is another one, the
    /// rows are too, and the cursor that was to be in view has to be found again.
    pub fn keep(&mut self, old: Self) {
        if self.original == old.original {
            *self = old;
        } else if old.at_cursor {
            self.seek_cursor();
        }
    }

    pub fn identical(&self, draft: &str) -> bool {
        self.original == draft
    }

    pub fn limited(&self, draft: &str) -> bool {
        let too_many_lines = |text: &str| {
            text.len() >= MAX_LINES && text.match_indices('\n').nth(MAX_LINES - 1).is_some()
        };
        too_many_lines(&self.original)
            || too_many_lines(draft)
            || (self.original.len() + draft.len() > MAX_CHARS
                && self.original.encode_utf16().count() + draft.encode_utf16().count() > MAX_CHARS)
    }

    pub fn layout(
        &mut self,
        ui: &Ui,
        mut galley: Arc<Galley>,
        split: bool,
        wrap: f32,
    ) -> Arc<Galley> {
        let key = Id::new((
            split,
            crate::diff::show_whitespace(ui.ctx()),
            wrap.to_bits(),
            egui::TextStyle::Monospace.resolve(ui.style()),
            ui.ctx().pixels_per_point().to_bits(),
        ));
        // Another font or height lays the text out anew, which `source` tells.
        let made = |plan: &Plan| plan.key == key && plan.source.as_ptr() == Arc::as_ptr(&galley);
        if !self.plan.as_ref().is_some_and(made) {
            // A paste can cross the render limit *during* this frame.
            if self.limited(galley.text()) {
                self.plan = None;
                return galley;
            }
            self.plan = Some(Plan::new(ui, key, &self.original, &galley, split, wrap));
        }
        let Some(plan) = &self.plan else {
            return galley;
        };
        if plan.extra > 0. {
            let layout = Arc::make_mut(&mut galley);
            for (row, offset) in layout.rows.iter_mut().zip(&plan.offsets) {
                row.pos.y += offset;
            }
            layout.rect.max.y += plan.extra;
            layout.mesh_bounds.max.y += plan.extra;
        }
        galley
    }

    /// Finds in the removed lines what `find` asks for, once for each question and layout.
    fn search(&self, ui: &Ui, find: &mut Find) {
        let Some(plan) = &self.plan else { return };
        let source = plan.source.as_ptr() as usize;
        let key = Id::new((find.asked(), source, plan.key, self.version));
        if find.removed.key.replace(key) == Some(key) {
            return;
        }
        let mut found = vec![];
        if !find.query.is_empty()
            && find.line().is_none()
            && let Ok(pattern) = find.pattern()
        {
            let end = plan.source.upgrade().map_or(0, |new| new.text().len());
            for band in plan.bands.iter().filter(|band| band.removed) {
                let text = plan.lines.original(&self.original, band.old);
                let (mut byte, mut column) = (0, 0);
                for m in pattern.find_iter(text).filter(|m| !m.is_empty()) {
                    column += text[byte..m.start()].chars().count();
                    let start = column;
                    column += m.as_str().chars().count();
                    byte = m.end();
                    found.push(Gone {
                        line: band.old,
                        at: start..column,
                        before: plan.lines.after(band.above).unwrap_or(end),
                    });
                }
            }
        }
        find.removed.take(found);
        // The bar is above and says how many there are.
        ui.ctx().request_repaint();
    }

    /// Both sides share the editor scroll origin. The original is a set
    /// of selectable labels with no write path to either file. `edge` is where
    /// the editor's lines begin while they are not scrolled sideways.
    ///
    /// Marks what `find` finds in the removed lines. Returns the first and the last place of a
    /// match that is to be shown there, as if it was in the editor's own column.
    pub fn paint(
        &mut self,
        ui: &mut Ui,
        output: &egui::text_edit::TextEditOutput,
        left_width: f32,
        edge: f32,
        background: &mut Vec<Shape>,
        mut find: Option<&mut Find>,
    ) -> Option<[Rect; 2]> {
        if let Some(find) = &mut find {
            self.search(ui, find);
        }
        let plan = self.plan.as_ref()?;
        let origin = output.galley_pos;
        let clip = ui.clip_rect();
        // A separate scroll area keeps Edit's reading position. On entry
        // prefer the selected text, otherwise show the first change. Never
        // recenter while typing or after a background HEAD refresh.
        if std::mem::take(&mut self.reveal) {
            let selected = output
                .state
                .cursor
                .char_range()
                .filter(|r| self.at_cursor || !r.is_empty())
                .map(|r| output.galley.pos_from_cursor(r.primary).center().y);
            let changed = plan
                .bands
                .iter()
                .find(|b| b.added || b.removed)
                .map(|b| b.top);
            if let Some(target) = selected.or(changed) {
                let cursor = pos2(clip.center().x, origin.y + target);
                if self.at_cursor || !clip.contains(cursor) {
                    ui.scroll_to_rect(
                        Rect::from_center_size(cursor, vec2(1., 1.)),
                        Some(egui::Align::Center),
                    );
                }
            }
        }
        let p = theme::palette(ui.ctx());
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        let line = editor_text::Line::of(ui.ctx(), &font);
        let lift = line.lift(ui.ctx());
        // Between the numbers and the text there is room for this much.
        let sign = editor_text::fitting(ui.ctx(), &font, 1, 9.);
        let margin = origin.x - output.response.rect.left();
        let mut left = clip;
        let mut right = clip;
        if left_width > 0. {
            left.max.x = (clip.left() + left_width).min(clip.right());
            right.min.x = left.right();
            ui.painter()
                .vline(left.right(), clip.y_range(), p.hairline());
        }
        let first = plan
            .bands
            .partition_point(|b| origin.y + b.top + b.height < clip.top());
        for band in &plan.bands[first..] {
            let y = origin.y + band.top;
            if y > clip.bottom() {
                break;
            }
            let row = |column: Rect| Rect::from_x_y_ranges(column.x_range(), y..=y + band.height);
            if band.added {
                background.push(Shape::rect_filled(
                    row(right),
                    0,
                    p.git_added.gamma_multiply(0.14),
                ));
                ui.painter().with_clip_rect(right).text(
                    pos2(edge - 9., y + line.height / 2.),
                    egui::Align2::LEFT_CENTER,
                    "+",
                    sign.clone(),
                    p.git_added,
                );
            }
            if band.old == 0 {
                continue;
            }
            let rect = row(left);
            if band.removed {
                background.push(Shape::rect_filled(
                    rect,
                    0,
                    p.git_deleted.gamma_multiply(0.14),
                ));
            }
            let x = origin.x - left_width;
            let number = if band.removed {
                format!("{} −", band.old)
            } else {
                format!("{}  ", band.old)
            };
            let mut old = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("editor-original", self.version, band.old))
                    .max_rect(Rect::from_min_size(
                        pos2(x, y + lift),
                        vec2(plan.wrap, band.height),
                    )),
            );
            let mut shown = rect.intersect(clip);
            old.set_clip_rect(shown);
            let digits = number.chars().count();
            let small = editor_text::fitting(ui.ctx(), &font, digits, margin - 3.);
            old.painter().text(
                pos2(edge - left_width - 3., y + line.height / 2.),
                egui::Align2::RIGHT_CENTER,
                number,
                small,
                p.muted_foreground,
            );
            shown.min.x = shown.left().max(edge - left_width - 1.);
            old.set_clip_rect(shown);
            let text = plan.lines.original(&self.original, band.old);
            let ink = if band.removed {
                p.git_deleted
            } else {
                p.foreground
            };
            let text = egui::RichText::new(text)
                .font(font.clone())
                .color(ink)
                .line_height(line.set());
            if let Some(find) = find.as_deref().filter(|_| band.removed) {
                let gone = &find.removed.found;
                let own = |line| gone.partition_point(|m| m.line < line);
                let own = own(band.old)..own(band.old + 1);
                if !own.is_empty() {
                    let line = plan.lines.original(&self.original, band.old);
                    let line = laid(ui, line, &font, plan.wrap);
                    let current = find.gone().and_then(|at| at.checked_sub(own.start));
                    let (gone, chars) = (&gone[own], |gone: &Gone| Some(gone.at.clone()));
                    let mut before = 0;
                    for row in &line.rows {
                        let places = find::in_view((row, before), pos2(x, y), shown, gone, chars);
                        for (at, place) in places {
                            let seen = place.intersect(shown);
                            if seen.is_positive() {
                                find::mark(background, seen, current == Some(at));
                            }
                        }
                        before += row.glyphs.len();
                    }
                }
            }
            let label = egui::Label::new(text).selectable(true);
            let response = old.add(if plan.wrap.is_finite() {
                label.wrap()
            } else {
                label.extend()
            });
            if !plan.wrap.is_finite() {
                self.widest = self.widest.max(response.rect.right() - x);
            }
        }
        let gone = find.and_then(|find| {
            if !std::mem::take(&mut find.removed.reveal) {
                return None;
            }
            let gone = &find.removed.found[find.gone()?];
            let band = (plan.bands.iter()).find(|band| band.removed && band.old == gone.line)?;
            let line = plan.lines.original(&self.original, band.old);
            let line = laid(ui, line, &font, plan.wrap);
            // It may never have been in view, and the pane must be able to scroll to its end.
            self.widest = self.widest.max(line.size().x);
            let places = places(&line, &gone.at, pos2(origin.x, origin.y + band.top));
            Some([*places.first()?, *places.last()?])
        });
        if !plan.wrap.is_finite() {
            // Scrolled this far, its end is in view in a half of the pane, too.
            ui.expand_to_include_x(origin.x + self.widest + 24.);
        }
        gone
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{CentralPanel, Context, text::CCursor};

    #[test]
    fn changes_mode_padding_moves_only_glyphs_and_their_hit_targets() {
        let ctx = Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let font = egui::TextStyle::Monospace.resolve(ui.style());
                let draft = "한글\nshared\nnext";
                let head = format!("{}\nremoved\nshared\nnext\nlast", "abcdefgh ".repeat(12));
                let width = 90.;
                let galley = ui.fonts(|f| {
                    f.layout(draft.to_owned(), font.clone(), egui::Color32::WHITE, width)
                });
                for split in [true, false] {
                    let mut display = Display::new(head.clone(), true);
                    let aligned = display.layout(ui, galley.clone(), split, width);
                    assert_eq!(aligned.text(), draft);
                    assert_eq!(aligned.rows.len(), galley.rows.len());
                    assert!(aligned.rows[1].pos.y > galley.rows[1].pos.y + 50.);
                    for index in 0..=draft.chars().count() {
                        let pos = aligned
                            .pos_from_cursor(CCursor::new(index))
                            .center()
                            .to_vec2();
                        assert_eq!(aligned.cursor_from_pos(pos).index, index);
                    }
                    let plan = display.plan.unwrap();
                    assert_eq!(plan.bands.iter().filter(|b| b.added).count(), 1);
                    assert_eq!(plan.bands.iter().filter(|b| b.removed).count(), 3);
                    let shared = plan.bands.iter().find(|b| b.old == 3);
                    assert_eq!(shared.is_some(), split);
                    if let Some(shared) = shared {
                        assert_eq!(shared.top, aligned.rows[1].pos.y)
                    }
                }
            });
        });
    }

    #[test]
    fn diff_preferences_rebuild_wrapped_comparisons_without_moving_the_text_cursor() {
        let ctx = Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let head = format!("{}한글\nnext", " ".repeat(80));
                let draft = "한글\nnext";
                let mut display = Display::new(head, false);
                let width = 70.;
                let font = egui::TextStyle::Monospace.resolve(ui.style());
                let galley =
                    ui.fonts(|f| f.layout(draft.into(), font, egui::Color32::WHITE, width));
                for show in [false, true, false] {
                    crate::diff::begin_frame(
                        ctx,
                        &crate::state::Settings {
                            diff_show_whitespace: show,
                            ..Default::default()
                        },
                    );
                    let view = display.layout(ui, galley.clone(), true, width);
                    let plan = display.plan.as_ref().unwrap();
                    assert_eq!(plan.bands[0].removed, show);
                    assert_eq!(plan.bands[0].added, show);
                    assert!(view.rows[1].pos.y > galley.rows[1].pos.y);
                    assert_eq!(view.text(), draft);
                    for index in 0..=draft.chars().count() {
                        let point = view.pos_from_cursor(CCursor::new(index)).center().to_vec2();
                        assert_eq!(view.cursor_from_pos(point).index, index);
                    }
                }
            });
        });
    }

    #[test]
    fn changes_mode_render_limit_counts_lines_and_combined_utf16_units() {
        let display = Display::new("a".repeat(3_000_000), true);
        assert!(!display.limited(&"\n".repeat(MAX_LINES - 1)));
        assert!(display.limited(&"\n".repeat(MAX_LINES)));
        assert!(!display.limited(&"가".repeat(1_600_000)));
        assert!(display.limited(&"🙂".repeat(1_600_000)));
    }
}
