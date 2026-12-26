//! The title and the description of the open pull request while they are edited. The text
//! lives in the window's memory by pull request, so a refresh or navigation keeps it. It is
//! sent by the shared editor of the item, one change at a time.

use super::{marks::marks, people::item};
use crate::{
    controls,
    icons::Icon,
    issues::{
        details::Draft,
        people::{Editor, editor},
    },
    theme,
};
use eframe::egui::{self, RichText, Ui};
use egui_commonmark::CommonMarkCache;
use ruca_workspace::github::{
    people::{Change, Part},
    pull_details::Header,
};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

type Shared = Arc<Mutex<Option<Draft>>>;

/// The change that puts `text` in the place of what the page shows now.
fn change(header: &Header, part: Part, text: &str) -> Change {
    Change::Edit {
        part,
        before: part.of(&header.item).to_owned(),
        after: match part {
            Part::Title => text.trim().to_owned(),
            Part::Description => text.to_owned(),
        },
    }
}

/// The draft of `part`. One that GitHub has by now is closed, and one that the user has not
/// changed yet follows the text on GitHub.
fn shared(ctx: &egui::Context, path: &Path, header: &Header, part: Part) -> Shared {
    let rev = &header.revision;
    let id = egui::Id::new(("pr-edit", path, &rev.repo, rev.number, part.name()));
    let shared = ctx.data_mut(|d| d.get_temp_mut_or_default::<Shared>(id).clone());
    let latest = part.of(&header.item);
    let saved = shared.lock().unwrap().take_if(|draft| {
        if draft.original == latest || !draft.editor.valid(true) {
            return false;
        }
        if draft.editor.text == draft.original {
            *draft = Draft::new(latest);
            return false;
        }
        change(header, part, &draft.editor.text).applied(&header.item)
    });
    if saved.is_some() {
        // A lost answer left an error that the text on GitHub has settled.
        let editor = editor(ctx, &item(header));
        forget_problem(&mut editor.lock().unwrap(), part);
    }
    shared
}

fn may_edit(ctx: &egui::Context, path: &Path, header: &Header) -> bool {
    let marks = marks(ctx, path, &header.revision);
    marks.lock().unwrap().may_edit()
}

fn is_about(change: &Change, part: Part) -> bool {
    matches!(change, Change::Edit { part: at, .. } if *at == part)
}

fn forget_problem(editor: &mut Editor, part: Part) {
    (editor.problem).take_if(|(change, _)| is_about(change, part));
}

fn writing(ctx: &egui::Context, header: &Header, part: Part) -> bool {
    let editor = editor(ctx, &item(header));
    let editor = editor.lock().unwrap();
    (editor.sending.as_ref()).is_some_and(|(change, _)| is_about(change, part))
}

pub(super) fn title(ui: &mut Ui, path: &Path, header: &Header) {
    let shared = shared(ui.ctx(), path, header, Part::Title);
    let mut open = shared.lock().unwrap();
    let Some(draft) = open.as_mut() else {
        let title = header.item["title"].as_str().unwrap_or("Pull request");
        ui.horizontal(|ui| {
            let may_edit = may_edit(ui.ctx(), path, header);
            ui.scope(|ui| {
                ui.set_max_width(ui.available_width() - if may_edit { 32.0 } else { 0.0 });
                ui.add(egui::Label::new(RichText::new(title).size(18.0).strong()).truncate())
                    .on_hover_text(title);
            });
            if may_edit && controls::small_icon_button(ui, Icon::Pencil, "Edit title").clicked() {
                *open = Some(Draft::new(Part::Title.of(&header.item)));
            }
        });
        return;
    };
    let writing = writing(ui.ctx(), header, Part::Title);
    let field = egui::TextEdit::singleline(&mut draft.editor.text)
        .hint_text("Pull request title")
        .desired_width(f32::INFINITY);
    // Undo must not bring back the title of another pull request.
    let field = controls::name_edit(("pr-title", header.revision.url()), field);
    let field = ui.add_enabled(!writing, field);
    let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    finish(ui, path, header, Part::Title, &mut open, None, entered);
}

/// Returns whether the editor is shown in place of the description.
pub(super) fn description(
    ui: &mut Ui,
    path: &Path,
    header: &Header,
    markdown: &mut CommonMarkCache,
) -> bool {
    let shared = shared(ui.ctx(), path, header, Part::Description);
    let mut open = shared.lock().unwrap();
    ui.horizontal(|ui| {
        ui.strong("Description");
        if open.is_none()
            && may_edit(ui.ctx(), path, header)
            && controls::ghost_button(ui, true, "Edit description").clicked()
        {
            *open = Some(Draft::new(Part::Description.of(&header.item)));
        }
    });
    let Some(draft) = open.as_mut() else {
        return false;
    };
    let writing = writing(ui.ctx(), header, Part::Description);
    let show = |ui: &mut Ui| (draft.editor).show(ui, markdown, writing, "Pull request description");
    let field = ui.push_id("pr-description", show).inner;
    finish(ui, path, header, Part::Description, &mut open, field, false);
    true
}

/// The buttons of an open draft and why it cannot be saved or was not.
fn finish(
    ui: &mut Ui,
    path: &Path,
    header: &Header,
    part: Part,
    open: &mut Option<Draft>,
    field: Option<egui::Response>,
    entered: bool,
) {
    let Some(draft) = open else { return };
    let rev = &header.revision;
    let item = item(header);
    let shared = editor(ui.ctx(), &item);
    let mut editor = shared.lock().unwrap();
    let writing = (editor.sending.as_ref()).is_some_and(|(change, _)| is_about(change, part));
    let latest = part.of(&header.item);
    let change = change(header, part, &draft.editor.text);
    let valid = change.check();
    if let (Part::Title, Err(error)) = (part, &valid) {
        let ink = theme::palette(ui.ctx()).destructive;
        ui.colored_label(ink, error.to_string());
    }
    let ready = valid.is_ok()
        && draft.editor.valid(true)
        && !editor.sending()
        && !change.applied(&header.item);
    let entered = entered && ready && draft.original == latest;
    let (save, cancel) = ui
        .add_enabled_ui(!writing, |ui| {
            draft.actions(ui, ("GitHub", part.name()), latest, ready, |ui, editor| {
                if part == Part::Description {
                    editor.attach(ui, path, &rev.repo, field, !writing);
                }
                ui.weak(format!("GitHub · {}#{}", rev.repo, rev.number));
                if writing {
                    ui.spinner();
                    ui.weak("Saving…");
                }
            })
        })
        .inner;
    if save || entered {
        editor.send(ui.ctx(), path, &item, change);
    } else if cancel {
        *open = None;
        forget_problem(&mut editor, part);
    }
    editor.problem(ui, |change| is_about(change, part));
}

#[cfg(test)]
mod tests;
