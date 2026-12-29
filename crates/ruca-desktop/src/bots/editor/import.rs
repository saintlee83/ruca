//! Import a bot from another app or an export folder: choose it, review what comes over, confirm.
//! Its files are only read, and the new bot starts nothing.
mod files;

use super::{BotPlace, Desktop, NewBot, Visit, controls, theme};
use crate::{job::Job, picker, toast};
use eframe::egui::{self, RichText, Ui};
use files::{Files, Found};
use ruca_sessions::{Store, Uuid};
use std::{io, path::PathBuf};

/// Orca's message for a bot whose files are out of reach.
const EXPORT_REQUEST: &str = "I'm moving to another assistant and need a complete copy of your setup. Don't change, pause or delete anything. If you keep your setup in files (persona or soul, memory, user notes, skills, routines), save copies of those files, unchanged, into a folder in my Downloads called <your name>-export, then list what you saved. Write out in full in your reply anything that isn't in a file. Never include passwords, API keys, tokens or cookies.";

/// The first step: a bot found in another app, or a folder.
pub(crate) struct Find {
    id: Uuid,
    looking: Option<Job<Vec<Found>>>,
    found: Vec<Found>,
    reading: Option<Job<Taken>>,
    error: Option<String>,
}

impl Find {
    pub(in crate::bots) fn open(ctx: &egui::Context) -> Self {
        Self::within(ctx, files::roots())
    }

    fn within(ctx: &egui::Context, roots: Vec<(&'static str, PathBuf)>) -> Self {
        Self {
            id: Uuid::new_v4(),
            looking: Some(Job::start(ctx, move || Ok(files::find(&roots)))),
            found: vec![],
            reading: None,
            error: None,
        }
    }

    fn read(
        &mut self,
        ctx: &egui::Context,
        folder: PathBuf,
        app: &'static str,
        name: Option<String>,
    ) {
        self.error = None;
        self.reading = Some(Job::start(ctx, move || {
            let files = files::read(&folder, name.as_deref())?;
            Ok(Taken::new(app, folder, files))
        }));
    }

    /// Whether to close, and the bot whose files were read.
    fn show(&mut self, ctx: &egui::Context) -> (bool, Option<Taken>) {
        if let Some(found) = self.looking.as_ref().and_then(Job::poll) {
            self.looking = None;
            match found {
                Ok(found) => self.found = found,
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        if let Some(read) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            match read {
                Ok(taken) => return (true, Some(taken)),
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        let p = theme::palette(ctx);
        let mut chosen = None;
        let modal = egui::Modal::new(egui::Id::new("find-bot"))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 68.).clamp(286., 440.));
                ui.label(RichText::new("Import bot").size(16.).strong());
                ui.label(
                    "Choose a bot to see what comes over. Its files are only read, and nothing is made until you confirm.",
                );
                ui.add_space(6.);
                ui.add_enabled_ui(self.reading.is_none(), |ui| {
                    if self.looking.is_some() {
                        ui.weak("Looking for bots on this computer…");
                    } else if self.found.is_empty() {
                        ui.weak("No OpenClaw, Hermes or OpenBot bots found on this computer.");
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("found-bots")
                        .max_height((ctx.screen_rect().height() - 300.).clamp(80., 320.))
                        .show(ui, |ui| {
                            for bot in &self.found {
                                if ui
                                    .button(format!("{} · {}", bot.name, bot.app))
                                    .on_hover_text(bot.folder.display().to_string())
                                    .clicked()
                                {
                                    chosen = Some((
                                        bot.folder.clone(),
                                        bot.app,
                                        Some(bot.name.clone()),
                                    ));
                                }
                            }
                        });
                    ui.add_space(6.);
                    let choose = ui.button("Choose export folder…");
                    if let Some(folder) = picker::folder(&choose, self.id, None) {
                        chosen = Some((folder, "an export folder", None));
                    }
                    ui.weak("For a bot in another app, ask it to save its files in a folder first.");
                    if ui.small_button("Copy the message to send it").clicked() {
                        toast::copy(ctx, EXPORT_REQUEST, "the message for your old bot");
                    }
                });
                if self.reading.is_some() {
                    ui.weak("Reading its files…");
                }
                if let Some(error) = &self.error {
                    ui.colored_label(p.destructive, error);
                }
                ui.add_space(7.);
                if controls::ghost_button(ui, true, "Cancel").clicked() {
                    ui.close();
                }
            });
        if let Some((folder, app, name)) = chosen {
            self.read(ctx, folder, app, name);
        }
        (modal.should_close(), None)
    }
}

/// What a bot's files hold for the new bot, shown before it is made.
pub(super) struct Taken {
    /// The new bot's own, so that another try after an error never makes a second one.
    id: Uuid,
    app: &'static str,
    folder: PathBuf,
    files: Files,
    facts: Vec<(usize, String)>,
    over: usize,
    /// The bots already here, by name.
    names: Vec<String>,
    saving: Option<Job<Visit>>,
}

impl Taken {
    fn new(app: &'static str, folder: PathBuf, files: Files) -> Self {
        let (facts, over) = files.facts();
        Self {
            id: Uuid::new_v4(),
            app,
            folder,
            files,
            facts,
            over,
            names: vec![],
            saving: None,
        }
    }

    pub(super) fn saving(&self) -> bool {
        self.saving.is_some()
    }

    pub(super) fn saved(&mut self) -> Option<io::Result<Visit>> {
        let saved = self.saving.as_ref().and_then(Job::poll)?;
        self.saving = None;
        Some(saved)
    }

    pub(super) fn source(&self, ui: &mut Ui) {
        ui.label(format!("From {}", self.app))
            .on_hover_text(self.folder.display().to_string());
        ui.weak(
            "Read what comes over and change or untick what the bot should not know. The old bot stays as it is, and no chat or task starts.",
        );
        ui.add_space(4.);
    }

    pub(super) fn review(&mut self, ui: &mut Ui, name: &str, purpose: &mut String) {
        let p = theme::palette(ui.ctx());
        if self.names.iter().any(|known| known == name.trim()) {
            ui.colored_label(
                p.status_warning,
                "You already have a bot with this name. Importing makes another one.",
            );
        }
        ui.add_space(6.);
        ui.label(RichText::new("Comes over as the bot's memory").strong());
        ui.weak("The bot is given these lines in each new chat. Edit them later in Settings.");
        let mut toggled = None;
        for (at, note) in self.files.notes.iter_mut().enumerate() {
            let facts = self.facts.iter().filter(|(note, _)| *note == at);
            let count = facts.clone().count();
            let label = format!("{} · {count}", note.file);
            if ui.checkbox(&mut note.take, label).changed() {
                toggled = Some(at);
            }
            ui.indent(("import-note", at), |ui| {
                for (_, fact) in facts {
                    ui.label(RichText::new(fact).size(12.));
                }
            });
        }
        if self.over > 0 {
            ui.colored_label(
                p.status_warning,
                format!(
                    "{} more lines do not fit in what a bot is given and are left out. Untick a file to make room.",
                    self.over
                ),
            );
        }
        ui.add_space(6.);
        ui.label(RichText::new("Stays behind").strong());
        ui.weak(
            "Logins, keys and connectors, schedules, abilities, chat history, the picture and model settings.",
        );
        for left in &self.files.left {
            ui.weak(left);
        }
        if let Some(at) = toggled {
            (self.facts, self.over) = self.files.facts();
            // The purpose goes with the file it was read from, unless the user wrote another.
            if self.files.purpose_from == Some(at) {
                if !self.files.notes[at].take && *purpose == self.files.purpose {
                    purpose.clear();
                } else if self.files.notes[at].take && purpose.is_empty() {
                    purpose.clone_from(&self.files.purpose);
                }
            }
        }
    }
}

impl NewBot {
    pub(super) fn start_import(
        &mut self,
        ctx: &egui::Context,
        sessions: &Store,
        catalog: &ruca_workspace::Store,
        place: BotPlace,
    ) {
        let role = self.role();
        let provider = self.provider;
        let settings = self.settings.clone();
        self.error = None;
        let Some(import) = &mut self.import else {
            return;
        };
        let id = import.id;
        let facts: Vec<String> = import.facts.iter().map(|(_, fact)| fact.clone()).collect();
        let (store, catalog) = (sessions.clone(), catalog.clone());
        import.saving = Some(Job::start(ctx, move || {
            let (_, folder) = place.owner(&catalog)?;
            let chats = store.chats()?;
            settings.validate(provider)?;
            chats.import_bot(id, &folder, provider, role, &facts)?;
            chats.set_bot_settings(id, &settings)?;
            Ok(Visit::created(id, chats.bot(id)?.cwd))
        }));
    }
}

impl Desktop {
    pub(super) fn find_dialog(&mut self, ctx: &egui::Context) {
        let Some(find) = &mut self.bot_list.import else {
            return;
        };
        let (close, taken) = find.show(ctx);
        if close {
            self.bot_list.import = None;
        }
        let Some(mut taken) = taken else {
            return;
        };
        self.create_bot(None);
        if let Some(draft) = &mut self.new_bot {
            taken.names = self
                .bot_list
                .rows
                .iter()
                .map(|row| row.bot.role.name.clone())
                .collect();
            draft.name.clone_from(&taken.files.name);
            draft.purpose.clone_from(&taken.files.purpose);
            draft.import = Some(taken);
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests;
