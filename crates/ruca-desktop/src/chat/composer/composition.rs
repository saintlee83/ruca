//! TextEdit lays out after every candidate edit, sometimes several
//! times per paint. Keep the last committed decorations in place until
//! the first paint without another composition, just as Orca does.
use super::{code::Highlights, style};
use eframe::egui::{self, Id, TextFormat, Ui, ViewportId, cache::FramePublisher, text::LayoutJob};
use std::{ops::Range, sync::Arc};

// Published only while the editor is drawn. Neither the preedit flag nor
// a pending style refresh can follow a closed field into a new editor.
pub(super) type Frames<T> = FramePublisher<(ViewportId, Id), T>;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Phase {
    #[default]
    Idle,
    // Enabled may be delivered before the first candidate. Defer a
    // previous commit's redraw without treating this as marked text.
    Waiting,
    Preedit,
}

impl Phase {
    pub fn get(ui: &Ui, id: Id) -> Self {
        let key = (ui.ctx().viewport_id(), id);
        ui.memory_mut(|m| {
            m.caches
                .cache::<Frames<Self>>()
                .get(&key)
                .copied()
                .unwrap_or_default()
        })
    }
    pub fn save(self, ui: &Ui, id: Id) {
        let key = (ui.ctx().viewport_id(), id);
        ui.memory_mut(|m| m.caches.cache::<Frames<Self>>().set(key, self));
    }
}

#[derive(Clone)]
pub(super) struct Styling {
    // Share the already rendered job. No independent copy of the draft.
    job: Arc<LayoutJob>,
    selection: Option<Range<usize>>,
    plain: TextFormat,
}

fn plain(ui: &Ui) -> TextFormat {
    TextFormat::simple(
        egui::TextStyle::Body.resolve(ui.style()),
        ui.visuals().text_color(),
    )
}

impl Styling {
    pub fn hold(ui: &Ui, id: Id) -> Self {
        let key = (ui.ctx().viewport_id(), id);
        let mut held = ui
            .memory_mut(|m| m.caches.cache::<Frames<Self>>().get(&key).cloned())
            .unwrap_or_else(|| Self {
                job: Arc::default(),
                selection: None,
                plain: plain(ui),
            });
        // Capture once. Subsequent candidates replace egui's live selection,
        // which no longer refers to the originally highlighted text.
        if held.selection.is_none() {
            let old = &held.job.text;
            let selection = egui::TextEdit::load_state(ui.ctx(), id)
                .and_then(|s| s.cursor.char_range())
                .map(|c| c.as_sorted_char_range());
            held.selection = Some(selection.map_or(old.len()..old.len(), |range| {
                let start = super::byte_at(old, range.start);
                let end = if range.is_empty() {
                    start
                } else {
                    super::byte_at(old, range.end)
                };
                start..end
            }));
        }
        held
    }

    pub fn remember(ui: &Ui, id: Id, held: Option<&Self>, drawn: &Arc<LayoutJob>) {
        let key = (ui.ctx().viewport_id(), id);
        let shown = held.cloned().unwrap_or_else(|| Self {
            job: drawn.clone(),
            selection: None,
            plain: plain(ui),
        });
        ui.memory_mut(|m| m.caches.cache::<Frames<Self>>().set(key, shown));
        if held.is_some() && Phase::get(ui, id) == Phase::Idle {
            // The next frame rechecks the field's current IME state. It
            // may already contain the beginning of the next syllable.
            ui.ctx().request_repaint();
        }
    }

    pub fn layout(
        held: Option<&Self>,
        ui: &Ui,
        text: &str,
        width: f32,
        markdown: bool,
        colors: &mut Highlights,
    ) -> LayoutJob {
        let Some(held) = held else {
            if !markdown {
                let plain = plain(ui);
                return LayoutJob::simple(text.to_owned(), plain.font_id, plain.color, width);
            }
            return style::layout(ui, text, width, colors);
        };
        let mut job = held.remap(text);
        job.wrap.max_width = width;
        // Changing chat or workspace fonts can remove a named family
        // before the pending repaint. epaint cannot lay out a removed face.
        if job
            .sections
            .iter()
            .any(|s| matches!(s.format.font_id.family, egui::FontFamily::Name(_)))
        {
            let families = ui.fonts(|fonts| fonts.families());
            for section in &mut job.sections {
                if !families.contains(&section.format.font_id.family) {
                    section.format.font_id.family =
                        egui::TextStyle::Body.resolve(ui.style()).family;
                }
            }
        }
        job
    }

    // An IME can replace a selection, and its next candidate can have a
    // different byte length. Preserve both untouched ends, including the
    // old fonts and colors. Never run the Markdown parser on the candidate.
    fn remap(&self, text: &str) -> LayoutJob {
        let old = self.job.text.as_str();
        if old.is_empty()
            || text.is_empty()
            || self.job.sections.len() == 1 && self.job.sections[0].format == self.plain
        {
            return LayoutJob::simple_format(text.to_owned(), self.plain.clone());
        }
        if old == text {
            return (*self.job).clone();
        }
        let removed = self.selection.clone().unwrap_or(old.len()..old.len());
        let Some(inserted) = text
            .strip_prefix(&old[..removed.start])
            .and_then(|rest| rest.strip_suffix(&old[removed.end..]))
        else {
            // A separate edit replaced the document. Do not apply obsolete
            // ranges to it or parse the provisional text.
            return LayoutJob::simple_format(text.to_owned(), self.plain.clone());
        };
        let mut job = LayoutJob::default();
        self.append(&mut job, 0..removed.start);
        if !inserted.is_empty() {
            let mut sections = self.job.sections.iter();
            let before = sections.find(|s| s.byte_range.end >= removed.start);
            let behind = self
                .job
                .sections
                .iter()
                .find(|s| s.byte_range.end > removed.end);
            // Code has a section for each colour, but it goes on around them.
            let code = |a: &TextFormat, b: &TextFormat| {
                a.background != egui::Color32::TRANSPARENT
                    && (&a.font_id, a.background) == (&b.font_id, b.background)
            };
            let around = before.zip(behind).filter(|(before, behind)| {
                before.byte_range.start < removed.start
                    && (before.byte_range == behind.byte_range
                        || code(&before.format, &behind.format))
            });
            let format = around.map_or(&self.plain, |(before, _)| &before.format);
            job.append(inserted, 0., format.clone());
        }
        self.append(&mut job, removed.end..old.len());
        job
    }

    fn append(&self, job: &mut LayoutJob, keep: Range<usize>) {
        if keep.is_empty() {
            return;
        }
        for section in &self.job.sections {
            let range =
                keep.start.max(section.byte_range.start)..keep.end.min(section.byte_range.end);
            if !range.is_empty() {
                job.append(&self.job.text[range], 0., section.format.clone());
            }
        }
    }
}
