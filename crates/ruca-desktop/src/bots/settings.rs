use super::{Ask, Desktop, Icon, controls, preferences::Permission, theme};
use crate::settings::{card, group, group_with, quiet, row};
use eframe::egui::{self, RichText, Ui};

impl Desktop {
    /// A sign-in must stay visible to its owner while the provider runs.
    pub(crate) fn follow_bot_sign_ins(&mut self, ctx: &egui::Context) {
        let visible = self.page == crate::Page::Settings
            && self.settings_pane == crate::settings::Pane::Bots
            && self.settings_project.is_none()
            && !ctx.input(|i| i.viewport().close_requested());
        let list = &mut self.bot_list;
        for (id, tools) in &mut list.panel.tools {
            if tools.sign_in_active()
                && (!visible || !tools.open || !list.rows.iter().any(|row| row.bot.id == *id))
            {
                tools.hide_sign_in(ctx);
            }
        }
    }

    /// Cancel all attempts first, then share one deadline across the window.
    pub(crate) fn finish_bot_sign_ins(&mut self) {
        let tools = &mut self.bot_list.panel.tools;
        for view in tools.values_mut() {
            view.stop_sign_in();
        }
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        for view in tools.values_mut() {
            view.settle_sign_in(until);
        }
    }

    pub(crate) fn bot_settings(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        self.bot_list.refresh(ui.ctx(), &self.sessions);
        let providers = self.bot_providers();
        let agent = self.commit_agent();
        let mut action = None;
        let prefs = &mut self.settings.bots;
        ui.add_space(10.0);
        card(ui, "bots", |ui| {
            controls::switch_row(ui, &mut prefs.enabled, "Show bots");
            quiet(
                ui,
                "Show local bots in the sidebar, Jump and the chat picker. Open conversations and scheduled runs continue independently.",
            );
            controls::switch_row(ui, &mut prefs.above_projects, "Place bots above Projects");
        });
        group(ui, "New bots", |ui| {
            row(ui, "Default agent", "", |ui| {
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
            row(ui, "New chat permissions", "", |ui| {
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
            quiet(
                ui,
                "Applies when you create a bot or start a new bot chat from the sidebar. Existing chats keep their permissions. OpenCode uses its own settings.",
            );
            if prefs.permission == Permission::FullAccess {
                ui.colored_label(
                    p.status_warning,
                    "Full access lets the bot run commands and edit files without asking.",
                );
            }
        });
        let enabled = prefs.enabled;
        let new = |ui: &mut Ui| controls::ghost_button(ui, enabled, "New bot").clicked();
        let create = group_with(ui, "Local bots", new, |ui| {
            if let Some(error) = &self.bot_list.error {
                ui.colored_label(p.destructive, error);
                if ui.button("Retry").clicked() {
                    self.bot_list.invalidate();
                }
            }
            if self.bot_list.loading() {
                crate::motion::spinner(ui);
            }
            if self.bot_list.rows.is_empty() && !self.bot_list.loading() {
                quiet(ui, "No bots yet.");
                if prefs.skip_intro && ui.button("Show introduction").clicked() {
                    prefs.skip_intro = false;
                }
            }
            let panel = &mut self.bot_list.panel;
            let (memories, tools) = (&mut panel.memories, &mut panel.tools);
            let skills = &mut panel.skills;
            for item in &self.bot_list.rows {
                let bot = &item.bot;
                ui.push_id(bot.id, |ui| {
                    controls::rule(ui);
                    ui.horizontal(|ui| {
                        let (area, _) =
                            ui.allocate_exact_size(egui::vec2(30., 30.), egui::Sense::hover());
                        self.bot_list.pictures.get_mut().paint(
                            ui,
                            &self.sessions,
                            bot,
                            area,
                            p.foreground,
                        );
                        ui.vertical(|ui| {
                            ui.add(
                                egui::Label::new(RichText::new(&bot.role.name).strong()).truncate(),
                            );
                            ui.add(
                                egui::Label::new(RichText::new(item.description()).weak())
                                    .truncate(),
                            )
                            .on_hover_text(item.description());
                        });
                    });
                    ui.label(&bot.role.purpose);
                    if bot.paused {
                        ui.weak("Paused. Nothing runs for you until you turn it back on.");
                    }
                    ui.horizontal_wrapped(|ui| {
                        if controls::ghost_button(ui, true, "Edit bot…").clicked() {
                            action = Some(Ask::Edit(bot.id));
                        }
                        let (_, label) = super::sidebar::pause_item(bot.paused);
                        if controls::ghost_button(ui, true, label).clicked() {
                            action = Some(Ask::Pause(vec![bot.id], !bot.paused));
                        }
                        if controls::ghost_button(ui, true, "Bot picture…").clicked() {
                            action = Some(Ask::Picture(bot.id));
                        }
                        let memory = memories.entry(bot.id).or_default();
                        let label = if memory.open { "Hide memory" } else { "Memory" };
                        if controls::ghost_button(ui, true, label).clicked() {
                            if memory.open {
                                memory.open = false;
                                memory.leave();
                            } else {
                                memory.show(ui.ctx(), &self.sessions, bot.id);
                            }
                        }
                        let tools = tools.entry(bot.id).or_default();
                        let label = if tools.open { "Hide tools" } else { "Tools" };
                        if controls::ghost_button(ui, true, label).clicked() {
                            if tools.open {
                                tools.open = false;
                                tools.hide_sign_in(ui.ctx());
                            } else {
                                tools.show(ui.ctx(), &self.sessions, bot);
                            }
                        }
                        let skills = skills.entry(bot.id).or_default();
                        let label = if skills.open { "Hide skills" } else { "Skills" };
                        if controls::ghost_button(ui, true, label).clicked() {
                            if skills.open {
                                skills.open = false;
                            } else {
                                skills.show(ui.ctx(), &self.sessions, bot);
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
                        if controls::ghost_button(ui, true, "Delete bot…").clicked() {
                            action = Some(Ask::Delete(vec![bot.id]));
                        }
                        if controls::small_icon_button(ui, Icon::FolderOpen, "Show bot folder")
                            .clicked()
                        {
                            crate::sidebar::reveal(ui.ctx(), &bot.cwd);
                        }
                    });
                    if let Some(memory) = memories.get_mut(&bot.id).filter(|memory| memory.open) {
                        memory.ui(ui, &self.sessions, bot.id, agent.as_ref());
                    }
                    if let Some(tools) = tools.get_mut(&bot.id).filter(|tools| tools.open) {
                        tools.ui(ui, &self.sessions, bot);
                    }
                    if let Some(skills) = skills.get_mut(&bot.id).filter(|skills| skills.open) {
                        skills.ui(ui, &self.sessions, bot);
                    }
                });
            }
        });
        if create {
            action = Some(Ask::Create(None));
        }
        if let Some(action) = action {
            self.bot_action(ui.ctx(), action);
        }
    }
}
