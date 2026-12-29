//! egui omits offscreen labels from the visible paint list. Measure on a
//! discarded, noninteractive layer so identical occurrences keep their own
//! positions. The actual preview retains its links, selection and code copy.
use super::{CommonMarkCache, Content, Id, Page, Search, Ui, egui, markdown, theme};
use egui::{Align, Color32, Rect, vec2};
use regex::{Regex, RegexBuilder};

const MAX_QUERY_BYTES: usize = 2 * 1024;
const MAX_MATCHES: usize = 10_000;

#[derive(Clone, Default)]
pub(super) struct Hits {
    stamp: Option<Id>,
    document: Option<Id>,
    pub count: usize,
    pub truncated: bool,
    fragments: Vec<(usize, Rect)>,
}

pub(super) fn measure(
    ui: &Ui,
    id: Id,
    cache: &mut CommonMarkCache,
    content: &Content<'_>,
    bounds: Rect,
    page: Page,
) -> (markdown::Geometry, egui::layers::PaintList) {
    let layer = egui::LayerId::new(egui::Order::Background, id.with("preview-measure"));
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
    let layout = markdown::show(
        &mut measure,
        page,
        cache,
        content.parsed,
        content.front,
        None,
    );
    let list = ui.ctx().graphics_mut(|g| std::mem::take(g.entry(layer)));
    (layout, list)
}

pub(super) fn decoration(galley: &egui::Galley, button_font: &egui::FontId) -> bool {
    let job = &galley.job;
    // The code block's overlay is a button, whereas its code and a
    // literal glyph in a heading or paragraph use document fonts.
    let copy = matches!(galley.text(), "🗐" | "✔")
        && job.first_row_min_height == 0.0
        && job
            .sections
            .first()
            .is_some_and(|s| s.format.font_id == *button_font);
    // egui paints a centered warning glyph while an image is unavailable.
    let missing_image = job.halign == Align::Center && galley.text() == "⚠";
    copy || missing_image || job.halign == Align::RIGHT
}

impl Hits {
    fn measure(
        &mut self,
        ui: &Ui,
        id: Id,
        cache: &mut CommonMarkCache,
        content: &Content<'_>,
        bounds: Rect,
        pattern: &Regex,
    ) {
        let (layout, list) = measure(ui, id, cache, content, bounds, content.page(id, true));
        let origin = vec2(bounds.left(), layout.body_top);
        // The first pass of a new table/grid is an invisible sizing pass.
        // Its content becomes paintable when egui repeats the layout.
        if ui.ctx().will_discard() {
            self.stamp = None;
            return;
        }
        let mut rendered = String::new();
        let mut runs = Vec::new();
        let button_font = egui::TextStyle::Button.resolve(ui.style());
        // A grid lays out each cell in its own horizontal UI. Use the
        // CommonMark block boundaries for continuity, never a widget's
        // wrapping policy or the distance between two labels.
        let (_, body) = content.parsed.split(content.source);
        let logical = markdown::search_text(body, true);
        let mut remaining = logical.as_str();
        let mut inline = false;
        for shape in list.all_entries() {
            let egui::Shape::Text(text) = &shape.shape else {
                continue;
            };
            let run = text.galley.text();
            // CommonMark emits an explicit newline label between blocks.
            // Wrapped rows within a label never introduce a logical break.
            if run == "\n" || decoration(&text.galley, &button_font) {
                inline = false;
                continue;
            }
            if run.is_empty() {
                continue;
            }
            // Match successive labels against the inline text of the
            // document. A block break in this projection also separates
            // adjacent cells, even when the cells share the same baseline.
            let offset = if text.pos.y < layout.body_top {
                // Only the metadata itself is document text. Exclude the heading control.
                if !layout
                    .front_text
                    .is_some_and(|rect| rect.y_range().contains(text.pos.y))
                {
                    continue;
                }
                None
            } else {
                // Some callouts replace a short marker with a badge. Bound
                // resynchronization so unmatched labels cannot rescan the file.
                let end = remaining.floor_char_boundary(run.len() + 128);
                remaining[..end].find(run)
            };
            if !inline || offset != Some(0) {
                rendered.push('\n');
            }
            if let Some(at) = offset {
                remaining = &remaining[at + run.len()..];
            }
            inline = offset.is_some();
            runs.push((rendered.len(), text));
            rendered.push_str(run);
        }
        let mut matches = pattern.find_iter(&rendered).peekable();
        for (mut byte, text) in runs {
            let end = byte + text.galley.text().len();
            if matches.peek().is_none_or(|m| m.start() >= end) {
                continue;
            }
            for row in &text.galley.rows {
                let base = text.pos.to_vec2() - origin + row.pos.to_vec2();
                let mut fragment = Rect::NOTHING;
                for glyph in &row.glyphs {
                    let Some(hit) = matches.peek() else { break };
                    if self.count == MAX_MATCHES {
                        self.truncated = true;
                        return;
                    }
                    if byte >= hit.start() {
                        fragment = fragment.union(glyph.logical_rect());
                    }
                    byte += glyph.chr.len_utf8();
                    if byte >= hit.end() {
                        self.fragments.push((self.count, fragment.translate(base)));
                        fragment = Rect::NOTHING;
                        self.count += 1;
                        matches.next();
                    }
                }
                // A match wrapped over two rows is one logical occurrence.
                if fragment.is_positive() {
                    self.fragments.push((self.count, fragment.translate(base)));
                }
                if matches.peek().is_none() {
                    break;
                }
                byte += usize::from(row.ends_with_newline);
            }
        }
    }
}

impl Search {
    pub(super) fn highlight(
        &mut self,
        ui: &mut Ui,
        id: Id,
        cache: &mut CommonMarkCache,
        content: &Content<'_>,
        bounds: Rect,
        geometry: &markdown::Geometry,
    ) {
        let looks = content.parsed.stamp();
        // A picture that changes is no other document, whose first match would be shown.
        let document = Id::new((looks.0, content.front));
        let stamp = Id::new((
            &self.query,
            (document, looks),
            bounds.width().to_bits(),
            ui.min_rect().height().round().to_bits(),
            ui.ctx().pixels_per_point().to_bits(),
        ));
        if self.matches.stamp != Some(stamp) {
            self.reveal |= self.matches.document != Some(document);
            self.matches = Hits {
                stamp: Some(stamp),
                document: Some(document),
                ..Default::default()
            };
            if !self.query.is_empty()
                && self.query.len() <= MAX_QUERY_BYTES
                && let Ok(pattern) = RegexBuilder::new(&crate::search::literal(&self.query))
                    .case_insensitive(true)
                    .build()
            {
                self.matches
                    .measure(ui, id, cache, content, bounds, &pattern);
            }
            if self.index >= self.matches.count {
                self.index = 0;
            }
            // The bar is drawn before its document.
            ui.ctx().request_repaint();
        }
        let origin = vec2(bounds.left(), geometry.body_top);
        if self.matches.stamp.is_none() {
            return;
        }
        let mut reveal = std::mem::take(&mut self.reveal);
        let gold = Color32::from_rgb(0xfa, 0xcc, 0x15);
        let accent = theme::palette(ui.ctx()).status_warning;
        for &(index, fragment) in &self.matches.fragments {
            let rect = fragment.translate(origin);
            let selected = index == self.index;
            if selected && reveal {
                ui.scroll_to_rect(rect, Some(Align::Center));
                reveal = false;
            }
            if ui.clip_rect().intersects(rect) {
                ui.painter().rect_filled(
                    rect,
                    2.,
                    gold.gamma_multiply(if selected { 0.42 } else { 0.25 }),
                );
                if selected {
                    ui.painter().rect_stroke(
                        rect.expand(1.),
                        2.,
                        (1.5, accent),
                        egui::StrokeKind::Outside,
                    );
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Reading {
    width: f32,
    front_height: f32,
    section: usize,
    offset: f32,
    fraction: f32,
}

impl Reading {
    // The contents panel changes the wrapping width over several frames.
    // Preserve the section under the viewport's top edge through the reflow.
    pub fn maintain(ui: &Ui, id: Id, bounds: Rect, geometry: &markdown::Geometry, jump: bool) {
        let key = id.with("preview-position");
        let width = bounds.width();
        let front_height = geometry.body_top - bounds.top();
        let top = ui.clip_rect().top();
        if !jump
            && ui.input(|i| i.raw_scroll_delta.y == 0.)
            && let Some(previous) = ui.data(|d| d.get_temp::<Self>(key))
            && ((previous.width - width).abs() > 0.1
                || (bounds.top() + previous.front_height < top
                    && (previous.front_height - front_height).abs() > 0.1))
            && let Some(section) = geometry.sections.get(previous.section)
        {
            let next = section.top() + previous.fraction * section.height();
            ui.scroll_with_delta(vec2(0., top + previous.offset - next));
            ui.data_mut(|d| {
                d.insert_temp(
                    key,
                    Self {
                        width,
                        front_height,
                        ..previous
                    },
                )
            });
            return;
        }
        // A visible heading is an exact anchor. Between distant headings,
        // retain the relative position within the current section.
        let next = geometry
            .sections
            .iter()
            .enumerate()
            .find(|(_, r)| r.top() >= top && r.top() < ui.clip_rect().bottom())
            .map(|(section, rect)| Self {
                width,
                front_height,
                section,
                fraction: 0.,
                offset: rect.top() - top,
            });
        let position = next.or_else(|| {
            geometry
                .sections
                .iter()
                .enumerate()
                .rev()
                .find(|(_, r)| r.top() <= top && r.height() > 0.)
                .map(|(section, rect)| Self {
                    width,
                    front_height,
                    section,
                    fraction: (top - rect.top()) / rect.height(),
                    offset: 0.,
                })
        });
        ui.data_mut(|d| {
            if let Some(position) = position {
                d.insert_temp(key, position);
            } else {
                d.remove::<Self>(key);
            }
        });
    }
}
