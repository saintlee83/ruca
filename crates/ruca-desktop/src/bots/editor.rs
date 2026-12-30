//! One editor for owner-created bots and revision-checked role changes.
//! Editing never moves the bot to another folder. Another agent is asked about first.
mod agent;
mod catalog;
mod defaults;
mod import;
pub(super) use import::Find;

use super::{
    AUTOMATIONS, BotPlace, Desktop, TEMPLATES, Visit, controls, notifications::Notifications, theme,
};
use crate::{job::Job, reach::glance};
use eframe::egui::{self, RichText, Ui};
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Provider,
        bots::{Bot, Role, agent::Edit, settings::Settings},
    },
};
use std::{io, path::PathBuf, sync::Arc, time::Duration};

pub(crate) struct NewBot {
    catalog: catalog::Catalog,
    /// The bot as it was when its editor opened, and the revision of its role.
    edit: Option<(Bot, String)>,
    pub(super) name: String,
    pub(super) purpose: String,
    watches: String,
    does: String,
    reports: String,
    provider: Provider,
    pub(super) folder: PathBuf,
    settings: Settings,
    notifications: Notifications,
    import: Option<import::Taken>,
    switch: Option<agent::Switch>,
    /// Until the disk of the folder has answered and the bot is there.
    creating: Option<Job<Visit>>,
    /// Goes with the draft: no bot is made after that.
    open: Arc<()>,
    error: Option<String>,
}

fn optional(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

pub(super) fn problem(name: &str) -> Option<&'static str> {
    if name.trim() == AUTOMATIONS {
        Some("Automations is reserved for scheduled work. Choose a different name.")
    } else if name.trim().encode_utf16().count() > 64 || name.chars().any(char::is_control) {
        Some("Use a single line of up to 64 characters for the bot name.")
    } else {
        None
    }
}

fn field(ui: &mut Ui, label: &str, text: &mut String, hint: &str, limit: usize) {
    let caption = ui.label(RichText::new(label).weak().size(12.5));
    ui.add(
        egui::TextEdit::singleline(text)
            .hint_text(hint)
            .char_limit(limit)
            .desired_width(f32::INFINITY),
    )
    .labelled_by(caption.id);
}

impl NewBot {
    pub(crate) fn unsent(&self, places: &mut Vec<String>) {
        let now = self.role();
        let words = |role: &Role| {
            let more = [&role.watches, &role.does, &role.reports].map(Clone::clone);
            (role.purpose.clone(), more.map(Option::unwrap_or_default))
        };
        let (purpose, more) = words(&now);
        let changed = match &self.edit {
            Some((bot, _)) => words(&bot.role) != (purpose, more),
            None => {
                let template = TEMPLATES.iter().any(|(_, _, text)| *text == purpose);
                !purpose.is_empty() && !template || more.iter().any(|text| !text.is_empty())
            }
        };
        if changed {
            places.push(crate::unsent::titled("Bot", &now.name));
        }
    }

    pub(super) fn for_bot(bot: Bot, notifications: Notifications) -> io::Result<Self> {
        Ok(Self {
            edit: Some((bot.clone(), bot.role.revision()?)),
            name: bot.role.name,
            purpose: bot.role.purpose,
            watches: bot.role.watches.unwrap_or_default(),
            does: bot.role.does.unwrap_or_default(),
            reports: bot.role.reports.unwrap_or_default(),
            provider: bot.provider,
            folder: bot.cwd,
            settings: bot.settings,
            notifications,
            catalog: Default::default(),
            import: None,
            switch: None,
            creating: None,
            open: Default::default(),
            error: None,
        })
    }

    fn start_creating(
        &mut self,
        ctx: &egui::Context,
        sessions: &Store,
        catalog: &ruca_workspace::Store,
        place: BotPlace,
    ) {
        let (role, provider, settings) = (self.role(), self.provider, self.settings.clone());
        let (sessions, catalog) = (sessions.clone(), catalog.clone());
        let open = Arc::downgrade(&self.open);
        self.error = None;
        self.creating = Some(Job::start(ctx, move || {
            let (_, workspace) = place.owner(&catalog)?;
            if open.strong_count() == 0 {
                return Err(io::Error::other("The dialog was closed."));
            }
            let chats = sessions.chats()?;
            let id = chats.register_bot_with(&workspace, provider, role, &settings)?;
            Ok(Visit::created(id, chats.bot(id)?.cwd))
        }));
    }

    fn created(&mut self, limit: Duration) -> Option<io::Result<Visit>> {
        let created = self.creating.as_ref()?.settle(limit)?;
        self.creating = None;
        Some(created)
    }

    pub(super) fn edits(&self, bot: Uuid) -> bool {
        self.edit
            .as_ref()
            .is_some_and(|(before, _)| before.id == bot)
    }

    fn role(&self) -> Role {
        Role {
            name: self.name.trim().to_owned(),
            purpose: self.purpose.trim().to_owned(),
            watches: optional(&self.watches),
            does: optional(&self.does),
            reports: optional(&self.reports),
        }
    }

    fn templates(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("Bot templates").size(12.).weak());
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_label(self.name.is_empty() && self.purpose.is_empty(), "Blank bot")
                .clicked()
            {
                self.name.clear();
                self.purpose.clear();
            }
            for (name, category, purpose) in TEMPLATES {
                if ui
                    .selectable_label(self.name == name, name)
                    .on_hover_text(category)
                    .clicked()
                {
                    self.name = name.into();
                    self.purpose = purpose.into();
                }
            }
        });
    }

    fn location(&mut self, ui: &mut Ui, providers: &[Provider], places: &[PathBuf]) {
        ui.label("Agent");
        let before = self.provider;
        // The one it has can be chosen again, also when it is not installed here.
        let own = self.edit.as_ref().map(|(bot, _)| bot.provider);
        egui::ComboBox::from_id_salt("new-bot-agent")
            .selected_text(format!("{:?}", self.provider))
            .show_ui(ui, |ui| {
                let own = own.filter(|own| !providers.contains(own));
                for provider in own.iter().chain(providers) {
                    ui.selectable_value(&mut self.provider, *provider, format!("{provider:?}"));
                }
            })
            .response
            .widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::ComboBox,
                    true,
                    format!("Bot agent · {:?}", self.provider),
                )
            });
        if self.provider != before {
            // Each agent has its own models. A permission mode it knows as well is kept.
            let permission =
                (self.settings.permission.take()).filter(|mode| agent::holds(self.provider, mode));
            self.settings = Settings {
                permission,
                ..Default::default()
            };
        }
        ui.end_row();
        ui.label("Folder");
        let title = |folder: &PathBuf| {
            folder
                .file_name()
                .unwrap_or(folder.as_os_str())
                .to_string_lossy()
                .to_string()
        };
        if self.edit.is_some() {
            ui.label(title(&self.folder))
                .on_hover_text(self.folder.display().to_string());
        } else {
            egui::ComboBox::from_id_salt("new-bot-folder")
                .selected_text(title(&self.folder))
                .width(ui.available_width().min(300.))
                .truncate()
                .show_ui(ui, |ui| {
                    for place in places {
                        ui.selectable_value(&mut self.folder, place.clone(), title(place))
                            .on_hover_text(place.display().to_string());
                    }
                })
                .response
                .on_hover_text(self.folder.display().to_string())
                .widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::ComboBox,
                        true,
                        format!("Bot folder · {}", title(&self.folder)),
                    )
                });
        }
        ui.end_row();
    }

    fn show(
        &mut self,
        ctx: &egui::Context,
        sessions: &Store,
        providers: &[Provider],
        places: &[PathBuf],
    ) -> (bool, bool, bool) {
        let p = theme::palette(ctx);
        let editing = self.edit.is_some();
        let title = match (&self.import, editing) {
            (Some(_), _) => "Import bot",
            (_, true) => "Edit bot",
            _ => "New bot",
        };
        let importing = self.import.as_ref().is_some_and(import::Taken::saving);
        let saving = importing || self.creating.is_some();
        let (mut save, mut delete) = (false, false);
        // Undo stays with the fields of this bot.
        let bot = self.edit.as_ref().map(|(bot, _)| bot.id);
        let modal = egui::Modal::new(egui::Id::new(("new-bot", bot)))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 68.).clamp(286., 510.));
                ui.label(RichText::new(title).size(16.).strong());
                let missing = !editing && !providers.contains(&self.provider);
                let missing_place = !editing && !places.contains(&self.folder);
                egui::ScrollArea::vertical()
                    .id_salt("bot-profile-scroll")
                    .max_height((ctx.screen_rect().height() - 185.).clamp(90., 555.))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if saving {
                            ui.disable();
                        }
                        if let Some(import) = &self.import {
                            import.source(ui);
                        } else if !editing {
                            self.templates(ui);
                            self.online_templates(ui);
                        }
                        field(ui, "Name", &mut self.name, "Add a name", 64);
                        field(
                            ui,
                            "What does it do?",
                            &mut self.purpose,
                            "Describe the role in one sentence",
                            200,
                        );
                        egui::CollapsingHeader::new("Role details")
                            .default_open(editing || self.catalog.shared)
                            .show(ui, |ui| {
                                field(
                                    ui,
                                    "Watches",
                                    &mut self.watches,
                                    "What should it look for?",
                                    300,
                                );
                                field(
                                    ui,
                                    "Does",
                                    &mut self.does,
                                    "What steps should it take?",
                                    500,
                                );
                                field(
                                    ui,
                                    "Reports",
                                    &mut self.reports,
                                    "How should it report results?",
                                    200,
                                );
                            });
                        egui::Grid::new("new-bot-fields")
                            .num_columns(2)
                            .spacing([12., 8.])
                            .show(ui, |ui| {
                                self.location(ui, providers, places);
                                defaults::rows(ui, sessions, self.provider, &mut self.settings);
                            });
                        defaults::notes(ui, self.provider, &self.settings);
                        if self.import.is_none() {
                            self.offer_template(ui);
                        }
                        if editing {
                            egui::CollapsingHeader::new("Notifications")
                                .show(ui, |ui| self.notifications.rows(ui));
                        }
                        if let Some(import) = &mut self.import {
                            import.review(ui, &self.name, &mut self.purpose);
                        }
                    });
                if missing {
                    ui.colored_label(
                        p.status_warning,
                        if providers.is_empty() {
                            "Install a supported chat agent and refresh Agents in Settings."
                        } else {
                            "Choose an installed agent."
                        },
                    );
                }
                if missing_place {
                    ui.weak("Choose an active workspace.");
                }
                if let Some(why) = problem(&self.name) {
                    ui.colored_label(p.destructive, why);
                }
                if let Some(error) = &self.error {
                    ui.colored_label(p.destructive, error);
                }
                let ready = !saving
                    && !missing
                    && !missing_place
                    && !self.name.trim().is_empty()
                    && problem(&self.name).is_none()
                    && !self.purpose.trim().is_empty();
                ui.add_space(7.);
                ui.horizontal(|ui| {
                    save = controls::primary_button(
                        ui,
                        ready,
                        match title {
                            _ if self.creating.is_some() => "Creating…",
                            "Edit bot" => "Save",
                            "Import bot" => "Import",
                            _ => "Create",
                        },
                    )
                    .clicked();
                    if controls::ghost_button(ui, !importing, "Cancel").clicked() {
                        ui.close();
                    }
                    delete = editing && controls::ghost_button(ui, true, "Delete bot…").clicked();
                });
            });
        (save, delete, modal.should_close() && !importing)
    }
}

impl Desktop {
    pub(crate) fn bot_providers(&self) -> Vec<Provider> {
        let mut providers = vec![];
        for agent in &self.installed_agents {
            if let Some(provider) = crate::chat::provider_of(agent.id)
                && !providers.contains(&provider)
            {
                providers.push(provider);
            }
        }
        providers
    }

    pub(super) fn preferred_bot_provider(&self) -> Option<Provider> {
        let providers = self.bot_providers();
        self.settings
            .bots
            .provider
            .or_else(|| {
                self.agent_preferences
                    .default_tui_agent
                    .as_deref()
                    .and_then(crate::chat::provider_of)
                    .filter(|p| providers.contains(p))
            })
            .or_else(|| providers.first().copied())
    }

    fn bot_places(&self) -> Vec<PathBuf> {
        let mut places = self
            .projects
            .iter()
            .flat_map(|project| self.listed(project).0.iter().map(|w| w.path.clone()))
            .collect::<Vec<_>>();
        places.sort();
        places.dedup();
        places
    }

    pub(super) fn create_bot(&mut self, agent: Option<Provider>) {
        let provider = agent
            .or_else(|| self.preferred_bot_provider())
            .unwrap_or(Provider::Claude);
        let folder = self
            .workspace
            .clone()
            .or_else(|| self.bot_places().into_iter().next())
            .unwrap_or_default();
        self.new_bot = Some(NewBot {
            edit: None,
            name: String::new(),
            purpose: String::new(),
            watches: String::new(),
            does: String::new(),
            reports: String::new(),
            provider,
            folder,
            settings: Settings::default(),
            notifications: Notifications::default(),
            catalog: Default::default(),
            import: None,
            switch: None,
            creating: None,
            open: Default::default(),
            error: None,
        });
    }

    pub(crate) fn new_bot_dialog(&mut self, ctx: &egui::Context) {
        ctx.data_mut(|d| d.insert_temp(egui::Id::new(super::ENABLED), self.settings.bots.enabled));
        if let Some(needs) = &mut self.bot_list.needs {
            let bot = needs.bot();
            let listed = self.bot_list.rows.iter().find(|row| row.bot.id == bot);
            let (close, visit) = needs.show(ctx, &self.sessions, listed);
            if close {
                self.bot_list.needs = None;
                self.bot_list.invalidate();
                ctx.request_repaint();
            }
            if let Some(visit) = visit {
                self.request_bot(visit);
            }
            return;
        }
        self.bot_list.pictures.get_mut().dialog(ctx, &self.sessions);
        self.group_dialogs(ctx);
        self.hand_over_dialog(ctx);
        if let Some(history) = &mut self.bot_list.history {
            let (close, visit) = history.show(ctx, &self.sessions);
            if close {
                self.bot_list.history = None;
            }
            if let Some(visit) = visit {
                self.request_bot(visit);
            }
            return;
        }
        self.find_dialog(ctx);
        let Some(mut draft) = self.new_bot.take() else {
            return;
        };
        if let Some(switch) = &mut draft.switch {
            match switch.show(ctx, &self.sessions) {
                agent::Answer::Waiting => self.new_bot = Some(draft),
                agent::Answer::Canceled => {
                    draft.switch = None;
                    self.new_bot = Some(draft);
                }
                agent::Answer::Switched(kept) => self.switched(&draft, kept),
            }
            return;
        }
        let (save, delete, close) = draft.show(
            ctx,
            &self.sessions,
            &self.bot_providers(),
            &self.bot_places(),
        );
        let created = draft.created(Duration::ZERO);
        // One that is there by now is shown, also if the dialog was closed at that moment.
        if close && !matches!(created, Some(Ok(_))) {
            return;
        }
        if delete && let Some(id) = draft.edit.as_ref().map(|(bot, _)| bot.id) {
            // Kept below the question, so that Cancel loses no typed change.
            self.new_bot = Some(draft);
            self.bot_action(ctx, super::Ask::Delete(vec![id]));
            return;
        }
        let imported = draft.import.as_mut().and_then(import::Taken::saved);
        let imported = imported.or(created);
        if !save && imported.is_none() {
            self.new_bot = Some(draft);
            return;
        }
        let result = (|| -> io::Result<Option<Visit>> {
            if let Some(imported) = imported {
                return imported.map(Some);
            }
            if draft.import.is_some() {
                let place = self.bot_place(&draft.folder)?;
                draft.start_import(ctx, &self.sessions, &self.store, place);
                return Ok(None);
            }
            let chats = self.sessions.chats()?;
            let role = draft.role();
            draft.settings.validate(draft.provider)?;
            if let Some((before, revision)) = &draft.edit {
                let edit = Edit {
                    bot: before.id,
                    revision: revision.clone(),
                    agent: before.provider,
                    role,
                    provider: draft.provider,
                    settings: draft.settings.clone(),
                };
                if edit.provider != edit.agent {
                    let permission = self.settings.bots.permission.mode();
                    draft.switch = Some(agent::Switch::ask(
                        ctx,
                        &self.sessions,
                        before.clone(),
                        edit,
                        permission,
                    ));
                    return Ok(None);
                }
                let updated = chats.edit_bot(&edit)?;
                self.settings
                    .bots
                    .set_notifications(before.id, draft.notifications);
                self.rename_home(before, &updated.role.name);
                return Ok(None);
            }
            let place = self.bot_place(&draft.folder)?;
            draft.start_creating(ctx, &self.sessions, &self.store, place);
            draft.created(glance()).transpose()
        })();
        match result {
            Err(error) => {
                draft.error = Some(error.to_string());
                self.new_bot = Some(draft);
            }
            Ok(None)
                if draft.import.is_some() || draft.switch.is_some() || draft.creating.is_some() =>
            {
                draft.error = None;
                self.new_bot = Some(draft);
            }
            Ok(visit) => {
                self.bot_list.invalidate();
                if let Some(visit) = visit {
                    self.settings.bots_folded = false;
                    self.clear_bot_filters();
                    if !self.made_for_hand_over(visit.bot) {
                        self.request_bot(visit);
                    }
                }
                ctx.request_repaint();
            }
        }
    }

    /// After a bot got another agent: its tabs, and what other views read of it before.
    fn switched(&mut self, draft: &NewBot, kept: agent::Kept) {
        let Some((before, _)) = &draft.edit else {
            return;
        };
        self.settings
            .bots
            .set_notifications(before.id, draft.notifications);
        match kept {
            Some((chat, title)) => {
                self.retitle_home(chat, before, &format!("{} · {title}", draft.role().name));
            }
            None => self.rename_home(before, &draft.role().name),
        }
        for room in self.bot_list.rooms.values_mut() {
            room.invalidate();
        }
        self.bot_list.invalidate();
    }
}

#[cfg(test)]
mod tests;
