//! Orca's ring in the composer: how much of the context window the last response filled.
use super::{appearance, steps::tokens};
use eframe::egui::{self, Align, Layout, RichText, vec2};
use ruca_sessions::chat::context_usage::ContextUsage;
use std::f32::consts::TAU;

/// Past this the window is nearly spent, and the ring turns red to say so.
const CRITICAL: f64 = 90.0;

/// Rounded and not clamped, so a window over its limit reads above 100.
fn percent(usage: ContextUsage) -> f64 {
    (usage.used as f64 / usage.window as f64 * 100.0).round()
}

pub(super) fn ring(ui: &mut egui::Ui, usage: ContextUsage) {
    let p = appearance::palette(ui);
    let percent = percent(usage);
    let filled = (percent / 100.0).min(1.0) as f32;
    let (used, window) = (tokens(usage.used), tokens(usage.window));
    let (rect, response) = ui.allocate_exact_size(vec2(28.0, 28.0), egui::Sense::click());
    response.widget_info(|| {
        let label = format!("Context {used} of {window} tokens, {percent}% used");
        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label)
    });
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, 6.0, p.hover(p.card));
    }
    let ink = if percent >= CRITICAL {
        p.destructive
    } else {
        p.muted_foreground
    };
    let (center, radius) = (rect.center(), 7.0);
    ui.painter()
        .circle_stroke(center, radius, (2.0, ink.gamma_multiply(0.25)));
    let arc = (0..=48)
        .map(|i| {
            let angle = TAU * (filled * i as f32 / 48.0 - 0.25);
            center + radius * vec2(angle.cos(), angle.sin())
        })
        .collect();
    ui.painter()
        .add(egui::Shape::line(arc, egui::Stroke::new(2.0, ink)));

    let card = |ui: &mut egui::Ui| {
        ui.set_width(256.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Context").strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let sizes = format!("{used}/{window} ({percent}%)");
                ui.label(RichText::new(sizes).color(p.muted_foreground));
            });
        });
        ui.add(
            egui::ProgressBar::new(filled)
                .desired_height(6.0)
                .fill(p.foreground),
        );
        ui.label(
            RichText::new("Estimated from the last response.")
                .size(11.0)
                .color(p.muted_foreground),
        );
    };
    // Hover shows it, and a click or Enter for those who do not hover.
    egui::Popup::menu(&response).show(card);
    response.on_hover_ui(card);
}

#[cfg(test)]
mod tests;
