//! The files a message has for its agent, shown in place of the lines about them.
use super::{as_shown, egui, split_mentions};
use crate::icons::{self, Icon};
use egui::{RichText, Ui, vec2};
use ruca_sessions::chat::files::{Attached, names, split};
use std::borrow::Cow;

pub(super) fn chips(ui: &mut Ui, prompt: &str) {
    rows(ui, &split(prompt).1);
}

pub(super) fn rows<'a>(ui: &mut Ui, files: impl IntoIterator<Item = &'a Attached>) {
    for file in files {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(14., 14.), egui::Sense::hover());
            let ink = ui.visuals().weak_text_color();
            icons::paint(ui.painter(), rect, Icon::named("Paperclip"), ink);
            let label = format!("{} · {}", file.name, file.about);
            ui.add(egui::Label::new(RichText::new(&label).small()).truncate())
                .on_hover_text(format!("{label}\n{}", file.path));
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
