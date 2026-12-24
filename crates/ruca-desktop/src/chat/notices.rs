//! Orca's notices above the message box: what happened, what can be done about it, and a way to
//! dismiss it.
use super::appearance;
use crate::{
    controls,
    icons::{self, Icon},
};
use eframe::egui::{Frame, Label, Margin, RichText, Ui, vec2};

/// One notice. `more` adds what goes under its text. Reports whether it was dismissed.
pub(super) fn show(
    ui: &mut Ui,
    icon: Icon,
    error: bool,
    text: &str,
    more: impl FnOnce(&mut Ui),
) -> bool {
    let p = appearance::palette(ui);
    let (edge, mark, ink) = if error {
        (
            p.destructive.gamma_multiply(0.3),
            p.destructive,
            p.foreground,
        )
    } else {
        (p.border, p.muted_foreground, p.muted_foreground)
    };
    let mut dismissed = false;
    Frame::new()
        .fill(p.card)
        .stroke((1.0, edge))
        .corner_radius(6)
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.add(icons::widget(icon, 14.0, mark));
                let room = (ui.available_width() - 28.0).max(40.0);
                ui.allocate_ui(vec2(room, 0.0), |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(room);
                        ui.add(Label::new(RichText::new(text).size(12.0).color(ink)).wrap());
                        more(ui);
                    });
                });
                dismissed = controls::small_icon_button(ui, Icon::Close, "Dismiss").clicked();
            });
        });
    dismissed
}

#[cfg(test)]
mod tests;
