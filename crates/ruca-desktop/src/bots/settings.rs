use super::{Ask, Desktop, Icon, controls, preferences::Permission, theme};
use eframe::egui::{self, RichText, Ui};

impl Desktop {
    pub(crate) fn bot_settings(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        self.bot_list.refresh(ui.ctx(), &self.sessions);
        let providers = self.bot_providers();
        let mut action = None;
        let prefs = &mut self.settings.bots;
        controls::switch_row(ui, &mut prefs.enabled, "Show bots");
        ui.weak("Show local bots in the sidebar, Jump and the chat picker. Open conversations and scheduled runs continue independently.");
        controls::switch_row(ui, &mut prefs.above_projects, "Place bots above Projects");
        ui.add_space(12.);
        ui.label(RichText::new("New bots").strong());
        ui.horizontal(|ui| {
            ui.label("Default agent");
            let text = prefs.provider.map_or_else(
                || "Automatic".to_owned(),
                |provider| format!("{provider:?}"),
            );
            egui::ComboBox::from_id_salt("default-bot-agent")
                .selected_text(text)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut prefs.provider, None, "Automatic");
                    for provider in &providers {
                        ui.selectable_value(
                            &mut prefs.provider,
                            Some(*provider),
                            format!("{provider:?}"),
                        );
                    }
                });
        });
        if prefs
            .provider
            .is_some_and(|agent| !providers.contains(&agent))
        {
            ui.colored_label(p.status_warning,"The chosen default agent is unavailable. Choose an installed agent or refresh Agents in Settings.");
        }
        ui.horizontal(|ui| {
            ui.label("New chat permissions");
            egui::ComboBox::from_id_salt("default-bot-permissions")
                .selected_text(prefs.permission.label())
                .width(176.)
                .show_ui(ui, |ui| {
                    for mode in [
                        Permission::Inherit,
                        Permission::Ask,
                        Permission::AcceptEdits,
                        Permission::FullAccess,
                    ] {
                        ui.selectable_value(&mut prefs.permission, mode, mode.label());
                    }
                });
        });
        ui.weak("Applies when you create a bot or start a new bot chat from the sidebar. Existing chats keep their permissions. OpenCode uses its own settings.");
        if prefs.permission == Permission::FullAccess {
            ui.colored_label(
                p.status_warning,
                "Full access lets the bot run commands and edit files without asking.",
            );
        }
        ui.add_space(14.);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Local bots").strong());
            if controls::ghost_button(ui, prefs.enabled, "New bot").clicked() {
                action = Some(Ask::Create(None));
            }
        });
        if let Some(error) = &self.bot_list.error {
            ui.colored_label(p.destructive, error);
            if ui.button("Retry").clicked() {
                self.bot_list.invalidate();
            }
        }
        if self.bot_list.loading() {
            ui.spinner();
        }
        if self.bot_list.rows.is_empty() && !self.bot_list.loading() {
            ui.weak("No bots yet.");
            if prefs.skip_intro && ui.button("Show introduction").clicked() {
                prefs.skip_intro = false;
            }
        }
        let memories = &mut self.bot_list.panel.memories;
        for item in &self.bot_list.rows {
            let bot = &item.bot;
            ui.push_id(bot.id, |ui| {
                ui.separator();
                ui.horizontal(|ui| {
                    let (area, _) =
                        ui.allocate_exact_size(egui::vec2(30., 30.), egui::Sense::hover());
                    self.bot_list
                        .pictures
                        .paint(ui, &self.sessions, bot, area, p.foreground);
                    ui.vertical(|ui| {
                        ui.add(egui::Label::new(RichText::new(&bot.role.name).strong()).truncate());
                        ui.add(
                            egui::Label::new(RichText::new(item.description()).weak()).truncate(),
                        )
                        .on_hover_text(item.description());
                    });
                });
                ui.label(&bot.role.purpose);
                ui.horizontal_wrapped(|ui| {
                    if controls::ghost_button(ui, true, "Edit bot…").clicked() {
                        action = Some(Ask::Edit(bot.id));
                    }
                    if controls::ghost_button(ui, true, "Bot picture…").clicked() {
                        action = Some(Ask::Picture(bot.id));
                    }
                    let memory = memories.entry(bot.id).or_default();
                    let label = if memory.open { "Hide memory" } else { "Memory" };
                    if controls::ghost_button(ui, true, label).clicked() {
                        if memory.open {
                            memory.open = false;
                        } else {
                            memory.show(ui.ctx(), &self.sessions, bot.id);
                        }
                    }
                    let hidden = self.settings.hidden_bots.contains(&bot.id.to_string());
                    if controls::ghost_button(
                        ui,
                        true,
                        if hidden {
                            "Show in sidebar"
                        } else {
                            "Hide from sidebar"
                        },
                    )
                    .clicked()
                    {
                        action = Some(if hidden {
                            Ask::Show(bot.id)
                        } else {
                            Ask::Hide(bot.id)
                        });
                    }
                    if controls::small_icon_button(ui, Icon::FolderOpen, "Show bot folder")
                        .clicked()
                    {
                        crate::sidebar::reveal(&bot.cwd);
                    }
                });
                if let Some(memory) = memories.get_mut(&bot.id).filter(|memory| memory.open) {
                    memory.ui(ui, &self.sessions, bot.id);
                }
            });
        }
        if let Some(action) = action {
            self.bot_action(ui.ctx(), action);
        }
    }
}
