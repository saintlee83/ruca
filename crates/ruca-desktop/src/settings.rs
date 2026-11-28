//! The settings tab.

use crate::Desktop;
use crate::controls;
use crate::theme;
use crate::updates::Updates;
use eframe::egui::{self, Frame, RichText, Ui};

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(16.0);
    ui.label(RichText::new(title).size(15.0));
    ui.add_space(2.0);
}

impl Desktop {
    pub(crate) fn settings_page(&mut self, ui: &mut Ui) {
        egui::ScrollArea::vertical()
            .id_salt("settings")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::new().inner_margin(24).show(ui, |ui| {
                    controls::column(ui, 720.0, |ui| {
                        ui.heading("Settings");
                        self.appearance_settings(ui);
                        section(ui, "Terminal");
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Font size").size(14.0));
                            ui.add(
                                egui::Slider::new(
                                    &mut self.settings.terminal_font_size,
                                    9.0..=24.0,
                                )
                                .step_by(1.0),
                            );
                        });
                        section(ui, "Editor");
                        ui.checkbox(
                            &mut self.settings.autosave,
                            "Save files a second after the last edit",
                        );
                        ui.checkbox(&mut self.settings.word_wrap, "Wrap long lines");
                        self.agent_settings(ui);
                        section(ui, "Quick commands");
                        ui.label(
                            RichText::new("Commands a terminal pane runs from its bar.")
                                .size(12.5)
                                .weak(),
                        );
                        let commands = &mut self.settings.quick_commands;
                        let mut remove = None;
                        for (index, command) in commands.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(command)
                                        .font(egui::TextStyle::Monospace)
                                        .desired_width(420.0),
                                );
                                if controls::ghost_button(ui, true, "Remove").clicked() {
                                    remove = Some(index);
                                }
                            });
                        }
                        if let Some(index) = remove {
                            commands.remove(index);
                        }
                        if ui.button("Add command").clicked() {
                            commands.push(String::new());
                        }
                        section(ui, "Keyboard shortcuts");
                        egui::Grid::new("shortcuts")
                            .num_columns(2)
                            .spacing([32.0, 6.0])
                            .show(ui, |ui| {
                                for (command, keys) in crate::shortcuts::listed() {
                                    ui.label(RichText::new(command.title()).size(13.5));
                                    let mut keys = ui.ctx().format_shortcut(&keys);
                                    if matches!(command, crate::shortcuts::Command::SelectTab(_)) {
                                        keys += " to 9";
                                    }
                                    ui.label(RichText::new(keys).monospace().weak());
                                    ui.end_row();
                                }
                                // Bound where they apply, so a terminal keeps the same keys.
                                for (title, keys) in [
                                    ("Save file", (egui::Modifiers::COMMAND, egui::Key::S)),
                                    (
                                        "Preview Markdown",
                                        (
                                            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                                            egui::Key::V,
                                        ),
                                    ),
                                    (
                                        "Send chat message",
                                        (egui::Modifiers::COMMAND, egui::Key::Enter),
                                    ),
                                    (
                                        "Next change in a diff",
                                        (egui::Modifiers::NONE, egui::Key::F7),
                                    ),
                                    (
                                        "Previous change in a diff",
                                        (egui::Modifiers::SHIFT, egui::Key::F7),
                                    ),
                                ] {
                                    ui.label(RichText::new(title).size(13.5));
                                    let keys = egui::KeyboardShortcut::new(keys.0, keys.1);
                                    ui.label(
                                        RichText::new(ui.ctx().format_shortcut(&keys))
                                            .monospace()
                                            .weak(),
                                    );
                                    ui.end_row();
                                }
                            });
                        section(ui, "Activity");
                        // Read now and then: the page is redrawn far more often than this
                        // changes.
                        let fresh = |(at, _): &(std::time::Instant, _)| at.elapsed().as_secs() < 5;
                        if !self.stats.as_ref().is_some_and(fresh) {
                            let read =
                                ruca_workspace::activity_stats::summary(self.store.profile_dir());
                            self.stats =
                                Some((std::time::Instant::now(), read.unwrap_or_default()));
                        }
                        if let Some((_, stats)) = &self.stats {
                            let minutes = stats.total_agent_time_ms / 60_000;
                            let rows = [
                                ("Agents started", stats.total_agents_spawned.to_string()),
                                (
                                    "Time agents ran",
                                    format!("{} h {} min", minutes / 60, minutes % 60),
                                ),
                                (
                                    "Pull requests opened from the CLI",
                                    stats.total_prs_created.to_string(),
                                ),
                            ];
                            egui::Grid::new("activity")
                                .num_columns(2)
                                .spacing([32.0, 6.0])
                                .show(ui, |ui| {
                                    for (title, value) in rows {
                                        ui.label(RichText::new(title).size(13.5));
                                        ui.label(RichText::new(value).monospace().weak());
                                        ui.end_row();
                                    }
                                });
                        }
                        if Updates::configured() {
                            section(ui, "Updates");
                            if ui.button("Check for updates…").clicked() {
                                self.updates.open(ui.ctx());
                            }
                        }
                    });
                });
            });
    }

    /// Which installed agents the menus offer, and which one a new worktree starts with.
    fn agent_settings(&mut self, ui: &mut Ui) {
        section(ui, "Agents");
        if self.installed_agents.is_empty() {
            ui.label(RichText::new("No agent program was found on the PATH.").weak());
            return;
        }
        // The default to set, or an agent to show or hide.
        let mut default = None;
        let mut shown = None;
        let preferences = &self.agent_preferences;
        egui::Grid::new("agents")
            .num_columns(3)
            .spacing([32.0, 6.0])
            .show(ui, |ui| {
                for agent in &self.installed_agents {
                    let offered = !preferences.disabled_tui_agents.contains(agent.id);
                    let leads = preferences.default_tui_agent.as_deref() == Some(agent.id);
                    ui.label(RichText::new(agent.id).size(13.5))
                        .on_hover_text(agent.executable.display().to_string());
                    let mut offer = offered;
                    let label = format!("Offer {}", agent.id);
                    if ui
                        .checkbox(&mut offer, "In menus")
                        .on_hover_text(label)
                        .changed()
                    {
                        shown = Some((agent.id, offer));
                    }
                    let radio = egui::RadioButton::new(leads, "Default");
                    if ui.add_enabled(offered, radio).clicked() {
                        default = Some(if leads { "auto" } else { agent.id });
                    }
                    ui.end_row();
                }
            });
        let (enable, disable) = match shown {
            Some((id, true)) => (vec![id.to_owned()], vec![]),
            Some((id, false)) => (vec![], vec![id.to_owned()]),
            None => (vec![], vec![]),
        };
        if default.is_none() && shown.is_none() {
            return;
        }
        let known = ruca_terminal::agents::supported;
        match self
            .store
            .update_agent_preferences(default, &enable, &disable, known)
        {
            Ok(saved) => {
                self.agents = crate::offered(&self.installed_agents, &saved);
                self.agent_preferences = saved;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn appearance_settings(&mut self, ui: &mut Ui) {
        section(ui, "Appearance");
        let selected = self.appearance.as_ref().and_then(|a| a.selected.clone());
        let themes: Vec<(String, String)> = self
            .appearance
            .iter()
            .flat_map(|a| &a.packs)
            .flat_map(|(pack, data)| {
                data.themes
                    .iter()
                    .map(move |(id, theme)| (format!("{pack}/{id}"), theme.title.clone()))
            })
            .collect();
        let current = themes
            .iter()
            .find(|(key, _)| Some(key) == selected.as_ref())
            .map_or("System default", |(_, title)| title.as_str());
        let mut selection = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Theme").size(14.0));
            egui::ComboBox::from_id_salt("theme")
                .selected_text(current)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(selected.is_none(), "System default")
                        .clicked()
                    {
                        selection = Some(None);
                    }
                    for (key, title) in &themes {
                        if ui
                            .selectable_label(selected.as_ref() == Some(key), title)
                            .clicked()
                        {
                            selection = Some(Some(key.clone()));
                        }
                    }
                });
        });
        if let Some(choice) = selection {
            match self.store.select_theme(choice.as_deref()) {
                Ok(data) => {
                    theme::apply(ui.ctx(), data.selected_theme());
                    self.appearance = Some(data);
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if ui.button("Install theme pack…").clicked()
            && let Some(dir) = rfd::FileDialog::new().pick_folder()
        {
            match self.store.install_theme_pack(&dir) {
                // Cleared so the next frame reads the catalog with the new pack.
                Ok(_) => self.appearance = None,
                Err(e) => self.error = Some(e.to_string()),
            }
        }
    }
}
