//! What the conflict review adds to the source editor of a file: the buttons that settle a
//! conflict above it, its sides in color with their names, and the long stretches between two
//! conflicts folded away. The text stays the editor's, and accepting a side is one of its edits.
use super::{
    Ui,
    folding::{BAND, Folds, GRAB, HEAD},
    text_layout::Layout,
    typing,
};
use crate::{
    conflicts::{self, Region, Rule, Take, named},
    diff::unchanged::{self, Fold},
    document::Text,
    theme,
};
use eframe::egui::{
    self, Align, Color32, Galley, Id, Rect, RichText, Sense, Shape, WidgetInfo, WidgetType,
    epaint::text::LayoutJob, pos2, text_edit::TextEditOutput,
};
use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone)]
pub(crate) struct Blocks {
    pub file: PathBuf,
    rule: Option<Rule>,
    /// What the current and the incoming side are, as far as Git tells.
    sides: [Option<String>; 2],
    /// The conflicts in the text of `job`, or None where nobody can be sure of them.
    pub found: Option<Vec<Region>>,
    job: Option<Arc<LayoutJob>>,
    pub(super) folds: Folds,
    /// The conflict gone to last, where that is kept, and the one to go to now.
    pub selected: Option<usize>,
    pub jump: Option<usize>,
    place: Id,
    accepted: Option<(usize, Take)>,
}

/// How a button above a conflict is called: with the name of the side, without it, and with one
/// word.
const FORMS: [fn(&str) -> &str; 3] = [
    |label| label,
    |label| label.split(':').next().unwrap_or(label),
    |label| {
        let label = label.split(':').next().unwrap_or(label);
        label.trim_start_matches("Accept ")
    },
];

#[cfg(test)]
thread_local! {
    /// How many conflicts got their buttons.
    pub(crate) static DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Blocks {
    pub fn new(file: &Path, place: Id) -> Self {
        Self {
            file: file.to_owned(),
            rule: None,
            sides: [None, None],
            found: None,
            job: None,
            folds: Folds::default(),
            selected: None,
            jump: None,
            place,
            accepted: None,
        }
    }

    /// Takes in what a new look at the file tells.
    pub fn follow(&mut self, rule: Option<&Rule>, sides: [Option<String>; 2], text: &str) {
        self.sides = sides;
        if self.job.is_none() || self.rule.as_ref() != rule {
            self.rule = rule.cloned();
            self.found = self.find(text);
            self.folds.heads = Some(self.heads());
        }
    }

    fn find(&self, text: &str) -> Option<Vec<Region>> {
        match &self.rule {
            Some(rule) => rule.find(text),
            None => Some(vec![]),
        }
    }

    fn heads(&self) -> Vec<usize> {
        let found = self.found.iter().flatten();
        found.map(|region| region.start + 1).collect()
    }

    /// Finds the conflicts of a text that was laid out anew. Only the first one folds: what
    /// is shown stays so while the conflicts around it are settled.
    pub(super) fn sync(&mut self, ui: &Ui, galley: &Galley, folds: &mut Folds) {
        let old = self.job.replace(galley.job.clone());
        if old.as_ref().is_some_and(|old| {
            // Another width or font lays out the same text again.
            Arc::ptr_eq(old, &galley.job) || old.text == galley.job.text
        }) {
            return;
        }
        let text = galley.job.text.as_str();
        self.found = self.find(text);
        folds.heads = Some(self.heads());
        if old.is_none() && self.found.as_ref().is_some_and(|found| !found.is_empty()) {
            let lines = text.matches('\n').count() + usize::from(!text.ends_with('\n'));
            let mut marked = vec![false; lines];
            for region in self.found.iter().flatten() {
                marked[region.start..=region.end].fill(true);
            }
            let far = unchanged::runs(lines, |at| marked[at], |at| !marked[at], |_| false);
            folds.give(text, far);
        }
        // The page above the editor tells of them, too.
        ui.ctx().request_repaint();
    }

    /// The marker to show, once another conflict is gone to.
    pub(super) fn jumped(&mut self, text: &str) -> Option<Range<usize>> {
        let region = self.found.as_ref()?.get(self.jump.take()?)?;
        conflicts::marker_line(text, region)
    }

    /// Has the field take the keys that undo and do again unless another one has the keyboard:
    /// after a press on one of the buttons nothing or that button has it.
    pub(super) fn take_undo(ui: &Ui, source: Id) {
        let undo = ui.input(|i| {
            i.events.iter().any(|event| {
                matches!(event, egui::Event::Key { key: egui::Key::Z | egui::Key::Y, pressed: true, modifiers, .. }
                    if modifiers.command)
            })
        });
        let field = |id| egui::TextEdit::load_state(ui.ctx(), id).is_some();
        let free = |m: &egui::Memory| m.top_modal_layer().is_none();
        if undo && ui.memory(free) && !ui.memory(|m| m.focused()).is_some_and(field) {
            ui.memory_mut(|m| m.request_focus(source));
        }
    }

    /// Draws what is in view, over the text but for the shapes returned, which belong under it.
    /// `edge` is where lines begin.
    pub(super) fn draw(
        &mut self,
        ui: &mut Ui,
        output: &TextEditOutput,
        laid: &Layout,
        folds: &mut Folds,
        edge: f32,
        enabled: bool,
    ) -> Vec<Shape> {
        let p = theme::palette(ui.ctx());
        let (clip, rows) = (ui.clip_rect(), &output.galley.rows);
        let place = output.galley_pos.to_vec2();
        // Lines are counted from zero here, and from one by the layout.
        let first = |line: usize| {
            if line == 0 {
                0
            } else {
                laid.last_row(line) + 1
            }
        };
        let top = |line: usize| rows[first(line).min(rows.len() - 1)].min_y() + place.y;
        let last = |line: usize| rows[laid.last_row(line + 1)].rect().translate(place);
        let mut shapes = vec![];
        let mut tint = |lines: Range<usize>, color: Color32, alpha: f32| {
            if !lines.is_empty() {
                let rows = top(lines.start)..=last(lines.end - 1).bottom();
                let rect = Rect::from_x_y_ranges(clip.x_range(), rows);
                shapes.push(Shape::rect_filled(rect, 0, color.gamma_multiply(alpha)));
            }
        };
        let beside = |ui: &Ui, line: usize, text: &str, color: Color32| {
            let row = last(line);
            if !clip.y_range().contains(row.center().y) {
                return;
            }
            let at = pos2((row.right() + 24.).max(edge + 24.), row.center().y);
            let painter = ui.painter_at(clip.with_min_x(edge));
            let rect = painter.text(at, egui::Align2::LEFT_CENTER, text, theme::sans(11.), color);
            let id = ui.id().with(("side", line));
            (ui.interact(rect, id, Sense::hover()))
                .widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, text));
        };
        let room = |line: usize, height: u8| {
            let below = top(line);
            Rect::from_x_y_ranges(clip.x_range(), below - f32::from(height)..=below)
        };
        let found = self.found.as_deref().unwrap_or_default();
        let seen = found.partition_point(|region| last(region.end).bottom() < clip.top());
        let mut next = 0;
        for (index, region) in found.iter().enumerate().skip(seen) {
            let head = room(region.start, HEAD);
            if head.top() > clip.bottom() {
                break;
            }
            for (incoming, color) in [(false, p.git_added), (true, p.link)] {
                let marker = [region.start, region.end][usize::from(incoming)];
                tint(marker..marker + 1, color, 0.22);
                tint(region.side(incoming), color, 0.1);
                let side = usize::from(incoming);
                let name = self.sides[side].as_ref().unwrap_or(&region.names[side]);
                let text = named(["Current", "Incoming"][side], name);
                beside(ui, marker, &text, color);
            }
            if let Some(base) = region.base {
                tint(base..region.middle, p.muted_foreground, 0.1);
                beside(ui, base, "Common ancestor", p.muted_foreground);
            }
            if head.bottom() < clip.top() {
                continue;
            }
            #[cfg(test)]
            DRAWN.set(DRAWN.get() + 1);
            // Else a press beside the buttons is one for the text.
            ui.interact(head, ui.id().with(("conflict", index)), GRAB);
            if self.selected == Some(index) {
                let mark = head.with_max_x(head.left() + 3.);
                ui.painter().rect_filled(mark, 0, p.primary);
            }
            // The keyboard stays on a button by its place among all conflicts, not those in view.
            ui.skip_ahead_auto_ids(index - next);
            next = index + 1;
            let mut ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(head.with_min_x(edge).shrink2(egui::vec2(0., 3.)))
                    .layout(egui::Layout::left_to_right(Align::Center)),
            );
            ui.spacing_mut().button_padding = egui::vec2(8., 2.);
            ui.spacing_mut().interact_size.y = f32::from(HEAD) - 8.;
            let title = format!("Conflict {} of {}", index + 1, found.len());
            let title = RichText::new(title).size(12.).strong();
            ui.add(egui::Label::new(title).selectable(false));
            let [current, incoming] = [0, 1].map(|side| self.sides[side].as_deref().unwrap_or(""));
            let labels = [
                (named("Accept Current", current), Take::Current),
                (named("Accept Incoming", incoming), Take::Incoming),
                ("Accept Both".to_owned(), Take::Both),
            ];
            let gaps = 2. * ui.spacing().button_padding.x + ui.spacing().item_spacing.x;
            let wide = |text: &str| {
                let text = text.to_owned();
                let text = ui.fonts(|f| f.layout_no_wrap(text, theme::sans(12.), Color32::WHITE));
                text.size().x + gaps
            };
            let room = ui.available_width();
            // The names stand beside the markers, too. A narrow pane has the buttons without them.
            let form = FORMS.iter().find(|form| {
                let all = labels.iter().map(|(label, _)| wide(form(label)));
                all.sum::<f32>() <= room
            });
            let form = form.unwrap_or(&FORMS[2]);
            for (label, take) in labels {
                let button = egui::Button::new(RichText::new(form(&label)).size(12.));
                let button = button.sense(Sense::click_and_drag());
                let mut button = ui.add_enabled(enabled, button);
                if form(&label) != label {
                    button = button.on_hover_text(&label);
                    button.widget_info(|| {
                        WidgetInfo::labeled(WidgetType::Button, enabled, label.as_str())
                    });
                }
                if button.clicked() {
                    self.accepted = Some((index, take));
                }
            }
        }
        let stretches = folds.stretches();
        let seen = stretches.partition_point(|[from, _]| top(*from) < clip.top());
        let mut open = None;
        for &[from, to] in &stretches[seen..] {
            let band = room(from, BAND);
            if band.top() > clip.bottom() {
                break;
            }
            shapes.push(Shape::rect_filled(band, 0, p.hover(p.background)));
            ui.interact(band, ui.id().with(("folded-stretch", from)), GRAB);
            let label = unchanged::label(to - from, Some(from as u32 + 1));
            ui.painter().text(
                pos2(edge, band.center().y),
                egui::Align2::LEFT_CENTER,
                label.trim_end(),
                theme::sans(12.),
                p.muted_foreground,
            );
            let fold = Fold {
                at: 0,
                raw: from..to,
                label,
            };
            open = unchanged::draw(ui, band, &fold).or(open);
        }
        if let Some(lines) = open {
            folds.open(&lines);
            ui.ctx().request_repaint();
        }
        shapes
    }

    /// Puts what was accepted in the place of its conflict, as one step of the field's own undo.
    pub(super) fn settle(&mut self, ctx: &egui::Context, source: Id, text: &mut Text) -> bool {
        let Some((index, take)) = self.accepted.take() else {
            return false;
        };
        let region = self.found.as_ref().and_then(|found| found.get(index));
        let same = self.job.as_ref().is_some_and(|job| *text == job.text);
        let Some(region) = region.filter(|_| same) else {
            return false;
        };
        let (place, kept) = conflicts::settle(text, region, take);
        // The next one to go to is the first that is left.
        ctx.data_mut(|d| d.remove::<usize>(self.place));
        ctx.request_repaint();
        let caret = place.start..place.start;
        typing::change(ctx, source, text, vec![(place, kept)], Some(caret))
    }
}

#[cfg(test)]
mod tests;
