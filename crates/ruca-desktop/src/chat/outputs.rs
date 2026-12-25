//! What a tool printed, folded under its step. Once opened, all of it is read from the chat's
//! database and stands in Orca's box, which scrolls by the wheel and the keys. Only the rows
//! around the view are laid out, so megabytes and lines without an end cost no more than some
//! pages.
use super::{Job, Store, Uuid, appearance, controls, edit_cards::Place, egui, steps};
use crate::{focus, icons::Icon, toast};
use egui::{
    Context, EventFilter, Key, Modifiers, Rect, RichText, Sense, TextStyle, Ui, text::LayoutJob,
    vec2,
};
use ruca_sessions::chat::{
    files::size,
    outputs::{Output, plain},
    steps::Step,
};
use std::{collections::HashMap, ops::Range};

/// The most of the box's height that shows text.
const HEIGHT: f32 = 256.;
const PAD: f32 = 8.;
/// About how many rows are laid out as one label.
const TOGETHER: usize = 64;

/// Those that are open, by their turn and step.
#[derive(Default)]
pub(super) struct Outputs(HashMap<(Uuid, String), View>);

struct View {
    /// What the step said when this was made, and whether there is more to read.
    said: String,
    whole: bool,
    text: String,
    note: Option<String>,
    reading: Option<Job<Option<Output>>>,
    unread: bool,
    rows: Vec<usize>,
    /// The room, the width of a letter and the pixels in a point that the rows were made for.
    laid: (f32, f32, f32),
    offset: f32,
    /// The tool failed, and what went wrong stands last.
    fails: bool,
    to_end: bool,
}

impl Outputs {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        sessions: &Store,
        (turn, place): (Uuid, &Place),
        step: &Step,
        live: bool,
    ) {
        // A thought and a list of tasks have a form of their own.
        let own_form = step.detail.is_some() || !step.todos.is_empty();
        let Some(said) = step.output.as_ref().filter(|_| !own_form) else {
            return;
        };
        let ink = appearance::palette(ui).muted_foreground;
        ui.indent("output", |ui| {
            let title = RichText::new("Output").size(12.0).color(ink);
            let header = egui::CollapsingHeader::new(title).id_salt("output");
            let key = || {
                let id = step.id.clone();
                (turn, id.unwrap_or_else(|| format!("{place:?}")))
            };
            let shown = header.show(ui, |ui| {
                let make = |ctx: &Context| View::new(ctx, sessions, turn, step);
                let view = self.0.entry(key());
                let view = view.or_insert_with(|| make(ui.ctx()));
                if view.said != *said || view.whole != step.whole {
                    *view = make(ui.ctx());
                }
                // One that still prints may bring the rest.
                let over = !live || step.ended_ms.is_some();
                if view.show(ui, over && steps::cut(said)) {
                    *view = make(ui.ctx());
                }
            });
            if shown.body_returned.is_none() && !self.0.is_empty() {
                self.0.remove(&key());
            }
        });
    }
}

impl View {
    fn new(ctx: &Context, sessions: &Store, turn: Uuid, step: &Step) -> Self {
        let said = step.output.clone().unwrap_or_default();
        let id = step.id.clone().filter(|_| step.whole);
        let reading = id.map(|id| {
            let sessions = sessions.clone();
            Job::start(ctx, move || sessions.chats()?.tool_output(turn, &id))
        });
        Self {
            // An earlier Ruca kept what only a terminal acts on.
            text: plain(&said),
            said,
            whole: step.whole,
            note: None,
            reading,
            unread: false,
            rows: vec![],
            laid: Default::default(),
            offset: 0.,
            fails: step.failed,
            to_end: step.failed,
        }
    }

    fn poll(&mut self) {
        let Some(read) = self.reading.as_ref().and_then(Job::poll) else {
            return;
        };
        self.reading = None;
        match read {
            Ok(Some(all)) => {
                self.text = all.start;
                if all.left_out > 0 {
                    let (first, last) = (self.text.len() as u64, all.end.len() as u64);
                    let total = size(first + all.left_out + last);
                    self.note = Some(format!(
                        "Showing the first {} and the last {} of {total}. The rest was not kept.",
                        size(first),
                        size(last)
                    ));
                    let gap = size(all.left_out);
                    self.text += &format!("\n\n[… {gap} left out …]\n\n{}", all.end);
                }
                self.laid = Default::default();
                self.to_end = self.fails;
            }
            Ok(None) => {
                self.note = Some("The rest was removed to make room for newer output.".into());
            }
            Err(error) => {
                self.note = Some(format!("Couldn't load all of the output: {error}"));
                self.unread = true;
            }
        }
    }

    /// Reports whether to read it again. `lost` says that the step has only the start of it.
    fn show(&mut self, ui: &mut Ui, lost: bool) -> bool {
        self.poll();
        self.text_box(ui);
        let ink = appearance::palette(ui).muted_foreground;
        let note = match &self.note {
            Some(note) => Some(note.as_str()),
            None if self.reading.is_some() => Some("Loading all of the output…"),
            None if lost && !self.whole => Some("The rest of this output was not kept."),
            None => None,
        };
        ui.horizontal_wrapped(|ui| {
            if self.reading.is_none()
                && controls::small_icon_button(ui, Icon::Copy, "Copy output").clicked()
            {
                toast::copy(ui.ctx(), self.text.clone(), "output");
            }
            if let Some(note) = note {
                ui.label(RichText::new(note).size(12.0).color(ink));
            }
            self.unread && controls::ghost_button(ui, true, "Try again").clicked()
        })
        .inner
    }

    fn text_box(&mut self, ui: &mut Ui) {
        let p = appearance::palette(ui);
        let font = TextStyle::Monospace.resolve(ui.style());
        let width = ui.available_width();
        let room = width - 2. * PAD - ui.spacing().scroll.allocated_width();
        let scale = ui.pixels_per_point();
        ui.fonts(|f| {
            let wide = |c: char| f.glyph_width(&font, c);
            let cell = wide(' ');
            if self.laid != (room, cell, scale) {
                self.laid = (room, cell, scale);
                self.rows = rows(&self.text, room, scale, |c| match c {
                    ' '..='~' => cell,
                    c => wide(c),
                });
            }
        });
        // As high as egui makes the rows of a label.
        let row = (ui.fonts(|f| f.row_height(&font)) * scale).round() / scale;
        let all = row * self.rows.len() as f32;
        let height = all.min(HEIGHT);
        let last = all - height;
        let (rect, _) = ui.allocate_exact_size(vec2(width, height + 2. * PAD), Sense::hover());
        ui.painter()
            .rect(rect, 8, p.card, (1.0, p.border), egui::StrokeKind::Inside);
        let mut to = std::mem::take(&mut self.to_end).then_some(last);
        if last > 0. {
            let place = ui.interact(rect, ui.id().with("tool-output"), Sense::click());
            ui.ctx().accesskit_node_builder(place.id, |node| {
                node.set_role(egui::accesskit::Role::ScrollView);
                node.set_label("Tool output");
            });
            focus::takes_keys(&place);
            if ui.input(|i| i.pointer.primary_pressed()) && ui.rect_contains_pointer(rect) {
                // The text lies over it.
                place.request_focus();
            }
            if place.has_focus() && !egui::Popup::is_any_open(ui.ctx()) {
                to = keys(ui, place.id, (row, height - row, last), self.offset).or(to);
            }
        }
        let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(PAD)));
        inside.spacing_mut().item_spacing.y = 0.;
        let mut area = egui::ScrollArea::vertical()
            .id_salt("text")
            .auto_shrink([false, false])
            .max_height(height);
        if let Some(to) = to {
            area = area.vertical_scroll_offset(to.clamp(0., last));
        }
        let lay = |ui: &Ui, rows: &Range<usize>, room: f32| {
            let end = self.rows.get(rows.end).copied().unwrap_or(self.text.len());
            let text = &self.text[self.rows[rows.start]..end];
            let text = text.strip_suffix('\n').unwrap_or(text).to_owned();
            let mut job = LayoutJob::simple(text, font.clone(), p.muted_foreground, room);
            job.wrap.break_anywhere = true;
            ui.fonts(|f| f.layout_job(job))
        };
        let shown = area.show_rows(&mut inside, row, self.rows.len(), |ui, seen| {
            let top = ui.max_rect().min - vec2(0., seen.start as f32 * row);
            let (mut at, mut next) = (seen.start, seen.start);
            while at < seen.end {
                let mut rows = together(&self.text, &self.rows, at);
                // egui adds the half point.
                let mut galley = lay(ui, &rows, room - 0.5);
                if galley.rows.len() != rows.len() {
                    // It breaks a line elsewhere, by a rounding.
                    rows = at..at + 1;
                    galley = lay(ui, &rows, f32::INFINITY);
                }
                let place = top + vec2(0., rows.start as f32 * row);
                let place = Rect::from_min_size(place, vec2(room, rows.len() as f32 * row));
                // The id goes by the last row, so that it stays the same while the view scrolls.
                ui.skip_ahead_auto_ids(rows.end - next);
                ui.new_child(egui::UiBuilder::new().max_rect(place))
                    .add(egui::Label::new(galley).selectable(true));
                (at, next) = (rows.end, rows.end + 1);
            }
        });
        self.offset = shown.state.offset.y;
    }
}

/// Where the keys of the focused box scroll to: by a row, a page or to an end.
pub(super) fn keys(
    ui: &Ui,
    held: egui::Id,
    (row, page, last): (f32, f32, f32),
    from: f32,
) -> Option<f32> {
    let arrows = EventFilter {
        vertical_arrows: true,
        ..Default::default()
    };
    ui.memory_mut(|m| m.set_focus_lock_filter(held, arrows));
    let steps = [
        (Key::ArrowUp, -row),
        (Key::ArrowDown, row),
        (Key::PageUp, -page),
        (Key::PageDown, page),
        (Key::Home, -last),
        (Key::End, last),
    ];
    ui.input_mut(|i| {
        let mut to = from;
        for (key, by) in steps {
            let times = i.count_and_consume_key(Modifiers::NONE, key);
            to = (to + by * times as f32).clamp(0., last);
        }
        (to != from).then_some(to)
    })
}

/// Where each row of the text begins when lines longer than `room` go on in the next one, as egui
/// breaks them.
fn rows(text: &str, room: f32, scale: f32, wide: impl Fn(char) -> f32) -> Vec<usize> {
    let mut rows = vec![0];
    let mut used = 0.;
    for (at, c) in text.char_indices() {
        if c == '\n' {
            rows.push(at + 1);
            used = 0.;
            continue;
        }
        let wide = wide(c);
        if used + wide > room && used > 0. {
            rows.push(at);
            used = 0.;
        }
        // The next letter begins on a pixel.
        used = ((used + wide) * scale).round() / scale;
    }
    rows
}

/// The rows that are one label with row `at`. What is selected in a label is copied as it was
/// printed, but between two of them egui puts a line break, so a line is only parted if it is long.
fn together(text: &str, rows: &[usize], at: usize) -> Range<usize> {
    let begins = |row: &usize| match rows.get(*row) {
        Some(0) | None => true,
        Some(from) => text.as_bytes()[from - 1] == b'\n',
    };
    let start = |part: usize| {
        let from = part * TOGETHER;
        let line = (from..from + TOGETHER).find(begins);
        line.unwrap_or(from).min(rows.len())
    };
    let part = at / TOGETHER;
    match start(part) {
        from if from <= at => from..start(part + 1),
        to => start(part - 1)..to,
    }
}

#[cfg(test)]
pub(super) mod tests;
