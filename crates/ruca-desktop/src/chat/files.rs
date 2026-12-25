//! The files a message has for its agent, shown in place of the lines about them.
use super::egui;
use crate::icons::{self, Icon};
use egui::{RichText, Ui, vec2};
use ruca_sessions::chat::files::split;

pub(super) fn chips(ui: &mut Ui, prompt: &str) {
    for file in split(prompt).1 {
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
    if !body.trim().is_empty() {
        return body.to_owned();
    }
    let names: Vec<_> = split(prompt).1.into_iter().map(|file| file.name).collect();
    names.join(", ")
}
