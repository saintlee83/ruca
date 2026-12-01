//! Orca's Bots in the sidebar: agents given a role and a folder, each with a home chat and
//! the chats it ran, and the New bot dialog.

use crate::Desktop;
use crate::controls;
use crate::icons::{self, Icon};
use crate::navigation::Navigation;
use crate::tabs::Tab;
use crate::theme::{self, Palette};
use eframe::egui::{self, RichText, Ui};
use ruca_sessions::Uuid;
use ruca_sessions::chat::Provider;
use ruca_sessions::chat::bots::{Bot, Role, Task};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The bots the Automations page keeps for itself, left out of the list.
const AUTOMATIONS: &str = "Automations";

/// Ruca's bot templates, by Orca's categories: name, category, and what the bot does.
const TEMPLATES: [(&str, &str, &str); 4] = [
    (
        "Code reviewer",
        "Coding",
        "Reviews the changes in this folder for correctness risks, missing tests and unclear code, and suggests fixes.",
    ),
    (
        "Release captain",
        "Releases & CI",
        "Keeps releases moving: checks failing CI, unmerged risky changes and missing release notes, and says what blocks a release.",
    ),
    (
        "Issue triager",
        "Support & triage",
        "Reads new issues and reports, reproduces what it can, and sorts them by urgency with a first answer for each.",
    ),
    (
        "Docs writer",
        "Planning & docs",
        "Keeps the documentation in step with the code: finds what changed, drafts the updates, and flags what is out of date.",
    ),
];

/// A bot as the sidebar lists it, with its latest runs.
pub(crate) struct Listed {
    bot: Bot,
    work: Vec<Task>,
}

/// The New bot dialog while it is open.
pub(crate) struct NewBot {
    name: String,
    purpose: String,
    provider: Provider,
    folder: PathBuf,
}

/// What the Bots section asked for.
enum Ask {
    Home(Uuid, PathBuf),
    Chat(PathBuf, Uuid),
    Rename(Uuid, String),
    Hide(Uuid),
}

impl Desktop {
    /// The agents a bot may use: those installed.
    fn bot_providers(&self) -> Vec<Provider> {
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

    /// Orca's Bots section, under the projects.
    pub(crate) fn bots_section(&mut self, ui: &mut Ui, p: &Palette) {
        let stale = self
            .bot_list
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(5));
        if stale {
            let read = self.sessions.chats().and_then(|chats| {
                let mut listed = vec![];
                for bot in chats.bots()? {
                    if bot.role.name == AUTOMATIONS {
                        continue;
                    }
                    let work = chats.work(bot.id, 3)?;
                    listed.push(Listed { bot, work });
                }
                Ok(listed)
            });
            match read {
                Ok(listed) => self.bot_list = Some((Instant::now(), listed)),
                Err(e) => self.error = Some(e.to_string()),
            }
            ui.ctx().request_repaint_after(Duration::from_secs(5));
        }
        let mut asked = None;
        let mut new_bot = false;
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let folded = self.settings.bots_folded;
            let arrow = if folded {
                Icon::ChevronRight
            } else {
                Icon::ChevronDown
            };
            if controls::small_icon_button(
                ui,
                arrow,
                if folded {
                    "Expand bots"
                } else {
                    "Collapse bots"
                },
            )
            .clicked()
            {
                self.settings.bots_folded = !folded;
            }
            ui.label(RichText::new("Bots").size(12.0).color(p.muted_foreground));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                new_bot = controls::small_icon_button(ui, Icon::Plus, "New bot").clicked();
            });
        });
        let hidden = &self.settings.hidden_bots;
        let listed: Vec<&Listed> = self
            .bot_list
            .iter()
            .flat_map(|(_, listed)| listed)
            .filter(|l| !hidden.contains(&l.bot.id.to_string()))
            .collect();
        if !self.settings.bots_folded {
            if listed.is_empty() {
                ui.label(
                    RichText::new("No bots yet.")
                        .size(12.0)
                        .color(p.muted_foreground),
                );
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            for item in listed {
                let bot = &item.bot;
                let renaming = self.renaming_bot.as_mut().filter(|(id, _)| *id == bot.id);
                if let Some((_, name)) = renaming {
                    let field =
                        ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                    field.request_focus();
                    if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        asked = Some(Ask::Rename(bot.id, name.trim().to_owned()));
                    }
                    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        self.renaming_bot = None;
                    }
                    continue;
                }
                let working = item
                    .work
                    .first()
                    .is_some_and(|t| matches!(t.state.as_str(), "running" | "queued"));
                let row = ui
                    .horizontal(|ui| {
                        let (mark, _) =
                            ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                        let agent = format!("{:?}", bot.provider).to_lowercase();
                        icons::paint_agent(ui.painter(), mark, &agent, p.foreground);
                        let name = ui.add(
                            egui::Label::new(RichText::new(&bot.role.name).size(13.0))
                                .sense(egui::Sense::click())
                                .truncate(),
                        );
                        if working {
                            ui.label(RichText::new("Working").size(11.0).color(p.status_warning));
                        }
                        name
                    })
                    .inner
                    .on_hover_text(&bot.role.purpose);
                if row.clicked() {
                    asked = Some(Ask::Home(bot.id, bot.cwd.clone()));
                }
                // Orca's bot menu.
                row.context_menu(|ui| {
                    if ui.button("New chat").clicked() {
                        asked = Some(Ask::Home(bot.id, bot.cwd.clone()));
                        ui.close();
                    }
                    if ui.button("Rename…").clicked() {
                        self.renaming_bot = Some((bot.id, bot.role.name.clone()));
                        ui.close();
                    }
                    if ui.button("Hide from sidebar").clicked() {
                        asked = Some(Ask::Hide(bot.id));
                        ui.close();
                    }
                });
                // The chats it ran, newest first.
                for task in &item.work {
                    ui.horizontal(|ui| {
                        ui.add_space(22.0);
                        let line = format!(
                            "{} · {}",
                            task.title,
                            crate::chat::ago(task.created_ms, now)
                        );
                        let link = ui.add(
                            egui::Label::new(
                                RichText::new(line).size(12.0).color(p.muted_foreground),
                            )
                            .sense(egui::Sense::click())
                            .truncate(),
                        );
                        if link.clicked() {
                            asked = Some(Ask::Chat(bot.cwd.clone(), task.chat));
                        }
                    });
                }
            }
        }
        if new_bot {
            let provider = self
                .bot_providers()
                .first()
                .copied()
                .unwrap_or(Provider::Claude);
            let folder = self.workspace.clone().unwrap_or_default();
            self.new_bot = Some(NewBot {
                name: String::new(),
                purpose: String::new(),
                provider,
                folder,
            });
        }
        match asked {
            Some(Ask::Home(id, folder)) => self.open_bot(id, folder),
            Some(Ask::Chat(folder, chat)) => {
                self.chat_panes
                    .entry(folder.clone())
                    .or_default()
                    .open(chat);
                self.benches
                    .entry(folder.clone())
                    .or_default()
                    .reveal(Tab::Chat);
                self.next = Some(Navigation::Workspace(folder));
            }
            Some(Ask::Rename(id, name)) => {
                self.renaming_bot = None;
                if !name.is_empty() {
                    match self.sessions.chats().and_then(|c| c.rename_bot(id, &name)) {
                        Ok(()) => self.bot_list = None,
                        Err(e) => self.error = Some(e.to_string()),
                    }
                }
            }
            Some(Ask::Hide(id)) => self.settings.hidden_bots.push(id.to_string()),
            None => {}
        }
    }

    /// A bot's home chat: a new conversation with it, in its folder.
    fn open_bot(&mut self, id: Uuid, folder: PathBuf) {
        self.chat_panes
            .entry(folder.clone())
            .or_default()
            .start_with_bot(id);
        self.benches
            .entry(folder.clone())
            .or_default()
            .reveal(Tab::Chat);
        self.page = crate::Page::Workbench;
        self.next = Some(Navigation::Workspace(folder));
    }

    /// Orca's New bot dialog, with Ruca's templates.
    pub(crate) fn new_bot_dialog(&mut self, ctx: &egui::Context) {
        let providers = self.bot_providers();
        let places: Vec<PathBuf> = self
            .listings
            .values()
            .flat_map(|l| l.workspaces.iter().map(|w| w.path.clone()))
            .collect();
        let Some(draft) = &mut self.new_bot else {
            return;
        };
        let p = theme::palette(ctx);
        let (mut create, mut close) = (false, false);
        egui::Modal::new(egui::Id::new("new-bot")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.label(RichText::new("New bot").size(16.0).strong());
            ui.add_space(6.0);
            ui.label(
                RichText::new("Bot templates")
                    .size(12.0)
                    .color(p.muted_foreground),
            );
            ui.horizontal_wrapped(|ui| {
                if ui
                    .selectable_label(
                        draft.name.is_empty() && draft.purpose.is_empty(),
                        "Blank bot",
                    )
                    .clicked()
                {
                    draft.name.clear();
                    draft.purpose.clear();
                }
                for (name, category, purpose) in TEMPLATES {
                    let picked = draft.name == name;
                    if ui
                        .selectable_label(picked, name)
                        .on_hover_text(category)
                        .clicked()
                    {
                        (draft.name, draft.purpose) = (name.to_owned(), purpose.to_owned());
                    }
                }
            });
            ui.add_space(6.0);
            ui.label(RichText::new("Name").size(12.0).color(p.muted_foreground));
            ui.add(
                egui::TextEdit::singleline(&mut draft.name)
                    .hint_text("Add a name")
                    .desired_width(f32::INFINITY),
            );
            ui.label(
                RichText::new("What does it do?")
                    .size(12.0)
                    .color(p.muted_foreground),
            );
            ui.add(
                egui::TextEdit::multiline(&mut draft.purpose)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY),
            );
            egui::Grid::new("new-bot-fields")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Agent");
                    egui::ComboBox::from_id_salt("new-bot-agent")
                        .selected_text(format!("{:?}", draft.provider))
                        .show_ui(ui, |ui| {
                            for provider in &providers {
                                ui.selectable_value(
                                    &mut draft.provider,
                                    *provider,
                                    format!("{provider:?}"),
                                );
                            }
                        });
                    ui.end_row();
                    ui.label("Folder");
                    let shown = draft
                        .folder
                        .file_name()
                        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                    egui::ComboBox::from_id_salt("new-bot-folder")
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            for place in &places {
                                let name = place
                                    .file_name()
                                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                                ui.selectable_value(&mut draft.folder, place.clone(), name)
                                    .on_hover_text(place.display().to_string());
                            }
                        });
                    ui.end_row();
                });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let ready = !draft.name.trim().is_empty()
                    && !draft.purpose.trim().is_empty()
                    && draft.folder.is_dir()
                    && !providers.is_empty();
                create = controls::primary_button(ui, ready, "Create").clicked();
                close = controls::ghost_button(ui, true, "Cancel").clicked();
            });
        });
        if close {
            self.new_bot = None;
            return;
        }
        if create && let Some(draft) = self.new_bot.take() {
            let role = Role {
                name: draft.name.trim().to_owned(),
                purpose: draft.purpose.trim().to_owned(),
                watches: None,
                does: None,
                reports: None,
            };
            let made = self
                .sessions
                .chats()
                .and_then(|c| c.register_bot(&draft.folder, draft.provider, role));
            match made {
                Ok(id) => {
                    self.bot_list = None;
                    self.open_bot(id, draft.folder);
                }
                Err(e) => {
                    self.error = Some(e.to_string());
                    self.new_bot = Some(draft);
                }
            }
        }
    }
}
