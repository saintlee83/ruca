//! Display-only previews from the verified installed package. No guest
//! web view, action handler or plugin worker is involved.
use super::*;
use ruca_plugins::panels::{Block, Panel, Tone};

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
                    .show(ui, |ui| contents(ui, panel));
            }
        },
    );
}

/// A single verified remote panel, always expanded. No installation,
/// settings, links or worker actions are available from this view.
pub(crate) fn shared(ui: &mut Ui, panel: &Panel) {
    ui.vertical(|ui| {
        ui.add(egui::Label::new(RichText::new(&panel.title).strong().size(15.0)).wrap());
        contents(ui, panel);
    });
}

fn contents(ui: &mut Ui, panel: &Panel) {
    ui.set_width(ui.available_width());
    ui.spacing_mut().item_spacing.y = 6.0;
    ui.add_space(3.0);
    quiet(ui, &format!("Panel ID · {}", panel.panel_id));
    block(ui, &panel.content);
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

#[cfg(test)]
mod tests {
    use super::{egui::accesskit::Role, shared};
    use egui_kittest::{Harness, kittest::Queryable};
    use serde_json::json;

    #[test]
    fn shared_panel_is_open_without_local_controls_or_links() -> std::io::Result<()> {
        let reply = json!({
            "id":"request-1", "ok":true, "_meta":{"runtimeId":"host"},
            "result":{"panelId":"report", "title":"Build report",
                "content":{"type":"Card", "title":"Checks", "description":"Remote results",
                    "children":[
                        {"type":"Heading","text":"Summary"},
                        {"type":"Text","text":"Build finished"},
                        {"type":"Badge","text":"Passed","tone":"success"},
                        {"type":"List","label":null,"items":[{"title":"Tests","description":"Complete"}]},
                        {"type":"Progress","label":"Reviewed","value":75}
                    ]}}
        });
        let panel = ruca_plugins::panels::decode_shared(&reply, "sample.tools", "report")?;
        let mut h = Harness::new_ui(move |ui| shared(ui, &panel));
        h.run_steps(3);
        for text in [
            "Build report",
            "Panel ID · report",
            "Checks",
            "Remote results",
            "Summary",
            "Build finished",
            "Passed",
            "Tests",
            "Complete",
            "Reviewed · 75%",
        ] {
            h.get_by_label(text);
        }
        for role in [Role::Link, Role::Button] {
            assert!(h.query_all_by_role(role).next().is_none());
        }
        Ok(())
    }
}
