//! Orca's Adds section of a plugin's page: what the plugin contributes, with a way to try
//! each thing while the plugin is on, and what Ruca has no use for named as such.

use super::*;
use ruca_plugins::Action;

/// A command started from the page, until it reports.
pub(super) struct Run {
    pub plugin: String,
    pub command: String,
    title: String,
    /// A preview of what it returned.
    job: Job<String>,
}

impl Run {
    pub fn start(
        ctx: &egui::Context,
        store: &Store,
        plugin: String,
        (command, title): (String, String),
    ) -> Self {
        let store = store.clone();
        let action = Action::Run {
            plugin: plugin.clone(),
            command: command.clone(),
            args: "null".to_owned(),
        };
        Self {
            plugin,
            command,
            title,
            // The library refuses a worker that is off or was never approved.
            job: Job::start(ctx, move || {
                Ok(preview(&ruca_plugins::run(&store, action)?["value"]))
            }),
        }
    }

    /// Whether it ended, after saying so; a failure's words are given back.
    pub fn poll(&self, ctx: &egui::Context) -> Option<Result<(), String>> {
        let title = plain(&self.title);
        Some(match self.job.poll()? {
            Ok(result) => {
                let detail = if result.is_empty() {
                    "See Logs below"
                } else {
                    &result
                };
                let card = crate::toast::Card::default();
                let stays = crate::toast::STAYS;
                let title = format!("Ran {title}");
                crate::toast::card(ctx, "plugin-ran", title, detail, None, card, stays);
                Ok(())
            }
            Err(e) => Err(format!("{title} failed: {}", plain(&e.to_string()))),
        })
    }
}

/// The start of a command's result: its text, or its JSON.
fn preview(value: &Value) -> String {
    let text = match value {
        Value::Null => return String::new(),
        Value::String(text) => plain(text),
        other => plain(&other.to_string()),
    };
    match text.char_indices().nth(200) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text,
    }
}

/// What a kind of contribution is called.
fn kind_label(kind: &str) -> String {
    match kind {
        "themes" => "App theme",
        "terminalThemes" => "Terminal theme",
        "iconThemes" => "File icon theme",
        "fonts" => "Font",
        "syntaxes" => "Syntax highlighting",
        "languagePacks" => "Interface language",
        "panels" => "Sidebar panel",
        "customEditors" => "Editor",
        "newFiles" => "New file in the + menu",
        "statusBarItems" => "Status bar item",
        "vmRecipes" => "Machine recipe",
        "mcpServers" => "MCP server",
        "commands" => "Command",
        "events" => "Event",
        "keybindings" => "Keyboard shortcut",
        "hooks" => "Hook",
        "settings" => "Setting",
        "skills" => "Agent skill",
        other => return plain(other),
    }
    .to_owned()
}

const UNSUPPORTED: &str = "Not supported in Ruca";

/// A row: its icon, title and detail, and what `action` draws at its right.
fn row(ui: &mut Ui, icon: Icon, title: &str, detail: &str, action: impl FnOnce(&mut Ui)) {
    let p = theme::palette(ui.ctx());
    ui.horizontal(|ui| {
        ui.set_min_height(34.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            action(ui);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(icons::widget(icon, 14.0, p.muted_foreground));
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(egui::Label::new(RichText::new(title).size(13.0)).truncate());
                    let detail = RichText::new(detail).size(12.0).color(p.muted_foreground);
                    ui.add(egui::Label::new(detail).truncate());
                });
            });
        });
    });
}

/// A row's button; `name` tells it apart from the other rows' for assistive technology.
fn button(ui: &mut Ui, enabled: bool, text: &str, name: &str) -> bool {
    let button = ui.add_enabled(enabled, egui::Button::new(text).small());
    button.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, name));
    button.clicked()
}

/// What the section needs beside the plugin.
pub(super) struct Now<'a> {
    /// The app theme chosen for a dark and for a light app.
    pub dark_theme: &'a str,
    pub light_theme: &'a str,
    pub running: Option<&'a Run>,
}

/// The section, with its choices put in `chosen`; nothing for a plugin that adds nothing.
pub(super) fn show(ui: &mut Ui, listed: &Listed, live: bool, now: &Now, chosen: &mut Chosen) {
    let Listed { plugin, themes, .. } = listed;
    let total =
        themes.len() + plugin.commands.len() + plugin.events.len() + plugin.unsupported.len();
    if total == 0 {
        return;
    }
    page::section(ui, "Adds to Ruca", Some(total.to_string()), |ui| {
        for theme in themes {
            let title = plain(&theme.title);
            let (mode, slot) = if theme.dark {
                ("Dark", now.dark_theme)
            } else {
                ("Light", now.light_theme)
            };
            let detail = format!("App theme · {mode}");
            row(ui, Icon::Palette, &title, &detail, |ui| {
                if !live {
                    return;
                }
                let mode = mode.to_lowercase();
                if slot == theme.key {
                    ui.weak(format!("Your {mode} theme"));
                    return;
                }
                let text = if theme.dark == ui.visuals().dark_mode {
                    "Use now".to_owned()
                } else {
                    format!("Use for {mode}")
                };
                if button(ui, true, &text, &format!("{text}: {title}")) {
                    chosen.theme = Some(theme.clone());
                }
            });
        }
        for (id, title) in &plugin.commands {
            let title = plain(title);
            row(ui, Icon::Terminal, &title, "Command", |ui| {
                let running = now
                    .running
                    .is_some_and(|run| run.plugin == plugin.key && run.command == *id);
                let text = if running { "Running…" } else { "Run" };
                if live && button(ui, now.running.is_none(), text, &format!("{text} {title}")) {
                    chosen.run = Some((id.clone(), title.clone()));
                }
            });
        }
        for event in &plugin.events {
            // The only one Ruca delivers, and only its command line does.
            let (title, detail) = if event == "workspace.created" {
                (
                    "When the ruca command creates a workspace".to_owned(),
                    format!("Background code runs · {event}"),
                )
            } else {
                (plain(event), format!("Event · {UNSUPPORTED}"))
            };
            row(ui, Icon::Play, &title, &detail, |_| {});
        }
        for (kind, names) in &plugin.unsupported {
            let names: Vec<_> = names.iter().map(|name| plain(name)).collect();
            let detail = if names.is_empty() {
                UNSUPPORTED.to_owned()
            } else {
                format!("{UNSUPPORTED} · {}", names.join(", "))
            };
            row(ui, Icon::Info, &kind_label(kind), &detail, |_| {});
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_is_previewed_as_short_plain_text() {
        assert_eq!(preview(&Value::Null), "");
        assert_eq!(preview(&" a\n\u{202e}b ".into()), "a b");
        assert_eq!(preview(&serde_json::json!({"n":1})), r#"{"n":1}"#);
        let long = preview(&"é".repeat(300).into());
        assert_eq!(long.chars().count(), 201);
    }
}
