//! Orca's page of one plugin: its header, what is wrong with it, what it can access, its
//! settings and its log. All of its text is the plugin's own, so it is drawn as plain text.

use super::*;
use ruca_plugins::Problem;

/// What is wrong with a plugin that cannot load: the title and what to do.
pub(super) fn trouble(plugin: &Overview) -> Option<(&'static str, &'static str)> {
    let body = match plugin.problem? {
        Problem::Incompatible => "This plugin requires a different Ruca version.",
        Problem::Invalid => "This version can’t load in this Ruca. Add it from its folder again.",
        Problem::Files => "Its files are missing or damaged. Add it from its folder again.",
    };
    Some(("Ruca can’t load this plugin", body))
}

/// The log as Orca's lines: when, the level, and what happened. A log outlives the day here,
/// so the time carries its date.
pub(super) fn log_lines(log: &Value, zone: &jiff::tz::TimeZone) -> Vec<String> {
    let lines = log["lines"].as_array().map_or(&[][..], |lines| &lines[..]);
    lines
        .iter()
        .map(|line| {
            let at = clock(line["ts"].as_i64().unwrap_or_default(), zone);
            let level = plain(&text(line, "level"));
            format!("{at} {level:<5} {}", plain(&text(line, "line")))
        })
        .collect()
}

fn clock(ms: i64, zone: &jiff::tz::TimeZone) -> String {
    jiff::Timestamp::from_millisecond(ms).map_or_else(
        |_| String::new(),
        |at| {
            at.to_zoned(zone.clone())
                .strftime("%b %-d %H:%M:%S")
                .to_string()
        },
    )
}

/// Orca's notice on a plugin's page, there until what it says is acted on.
fn alert(ui: &mut Ui, icon: Icon, ink: egui::Color32, title: &str, body: &str) {
    let p = theme::palette(ui.ctx());
    ui.add_space(16.0);
    let edge = ink.gamma_multiply(0.35);
    controls::card(theme::mix(ink, 0.07, p.background), edge)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.add(icons::widget(icon, 16.0, ink));
                ui.vertical(|ui| {
                    ui.label(RichText::new(title).size(13.5).strong());
                    ui.label(RichText::new(body).size(12.0).color(p.muted_foreground));
                });
            });
        });
}

/// Orca's section of the page: a small heading and its rows in a card.
pub(super) fn section(
    ui: &mut Ui,
    title: &str,
    count: Option<String>,
    rows: impl FnOnce(&mut Ui),
) -> egui::Response {
    let p = theme::palette(ui.ctx());
    ui.add_space(20.0);
    let heading = ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(12.0).strong());
        if let Some(count) = count {
            ui.label(RichText::new(count).size(11.0).color(p.muted_foreground));
        }
    });
    controls::card(p.card, p.border)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            rows(ui);
        });
    heading.response
}

pub(super) struct Shown<'a> {
    pub listed: &'a Listed,
    pub system_on: bool,
    pub idle: bool,
    pub log: Option<&'a Log>,
    pub show_log: &'a mut bool,
    pub now: adds::Now<'a>,
}

impl Shown<'_> {
    /// What was chosen on the page, and whether to go back to the list.
    pub fn show(self, ui: &mut Ui, edits: &mut settings::Edits) -> (Chosen, bool) {
        let p = theme::palette(ui.ctx());
        let Listed { kind, plugin, .. } = self.listed;
        let worker = *kind == Kind::Worker;
        let back = ui
            .add(controls::menu_row(ui, Icon::ArrowLeft, "Back to Plugins").frame(false))
            .clicked();
        ui.add_space(8.0);
        let mut chosen = self.header(ui);
        self.alerts(ui);
        // Nothing can be tried before the plugin is on, which for a worker takes its consent.
        let live = matches!(
            Status::of(plugin, self.system_on),
            Status::On | Status::Failed
        );
        adds::show(ui, self.listed, live, &self.now, &mut chosen);
        panels::show(ui, plugin);
        section(ui, "Can access", None, |ui| {
            let mut row = |icon: Icon, text: &str| {
                ui.horizontal(|ui| {
                    ui.add(icons::widget(icon, 14.0, p.muted_foreground));
                    ui.add(egui::Label::new(RichText::new(text).size(13.0)).wrap());
                });
            };
            if !worker {
                return row(Icon::Shield, "Nothing outside its own files");
            }
            row(Icon::AlertTriangle, "Runs its code inside Ruca");
            for capability in &plugin.capabilities {
                row(Icon::Check, &ability(capability));
            }
        });
        if !plugin.settings.is_empty() {
            section(ui, "Settings", None, |ui| {
                for (index, setting) in plugin.settings.iter().enumerate() {
                    if index > 0 {
                        ui.separator();
                    }
                    edits.row(ui, &plugin.key, setting);
                }
            });
        }
        if worker {
            self.log(ui);
        }
        (chosen, back)
    }

    fn header(&self, ui: &mut Ui) -> Chosen {
        let p = theme::palette(ui.ctx());
        let Listed { kind, plugin, .. } = self.listed;
        let mut chosen = Chosen::default();
        ui.horizontal_top(|ui| {
            let tile = egui::vec2(56.0, 56.0);
            let (rect, _) = ui.allocate_exact_size(tile, egui::Sense::hover());
            ui.painter().rect_filled(rect, 14.0, p.secondary);
            let edge = (1.0, p.border);
            ui.painter()
                .rect_stroke(rect, 14.0, edge, egui::StrokeKind::Inside);
            let icon = match kind {
                Kind::Theme => Icon::Palette,
                Kind::Worker => Icon::Plug,
            };
            let picture = egui::Rect::from_center_size(rect.center(), egui::vec2(24.0, 24.0));
            icons::paint(ui.painter(), picture, icon, p.muted_foreground);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                chosen = plugin_controls(ui, self.listed, self.system_on, self.idle, true);
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    let name = plain(&plugin.name);
                    let name = RichText::new(name).size(22.0).strong().color(p.foreground);
                    ui.add(egui::Label::new(name).truncate());
                    let facts = [
                        plain(&plugin.publisher),
                        format!("v{}", plain(&plugin.version)),
                        if self.listed.bundled {
                            "Bundled with Ruca"
                        } else {
                            "Local folder"
                        }
                        .to_owned(),
                    ];
                    let facts: Vec<_> = facts
                        .into_iter()
                        .filter(|fact| !fact.is_empty() && fact != "v")
                        .collect();
                    let facts = RichText::new(facts.join(" · ")).size(13.0);
                    ui.add(egui::Label::new(facts.color(p.muted_foreground)).truncate());
                    Status::of(plugin, self.system_on).show(ui);
                    let description = plain(&plugin.description);
                    if !description.is_empty() {
                        ui.add_space(4.0);
                        ui.add(egui::Label::new(RichText::new(description).size(13.5)).wrap());
                    }
                });
            });
        });
        chosen
    }

    fn alerts(&self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let plugin = &self.listed.plugin;
        if let Some((title, body)) = trouble(plugin) {
            alert(ui, Icon::CircleAlert, p.destructive, title, body);
        } else if let Some(review) = plugin.review {
            let (title, body) = match review {
                Review::New => (
                    "Needs review",
                    "Review what it can access before you enable it.",
                ),
                Review::Changed => (
                    "Needs review",
                    "This plugin changed since you enabled it, so it is off. Review it again.",
                ),
            };
            alert(ui, Icon::AlertTriangle, p.status_warning, title, body);
        } else if !self.system_on {
            let body = "It runs again once plugins are turned on.";
            alert(ui, Icon::Info, p.muted_foreground, "Plugins are off", body);
        } else if let Some(at) = plugin.failed_at.filter(|_| plugin.enabled) {
            let at = clock(at, &jiff::tz::TimeZone::system());
            let body = format!(
                "Its last run failed ({at}). Ruca starts it again the next time it is needed."
            );
            let title = "Stopped after an error";
            alert(ui, Icon::CircleAlert, p.destructive, title, &body);
        }
    }

    fn log(self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let lines = self.log.map(|log| log.lines.as_deref());
        let count = lines
            .flatten()
            .map(|lines| format!("Last {} lines", lines.len()));
        let heading = section(ui, "Logs", count, |ui| {
            let quiet = |ui: &mut Ui, text: &str| {
                ui.label(RichText::new(text).size(12.0).color(p.muted_foreground));
            };
            match lines {
                None => quiet(ui, "Loading logs…"),
                Some(None) => {
                    ui.label(
                        RichText::new("Could not load plugin logs.")
                            .size(12.0)
                            .color(p.destructive),
                    );
                }
                Some(Some([])) => quiet(ui, "No logs yet"),
                Some(Some(lines)) => {
                    let text = lines.join("\n");
                    egui::ScrollArea::both()
                        .id_salt("plugin-log")
                        .max_height(176.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let text = RichText::new(&text).font(theme::mono(11.0));
                            ui.add(egui::Label::new(text).extend().selectable(true));
                        });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if controls::ghost_button(ui, true, "Copy").clicked() {
                            crate::toast::copy(ui.ctx(), text, "logs");
                        }
                    });
                }
            }
        });
        // Once it is there to scroll to.
        if self.log.is_some() && std::mem::take(self.show_log) {
            heading.scroll_to_me(Some(egui::Align::TOP));
        }
    }
}
