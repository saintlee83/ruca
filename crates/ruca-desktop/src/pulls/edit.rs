//! The title of the open issue or pull request, and the description of a pull request, while
//! they are edited. The text lives in the window's memory by item, so a refresh or navigation
//! keeps it. It is sent by the shared editor of the item, one change at a time.

use super::{marks::marks, people::item};
use crate::{
    controls,
    icons::Icon,
    issues::{
        details::Draft,
        people::{Editor, editor},
    },
    theme,
    unsent::{Unsent, kept},
};
use eframe::egui::{self, RichText, Ui};
use egui_commonmark::CommonMarkCache;
use ruca_workspace::github::{
    people::{Change, Item, Part},
    pull_details::Header,
};
use serde_json::Value;
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

type Shared = Arc<Mutex<Option<Draft>>>;

impl Unsent for Option<Draft> {
    fn unsent(&self, page: &str, places: &mut Vec<String>) {
        if self.as_ref().is_some_and(Draft::changed) {
            places.push(page.to_owned());
        }
    }
}

/// The item on the page, with the texts as the page shows them.
pub(crate) struct Subject<'a> {
    pub item: Item,
    pub shown: &'a Value,
    pub may_edit: bool,
}

impl<'a> Subject<'a> {
    pub(super) fn pull(ctx: &egui::Context, path: &Path, header: &'a Header) -> Self {
        let marks = marks(ctx, path, &header.revision);
        let may_edit = marks.lock().unwrap().may_edit();
        Self {
            item: item(header),
            shown: &header.item,
            may_edit,
        }
    }
}

/// The change that puts `text` in the place of what the page shows now.
fn change(on: &Subject<'_>, part: Part, text: &str) -> Change {
    Change::Edit {
        part,
        before: part.of(on.shown).to_owned(),
        after: match part {
            Part::Title => text.trim().to_owned(),
            Part::Description => text.to_owned(),
        },
    }
}

/// The draft of `part`. One that GitHub has by now is closed, and one that the user has not
/// changed yet follows the text on GitHub.
fn shared(ctx: &egui::Context, path: &Path, on: &Subject<'_>, part: Part) -> Shared {
    let id = egui::Id::new(("item-edit", path, on.item.url(), part.name()));
    let shared: Shared = kept(ctx, id, &on.item.url());
    let latest = part.of(on.shown);
    let saved = shared.lock().unwrap().take_if(|draft| {
        if draft.original == latest || !draft.editor.valid(true) {
            return false;
        }
        if draft.editor.text == draft.original {
            *draft = Draft::new(latest);
            return false;
        }
        change(on, part, &draft.editor.text).applied(on.shown)
    });
    if saved.is_some() {
        // A lost answer left an error that the text on GitHub has settled.
        let editor = editor(ctx, &on.item);
        forget_problem(&mut editor.lock().unwrap(), part);
    }
    shared
}

fn is_about(change: &Change, part: Part) -> bool {
    matches!(change, Change::Edit { part: at, .. } if *at == part)
}

fn forget_problem(editor: &mut Editor, part: Part) {
    (editor.problem).take_if(|(change, _)| is_about(change, part));
}

fn writing(ctx: &egui::Context, on: &Subject<'_>, part: Part) -> bool {
    let editor = editor(ctx, &on.item);
    let editor = editor.lock().unwrap();
    (editor.sending.as_ref()).is_some_and(|(change, _)| is_about(change, part))
}

pub(crate) fn title(ui: &mut Ui, path: &Path, on: &Subject<'_>) {
    let shared = shared(ui.ctx(), path, on, Part::Title);
    let mut open = shared.lock().unwrap();
    let Some(draft) = open.as_mut() else {
        let title = on.shown["title"].as_str().unwrap_or("Pull request");
        ui.horizontal(|ui| {
            ui.scope(|ui| {
                ui.set_max_width(ui.available_width() - if on.may_edit { 32.0 } else { 0.0 });
                let label = egui::Label::new(RichText::new(title).size(18.0).strong());
                // The page of an issue scrolls with its title.
                let label = match on.item {
                    Item::Issue(..) => label.wrap(),
                    _ => label.truncate(),
                };
                ui.add(label).on_hover_text(title);
            });
            if on.may_edit && controls::small_icon_button(ui, Icon::Pencil, "Edit title").clicked()
            {
                *open = Some(Draft::new(Part::Title.of(on.shown)));
            }
        });
        return;
    };
    let writing = writing(ui.ctx(), on, Part::Title);
    let field = egui::TextEdit::singleline(&mut draft.editor.text)
        .hint_text("Title")
        .desired_width(f32::INFINITY);
    // Undo must not bring back the title of another item.
    let field = controls::name_edit(("item-title", on.item.url()), field);
    let field = ui.add_enabled(!writing, field);
    let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    finish(ui, path, on, Part::Title, &mut open, None, entered);
}

/// Returns whether the editor is shown in place of the description.
pub(super) fn description(
    ui: &mut Ui,
    path: &Path,
    on: &Subject<'_>,
    markdown: &mut CommonMarkCache,
) -> bool {
    let shared = shared(ui.ctx(), path, on, Part::Description);
    let mut open = shared.lock().unwrap();
    ui.horizontal(|ui| {
        ui.strong("Description");
        if open.is_none()
            && on.may_edit
            && controls::ghost_button(ui, true, "Edit description").clicked()
        {
            *open = Some(Draft::new(Part::Description.of(on.shown)));
        }
    });
    let Some(draft) = open.as_mut() else {
        return false;
    };
    let writing = writing(ui.ctx(), on, Part::Description);
    let show = |ui: &mut Ui| (draft.editor).show(ui, markdown, writing, "Pull request description");
    let field = ui.push_id("pr-description", show).inner;
    finish(ui, path, on, Part::Description, &mut open, field, false);
    true
}

/// The buttons of an open draft and why it cannot be saved or was not.
fn finish(
    ui: &mut Ui,
    path: &Path,
    on: &Subject<'_>,
    part: Part,
    open: &mut Option<Draft>,
    field: Option<egui::Response>,
    entered: bool,
) {
    let Some(draft) = open else { return };
    let item = &on.item;
    let shared = editor(ui.ctx(), item);
    let mut editor = shared.lock().unwrap();
    let writing = (editor.sending.as_ref()).is_some_and(|(change, _)| is_about(change, part));
    let latest = part.of(on.shown);
    let change = change(on, part, &draft.editor.text);
    let valid = change.check();
    if let (Part::Title, Err(error)) = (part, &valid) {
        let ink = theme::palette(ui.ctx()).destructive;
        ui.colored_label(ink, error.to_string());
    }
    let ready =
        valid.is_ok() && draft.editor.valid(true) && !editor.sending() && !change.applied(on.shown);
    let entered = entered && ready && draft.original == latest;
    let (save, cancel) = ui
        .add_enabled_ui(!writing, |ui| {
            draft.actions(ui, ("GitHub", part.name()), latest, ready, |ui, editor| {
                if part == Part::Description {
                    editor.attach(ui, path, item.repository(), field, !writing);
                }
                ui.weak(format!("GitHub · {}#{}", item.repository(), item.number()));
                if writing {
                    crate::motion::spinner(ui);
                    ui.weak("Saving…");
                }
            })
        })
        .inner;
    if save || entered {
        editor.send(ui.ctx(), path, item, change);
    } else if cancel {
        *open = None;
        forget_problem(&mut editor, part);
    }
    editor.problem(ui, |change| is_about(change, part));
}

#[cfg(test)]
mod tests;
