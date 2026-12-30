//! The files a message has for its agent, shown in place of the lines about them.
use super::{
    as_shown, egui,
    pictures::{Pictures, Scope},
    split_mentions,
};
use crate::icons::{self, Icon};
use egui::{RichText, Ui, vec2};
use ruca_sessions::chat::files::{Attached, names, split};
use ruca_sessions::{Store, Uuid};
use std::borrow::Cow;

pub(super) fn chips(
    ui: &mut Ui,
    prompt: &str,
    sessions: &Store,
    chat: Option<Uuid>,
    pictures: &mut Pictures,
) {
    rows(ui, &split(prompt).1, sessions, chat, pictures);
}

pub(super) fn rows<'a>(
    ui: &mut Ui,
    files: impl IntoIterator<Item = &'a Attached>,
    sessions: &Store,
    chat: Option<Uuid>,
    pictures: &mut Pictures,
) {
    for file in files {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(14., 14.), egui::Sense::hover());
            let ink = ui.visuals().weak_text_color();
            icons::paint(ui.painter(), rect, Icon::named("Paperclip"), ink);
            let label = format!("{} · {}", file.name, file.about);
            let row = egui::Label::new(RichText::new(&label).small()).truncate();
            let Some(owner) = chat else {
                ui.add(row);
                return;
            };
            let button = ui
                .add(row.sense(egui::Sense::click()))
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let button = button.on_hover_text(format!("{label}\nOpen preview"));
            if button.clicked() {
                // Never open a path supplied by the message. Only this chat's verified copy.
                pictures.preview_copy(
                    ui.ctx(),
                    button.id,
                    Scope {
                        owner,
                        sessions,
                        files: None,
                    },
                    file,
                );
            }
        });
    }
}

/// What stands for a message in a list: its words, or else the names of its files.
pub(super) fn words(prompt: &str, body: &str) -> String {
    if body.trim().is_empty() {
        names(prompt)
    } else {
        body.to_owned()
    }
}

/// What a bubble has beside the chips. Find marks what it counts, in a file's name too.
pub(super) fn bubble(prompt: &str, searching: bool) -> Cow<'_, str> {
    if !searching && split_mentions(prompt).0.trim().is_empty() {
        return "".into();
    }
    as_shown(prompt)
}
