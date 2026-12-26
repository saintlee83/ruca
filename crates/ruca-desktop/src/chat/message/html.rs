//! Orca's **Code** and **Preview** of a whole HTML page that a reply has in a code block. The
//! preview is the one of published pages: labels only, so nothing in it runs, loads or opens.
use crate::{artifacts::Document, controls};
use eframe::egui::{
    self, Id, Ui,
    cache::{ComputerMut, FrameCache},
};
use std::sync::Arc;

/// Orca's height, where it scrolls.
const HEIGHT: f32 = 200.;

#[derive(Default)]
struct Parsed;

impl ComputerMut<&str, Arc<Document>> for Parsed {
    fn compute(&mut self, code: &str) -> Arc<Document> {
        Arc::new(Document::parse(code.to_owned(), false))
    }
}

/// Whether the block is a page and not a part of one, which says as much as its code.
pub(super) fn is_page(language: &str, code: &str) -> bool {
    let code = code.trim_start();
    language.eq_ignore_ascii_case("html")
        && ["<!doctype html", "<html"].iter().any(|tag| {
            code.get(..tag.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(tag))
                && code[tag.len()..].starts_with(|next: char| next == '>' || next.is_whitespace())
        })
}

pub(super) fn previewing(ui: &Ui, block: Id) -> bool {
    ui.data(|d| d.get_temp(block.with("preview")))
        .unwrap_or_default()
}

/// The switch above the block. Its words are no part of the reply, so Find is not to see them.
pub(super) fn switch(ui: &mut Ui, block: Id, now: bool) {
    if !ui.is_enabled() {
        ui.allocate_space(egui::vec2(0., 26.));
        return;
    }
    let views = [(false, "Code"), (true, "Preview")];
    if let Some(preview) = controls::segmented(ui, now, &views) {
        ui.data_mut(|d| d.insert_temp(block.with("preview"), preview));
        ui.ctx().request_repaint();
    }
}

pub(super) fn show(ui: &mut Ui, block: Id, code: &str) {
    let page = ui.memory_mut(|m| {
        let pages = m.caches.cache::<FrameCache<Arc<Document>, Parsed>>();
        pages.get(code)
    });
    ui.push_id(block.with("page"), |ui| {
        ui.set_max_height(HEIGHT);
        page.show(ui, false, &mut 0);
    });
}

#[cfg(test)]
mod tests;
