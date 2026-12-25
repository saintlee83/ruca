//! Source and rendered Markdown share the composer and delivery format.
//! Only the editor takes its line numbers from literal selection endpoints.
use super::{Icon, Path, Rect, Ui, egui, icons, theme};
use crate::diff::{Note, NoteDraft};
use egui::{Event, Id, Key, Modifiers, Pos2, Response, text::CCursorRange, vec2};

pub(super) fn path(file: &Path, enabled: bool) -> Option<&str> {
    if !enabled
        || !file
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }
    file.to_str()
}

pub(super) fn shortcut(ui: &Ui) -> bool {
    ui.input_mut(|i| {
        let fresh = i.events.iter().any(|event| {
            matches!(event, Event::Key {
                key: Key::A, pressed: true, repeat: false, modifiers, ..
            } if modifiers.command && modifiers.shift && !modifiers.alt)
        });
        i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::A) && fresh
    })
}

pub(super) fn plus(ui: &mut Ui, rect: Rect, label: &str, owner: Id) -> bool {
    if !ui.clip_rect().contains(rect.center()) {
        return false;
    }
    // The source gutter is inside the TextEdit. Claim drag, too, or egui
    // places the caret there on press and loses the range before click.
    let action = ui.interact(
        rect,
        ui.id().with((label, owner)),
        egui::Sense::click_and_drag(),
    );
    action.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    let p = theme::palette(ui.ctx());
    ui.painter().rect_filled(rect.shrink(2.), 3, p.primary);
    icons::paint(
        ui.painter(),
        rect.shrink(3.),
        Icon::Plus,
        p.primary_foreground,
    );
    action.on_hover_text("Add review note").clicked()
}

pub(super) fn note(path: &str, first: u32, last: u32, quote: &str) -> Option<Note> {
    let quote = quote.trim();
    (!quote.is_empty()).then(|| Note {
        path: path.to_owned(),
        start_line: (first < last).then_some(first),
        line: last,
        selected_text: Some(quote.to_owned()),
        source: None,
        text: String::new(),
        sent: false,
    })
}

#[derive(Clone)]
struct Draft {
    owner: Id,
    frame: u64,
    editor: NoteDraft,
}

pub(super) struct Source<'a> {
    pub path: &'a Path,
    pub text: &'a str,
    pub range: CCursorRange,
    pub at: Pos2,
    pub enabled: bool,
    pub shortcut: bool,
}

impl Source<'_> {
    pub fn show(self, ui: &mut Ui, response: &Response) -> (Option<String>, Option<Note>) {
        let [start, end] = self.range.sorted_cursors();
        let byte = |index| {
            egui::text_selection::text_cursor_state::byte_index_from_char_index(self.text, index)
        };
        let start = byte(start.index);
        let end = byte(end.index);
        let raw = &self.text[start..end];
        let first = self.text[..start].matches('\n').count() as u32 + 1;
        // Column one excludes exactly the next line, not all selected blank lines.
        let last = first + raw.strip_suffix('\n').unwrap_or(raw).matches('\n').count() as u32;
        let path = path(self.path, self.enabled).filter(|_| !raw.trim().is_empty());
        let mut chat = None;
        let mut request = self.shortcut;
        response.context_menu(|ui| {
            crate::text_menu::entries(ui, response);
            ui.separator();
            if ui.button("Add to chat").clicked() {
                let lines = if last > first {
                    format!("{first}-{last}")
                } else {
                    first.to_string()
                };
                chat = Some(format!(
                    "{}:{lines}\n```\n{}\n```",
                    self.path.display(),
                    raw.trim_end_matches('\n')
                ));
                ui.close();
            }
            if path.is_some() {
                ui.separator();
                if ui.button("Add review note").clicked() {
                    request = true;
                    ui.close();
                }
            }
        });
        let Some(path) = path else {
            return (chat, None);
        };
        let owner = Id::new((path, self.text, start, end));
        let key = response.id.with("source-note");
        let frame = ui.ctx().cumulative_frame_nr();
        let mut draft = ui
            .data_mut(|d| d.remove_temp::<Option<Draft>>(key))
            .flatten()
            .filter(|d| frame.saturating_sub(d.frame) <= 1 && d.owner == owner);
        if draft.is_none() {
            let rect = Rect::from_min_size(self.at, vec2(20., 20.));
            if !request && !plus(ui, rect, "Add note on selected text", owner) {
                return (chat, None);
            }
            if let Some(target) = note(path, first, last, raw) {
                draft = Some(Draft {
                    owner,
                    frame,
                    editor: NoteDraft::new(ui.clip_rect().clamp(rect.right_bottom()), target),
                });
            }
        }
        if let Some(mut draft) = draft {
            draft.frame = frame;
            shortcut(ui);
            let (open, save) = draft.editor.show(ui);
            if save || !open {
                if save || ui.input(|i| i.key_pressed(Key::Escape)) {
                    response.request_focus();
                }
                return (chat, save.then(|| draft.editor.finish()));
            }
            ui.data_mut(|d| d.insert_temp(key, Some(draft)));
        }
        (chat, None)
    }
}
