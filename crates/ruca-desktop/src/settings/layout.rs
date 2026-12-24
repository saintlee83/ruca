//! The groups and rows every settings page is laid out with.
use crate::{controls, theme};
use eframe::egui::{Margin, Response, RichText, Ui};

pub(crate) fn section(ui: &mut Ui, title: &str) {
    ui.add_space(16.0);
    ui.label(RichText::new(title).size(15.0));
    ui.add_space(2.0);
}

/// Orca's settings group: its title over a bordered card of rows.
pub(crate) fn group(ui: &mut Ui, title: &str, draw: impl FnOnce(&mut Ui)) {
    section(ui, title);
    card(ui, title, draw);
}

/// A group with something beside its title, such as a count or a button.
pub(crate) fn group_with<R>(
    ui: &mut Ui,
    title: &str,
    beside: impl FnOnce(&mut Ui) -> R,
    draw: impl FnOnce(&mut Ui),
) -> R {
    ui.add_space(16.0);
    let beside = ui
        .horizontal_wrapped(|ui| {
            ui.label(RichText::new(title).size(15.0));
            beside(ui)
        })
        .inner;
    ui.add_space(2.0);
    card(ui, title, draw);
    beside
}

/// The card of a group alone. `id` keeps its rows apart from those of other cards.
pub(crate) fn card(ui: &mut Ui, id: &str, draw: impl FnOnce(&mut Ui)) {
    let p = theme::palette(ui.ctx());
    ui.push_id(id, |ui| {
        controls::card(p.card, p.border)
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                // A slider's rail is otherwise the color of the card under it.
                ui.visuals_mut().widgets.inactive.bg_fill = p.input;
                draw(ui);
            });
    });
}

/// One setting of a group: its name, its control and Orca's line about it, if any.
pub(crate) fn row<R>(
    ui: &mut Ui,
    title: &str,
    about: &str,
    control: impl FnOnce(&mut Ui) -> R,
) -> R {
    controls::rule(ui);
    let drawn = ui
        .horizontal_wrapped(|ui| {
            // As tall as a segmented control, so that the name is level with it.
            ui.set_row_height(32.0);
            let label = ui.label(RichText::new(title).size(14.0));
            controls::labelled(ui, label.id, control)
        })
        .inner;
    if !about.is_empty() {
        quiet(ui, about);
    }
    drawn
}

/// egui does not wrap a combo box by itself: it would run past the card's edge.
pub(crate) fn end_row_before_combo(ui: &mut Ui) {
    if ui.available_size_before_wrap().x < 120.0 {
        ui.end_row();
    }
}

/// Names a field for a screen reader: a hint is no name, and the text beside it is not tied to it.
pub(crate) fn named(field: Response, name: &str) -> Response {
    let ctx = &field.ctx;
    ctx.accesskit_node_builder(field.id, |node| node.set_label(name));
    field
}

pub(crate) fn quiet(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(12.5).weak());
}

#[cfg(test)]
mod tests;
