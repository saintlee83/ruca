//! Orca's **Code** and **Preview** of a whole HTML page that a reply has in a code block. The
//! preview is the one of published pages: labels only, so nothing in it runs, loads or opens.
use crate::{artifacts::Document, controls, job::Job};
use eframe::egui::{self, Id, Ui, mutex::Mutex};
use std::sync::Arc;

/// Orca's height, where it scrolls.
const HEIGHT: f32 = 200.;

/// The page as it was read last. While the reply grows, it is read again and again, one after the
/// other and never by the window's thread: a page can be made to take seconds.
#[derive(Default)]
struct Page {
    read: Option<Document>,
    job: Option<Job<Document>>,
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
        ui.data_mut(|d| {
            d.insert_temp(block.with("preview"), preview);
            d.remove::<Arc<Mutex<Page>>>(block.with("page"));
        });
        ui.ctx().request_repaint();
    }
}

pub(super) fn show(ui: &mut Ui, block: Id, code: &str) {
    let id = block.with("page");
    let page = ui.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Page>>>(id).clone());
    let mut page = page.lock();
    if let Some(read) = page.job.as_ref().and_then(Job::poll) {
        page.job = None;
        page.read = read.ok();
    }
    if page.job.is_none() && page.read.as_ref().is_none_or(|read| read.source != code) {
        let code = code.to_owned();
        let read = move || Ok(Document::parse(code, false));
        page.job = Some(Job::start(ui.ctx(), read));
    }
    ui.push_id(id, |ui| {
        ui.set_height(HEIGHT);
        match &page.read {
            Some(read) => read.show(ui, false, &mut 0),
            None => {
                crate::motion::spinner(ui);
            }
        }
    });
}

#[cfg(test)]
mod tests;
