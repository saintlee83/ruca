//! Display-only previews from the verified installed package. No guest
//! web view, action handler or plugin worker is involved.
use super::*;
use ruca_plugins::panels::{Block, Tone};

pub(super) fn show(ui: &mut Ui, plugin: &Overview) {
    if plugin.panels.is_empty() {
        return;
    }
    page::section(
        ui,
        "Panel previews",
        Some(plugin.panels.len().to_string()),
        |ui| {
            quiet(
                ui,
                "Static content from this plugin. Previewing it runs no code.",
            );
            for panel in &plugin.panels {
                egui::CollapsingHeader::new(RichText::new(&panel.title).strong())
                    .id_salt((
                        "panel-preview",
                        &plugin.key,
                        &plugin.fingerprint,
                        &panel.panel_id,
                    ))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 6.0;
                        ui.add_space(3.0);
                        quiet(ui, &format!("Panel ID · {}", panel.panel_id));
                        block(ui, &panel.content);
                    });
            }
        },
    );
}

fn block(ui: &mut Ui, content: &Block) {
    let p = theme::palette(ui.ctx());
    let label = |ui: &mut Ui, text: RichText| {
        ui.add(egui::Label::new(text).wrap());
    };
    match content {
        Block::Stack { children } => {
            for child in children {
                block(ui, child);
            }
        }
        Block::Card {
            title,
            description,
            children,
        } => {
            controls::card(p.background, p.border)
                .inner_margin(10)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    label(ui, RichText::new(title).strong());
                    if let Some(description) = description {
                        quiet(ui, description);
                    }
                    for child in children {
                        block(ui, child);
                    }
                });
        }
        Block::Heading { text } => label(ui, RichText::new(text).size(15.0).strong()),
        Block::Text { text } => label(ui, RichText::new(text).size(13.0)),
        Block::Badge { text, tone } => {
            let ink = match tone {
                Tone::Neutral => p.foreground,
                Tone::Accent => p.link,
                Tone::Success => p.status_success,
                Tone::Warning => p.status_warning,
                Tone::Danger => p.destructive,
            };
            egui::Frame::new()
                .fill(theme::mix(ink, 0.10, p.card))
                .corner_radius(6)
                .inner_margin(egui::Margin::symmetric(7, 3))
                .show(ui, |ui| {
                    label(ui, RichText::new(text).size(12.0).strong().color(ink));
                });
        }
        Block::Progress { label: text, value } => {
            label(ui, RichText::new(format!("{text} · {value}%")).size(12.0));
            ui.add(egui::ProgressBar::new(f32::from(*value) / 100.0).desired_height(6.0));
        }
        Block::List {
            label: title,
            items,
        } => {
            if let Some(title) = title {
                label(ui, RichText::new(title).strong());
            }
            for item in items {
                ui.horizontal_top(|ui| {
                    ui.weak("•");
                    ui.vertical(|ui| {
                        label(ui, RichText::new(&item.title).size(13.0));
                        if let Some(detail) = &item.description {
                            quiet(ui, detail);
                        }
                    });
                });
            }
        }
    }
}
