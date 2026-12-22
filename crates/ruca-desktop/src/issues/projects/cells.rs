//! Editing one cell of the project table. A cell keeps its old value until
//! GitHub confirms the new one, and each item saves one change at a time.

use super::data::{Field, Project, Row, Table, stored};
use super::render::{self, Look};
use crate::{controls, icons::Icon, job::Job, theme, toast};
use eframe::egui::{self, Id, Key, Ui, pos2, vec2};
use ruca_workspace::github::projects::{
    FieldValue,
    views::{CellEdit, fields::MutationValue},
};
use serde_json::Value;
use std::path::Path;

#[cfg(test)]
mod tests;

#[cfg(test)]
type Sender = std::sync::Arc<dyn Fn(&CellEdit) -> std::io::Result<()> + Send + Sync>;

/// Only one cell is edited at a time.
const FIELD: &str = "project-cell-editor";

#[derive(Clone, Copy)]
pub(super) struct Place<'a> {
    pub path: &'a Path,
    pub project: &'a Project,
    pub table: &'a Table,
}

struct Editor {
    edit: CellEdit,
    name: String,
    property: &'static str,
    original: String,
    draft: String,
    composing: bool,
    error: Option<&'static str>,
}

pub(super) struct Write {
    pub edit: CellEdit,
    /// The cell to show once GitHub confirms the change.
    pub cell: Option<Value>,
    /// The table on screen is still the one that was edited.
    pub current: bool,
    /// The change in words, for a failure that is reported after the user moved on.
    label: String,
    job: Job<()>,
}

impl Write {
    pub(super) fn belongs_to(&self, project: &Project) -> bool {
        self.edit.number == project.number
            && self.edit.host == project.host
            && self.edit.owner.eq_ignore_ascii_case(&project.owner)
    }
}

#[derive(Default)]
pub(super) struct Cells {
    editor: Option<Editor>,
    writes: Vec<Write>,
    notices: Vec<String>,
    #[cfg(test)]
    sender: Option<Sender>,
}

fn blank(value: &Value) -> bool {
    value.is_null() || value == ""
}

fn parse(property: &str, draft: &str) -> Result<Option<FieldValue>, &'static str> {
    let text = draft.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let (value, help) = match property {
        "number" => {
            let number = text.parse().ok().and_then(serde_json::Number::from_f64);
            let help = "Enter a number such as 3 or 0.5.";
            return number.map(|n| Some(FieldValue::Number(n))).ok_or(help);
        }
        "date" => (
            MutationValue::Date { date: text.into() },
            "Enter a date as YYYY-MM-DD.",
        ),
        _ => (
            MutationValue::Text { text: text.into() },
            "This text is too long.",
        ),
    };
    value.checked().map(Some).map_err(|_| help)
}

impl Cells {
    /// Changes GitHub confirmed since the last frame. A failure becomes a notice.
    pub(super) fn finished(&mut self) -> Vec<Write> {
        let mut saved = vec![];
        for write in std::mem::take(&mut self.writes) {
            match write.job.poll() {
                None => self.writes.push(write),
                Some(Ok(())) => saved.push(write),
                Some(Err(error)) => self.notices.push(format!("{}: {error}", write.label)),
            }
        }
        saved
    }

    pub(super) fn notices(&mut self, ui: &mut Ui) {
        let ink = theme::palette(ui.ctx()).destructive;
        let mut dismissed = None;
        for (at, notice) in self.notices.iter().enumerate() {
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(12, 4))
                .show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        if controls::small_icon_button(ui, Icon::Close, "Dismiss").clicked() {
                            dismissed = Some(at);
                        }
                        ui.add(egui::Label::new(egui::RichText::new(notice).color(ink)).wrap());
                    });
                });
        }
        if let Some(at) = dismissed {
            self.notices.remove(at);
        }
    }

    /// The table is being read again, so its cells no longer predate the changes under way.
    pub(super) fn reread(&mut self) {
        for write in &mut self.writes {
            write.current = false;
        }
    }

    pub(super) fn editing(&self) -> bool {
        self.editor.is_some()
    }

    pub(super) fn saving(&self, item: &str) -> Option<&Write> {
        self.writes.iter().find(|write| write.edit.item == item)
    }

    fn send(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        edit: CellEdit,
        cell: Option<Value>,
        label: String,
    ) {
        let (worker, root) = (ctx.clone(), path.to_owned());
        let (sent, name) = (edit.clone(), label.clone());
        #[cfg(test)]
        let sender = self.sender.clone();
        let job = Job::start(ctx, move || {
            #[cfg(not(test))]
            let result = sent.run(&root);
            #[cfg(test)]
            let result = {
                let _ = root;
                sender.expect("a test must not reach GitHub")(&sent)
            };
            // Reported from here too because the user may have left this page.
            if result.is_err() {
                toast::info(&worker, format!("{name} was not confirmed"));
            }
            result
        });
        self.writes.push(Write {
            edit,
            cell,
            current: true,
            label,
            job,
        });
    }

    /// Sends the typed value, unless it is unchanged. An invalid one stays open.
    fn commit(&mut self, ctx: &egui::Context, path: &Path) {
        let Some(mut editor) = self.editor.take() else {
            return;
        };
        if editor.draft == editor.original {
            return;
        }
        let value = match parse(editor.property, &editor.draft) {
            Ok(_) if self.saving(&editor.edit.item).is_some() => {
                Err("Another change to this item is being saved. Try again in a moment.")
            }
            value => value,
        };
        let value = match value {
            Ok(value) => value,
            Err(error) => {
                editor.error = Some(error);
                self.editor = Some(editor);
                return;
            }
        };
        let cell = value.as_ref().and_then(|value| stored(&[], value));
        let next = cell.as_ref().map(|cell| &cell[editor.property]);
        let seen = &editor.edit.seen;
        let unchanged = match next {
            None => blank(seen),
            Some(next) => next == seen || next.is_number() && next.as_f64() == seen.as_f64(),
        };
        if unchanged {
            return;
        }
        let label = label(&editor.name, value.as_ref().map(|_| editor.draft.trim()));
        editor.edit.value = value;
        self.send(ctx, path, editor.edit, cell, label);
    }

    /// Finishes the open editor because its table or its turn is over.
    pub(super) fn leave(&mut self, ctx: &egui::Context, path: &Path) {
        self.commit(ctx, path);
        if let Some(editor) = self.editor.take() {
            let label = label(&editor.name, Some(&editor.draft));
            let error = editor.error.unwrap_or_default();
            self.notices.push(format!("{label} was not saved. {error}"));
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        place: Place<'_>,
        row: &Row,
        field: &Field,
        width: f32,
    ) {
        let text = row.cell(field);
        let name = format!("{}: {text}", field.name);
        let (Some(property), Some(project)) = (field.property(), &place.table.project_id) else {
            render::cell(ui, width, &text, &text, Look::Value);
            return;
        };
        if self
            .editor
            .as_ref()
            .is_some_and(|e| e.edit.item == row.id && e.edit.field == field.id)
        {
            self.edit(ui, place.path, width);
            return;
        }
        if let Some(write) = self.saving(&row.id) {
            let own = write.edit.field == field.id;
            let text = if own { "Saving…" } else { text.as_str() };
            render::cell(ui, width, text, text, Look::Value);
            return;
        }
        let hint = match property {
            "text" => "+ Add text",
            "number" => "+ Add number",
            "date" => "+ Add date",
            _ => "+ Select",
        };
        let response = if text.is_empty() {
            let name = format!("{}: {}", field.name, &hint[2..]);
            render::cell(ui, width, hint, &name, Look::Empty)
        } else {
            render::cell(ui, width, &text, &name, Look::Editable)
        };
        if !matches!(property, "optionId" | "iterationId") {
            if response.clicked() {
                let edit = edit(place, project, row, field, None);
                self.leave(ui.ctx(), place.path);
                let original = match &edit.seen {
                    Value::String(text) => text.clone(),
                    _ => text,
                };
                self.editor = Some(Editor {
                    edit,
                    name: target(field, row),
                    property,
                    draft: original.clone(),
                    original,
                    composing: false,
                    error: None,
                });
                response.surrender_focus();
            }
            return;
        }
        let seen = row.raw(field);
        let picked = egui::Popup::menu(&response)
            .width(240.0)
            .show(|ui| {
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .show(ui, |ui| choices(ui, field, &seen))
                    .inner
            })
            .and_then(|shown| shown.inner);
        if let Some(value) = picked {
            self.choose(ui.ctx(), place, row, field, value);
        }
    }

    /// Saves an option or iteration, or clears the field, unless the item already has it.
    pub(super) fn choose(
        &mut self,
        ctx: &egui::Context,
        place: Place<'_>,
        row: &Row,
        field: &Field,
        value: Option<FieldValue>,
    ) {
        let (Some(property), Some(project)) = (field.property(), &place.table.project_id) else {
            return;
        };
        if self.saving(&row.id).is_some() {
            return;
        }
        let seen = row.raw(field);
        let cell = value
            .as_ref()
            .and_then(|value| stored(field.choices(), value));
        let next = cell.as_ref().map(|cell| &cell[property]);
        if next == Some(&seen) || next.is_none() && blank(&seen) {
            return;
        }
        let shown = cell.as_ref().and_then(|cell| {
            let title = cell.get("name").or_else(|| cell.get("title"));
            title.and_then(Value::as_str)
        });
        let label = label(&target(field, row), shown);
        let edit = edit(place, project, row, field, value);
        self.send(ctx, place.path, edit, cell, label);
    }

    fn edit(&mut self, ui: &mut Ui, path: &Path, width: f32) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        let id = Id::new(FIELD);
        let (rect, _) = ui.allocate_exact_size(vec2(width, render::HEIGHT), egui::Sense::hover());
        let owns =
            ui.memory(|m| m.has_focus(id) || m.had_focus_last_frame(id) && m.focused().is_none());
        let ime = controls::ime_navigation(ui, &mut editor.composing, owns);
        let hint = match editor.property {
            "date" => "YYYY-MM-DD",
            "number" => "Number",
            _ => "Text",
        };
        let input = egui::TextEdit::singleline(&mut editor.draft)
            .id(id)
            .font(theme::sans(12.0))
            .hint_text(hint)
            .vertical_align(egui::Align::Center);
        let response = ui.put(rect.shrink2(vec2(4.0, 3.0)), input);
        controls::keep_ime_focus(&response, editor.composing);
        if response.changed() {
            editor.error = None;
        }
        if let Some(error) = editor.error {
            response.show_tooltip_text(error);
        }
        if response.lost_focus() {
            if !ime && ui.input(|i| i.key_pressed(Key::Escape)) {
                self.editor = None;
            } else {
                self.commit(ui.ctx(), path);
            }
        } else if ui.memory(|m| m.focused().is_none()) {
            // The row was scrolled out of view, or the value was refused.
            response.request_focus();
        }
    }
}

fn edit(
    place: Place<'_>,
    project: &str,
    row: &Row,
    field: &Field,
    value: Option<FieldValue>,
) -> CellEdit {
    CellEdit {
        host: place.project.host.clone(),
        owner: place.project.owner.clone(),
        owner_type: place.project.owner_type.clone(),
        number: place.project.number,
        project: project.to_owned(),
        item: row.id.clone(),
        field: field.id.clone(),
        seen: row.raw(field),
        value,
    }
}

fn target(field: &Field, row: &Row) -> String {
    format!("{} of {}", field.name, row.title())
}

fn label(target: &str, value: Option<&str>) -> String {
    match value {
        Some(value) => format!("Changing {target} to “{value}”"),
        None => format!("Clearing {target}"),
    }
}

/// The options of the field, then Clear. `Some(None)` clears the cell.
fn choices(ui: &mut Ui, field: &Field, seen: &Value) -> Option<Option<FieldValue>> {
    let p = theme::palette(ui.ctx());
    let mut picked = None;
    ui.spacing_mut().item_spacing.y = 1.0;
    let choice = |ui: &mut Ui, id: Option<&str>, title: &str, detail: &str, dot| {
        let height = if detail.is_empty() { 26.0 } else { 38.0 };
        let fill = controls::RowFill {
            hover: p.hover(p.popover),
            current: p.accent,
        };
        let current = id.is_some_and(|id| seen == id);
        let (rect, row) = controls::row(ui, height, current, true, fill, title);
        let mut left = rect.left() + 8.0;
        if let Some(dot) = dot {
            ui.painter()
                .circle_filled(pos2(left + 4.0, rect.center().y), 4.0, dot);
            left += 16.0;
        }
        let ink = if id.is_some() {
            p.foreground
        } else {
            p.muted_foreground
        };
        let room = rect.right() - left - 8.0;
        let top = rect.top() + 13.0;
        controls::text(ui, pos2(left, top), room, title, theme::sans(13.0), ink);
        if !detail.is_empty() {
            let at = pos2(left, rect.top() + 28.0);
            controls::text(ui, at, room, detail, theme::sans(10.5), p.muted_foreground);
        }
        row.clicked()
    };
    if field.kind == "iteration" {
        for (completed, heading) in [(true, "Completed"), (false, "Current & upcoming")] {
            let group = |i: &&Value| (i["completed"] == true) == completed;
            for (at, iteration) in field.iterations.iter().filter(group).enumerate() {
                let (Some(id), Some(title)) =
                    (iteration["id"].as_str(), iteration["title"].as_str())
                else {
                    continue;
                };
                if at == 0 {
                    ui.small(heading);
                }
                let start = iteration["startDate"].as_str().unwrap_or_default();
                let days = iteration["duration"].as_u64().unwrap_or_default();
                if choice(ui, Some(id), title, &format!("{start} · {days}d"), None) {
                    picked = Some(Some(FieldValue::IterationId(id.into())));
                }
            }
        }
    } else {
        for option in &field.options {
            let (Some(id), Some(name)) = (option["id"].as_str(), option["name"].as_str()) else {
                continue;
            };
            let dot = render::dot(option["color"].as_str().unwrap_or_default(), &p);
            if choice(ui, Some(id), name, "", Some(dot)) {
                picked = Some(Some(FieldValue::SingleSelectOptionId(id.into())));
            }
        }
    }
    if choice(ui, None, "Clear", "", None) {
        picked = Some(None);
    }
    picked
}
