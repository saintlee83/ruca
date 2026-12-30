//! The skills only this bot has, under the bot in Settings: folders that are copied into Ruca's
//! profile, so that the bot's turns start with them beside those its agent has already.
use super::{controls, theme};
use crate::{
    job::Job,
    picker,
    sidebar::{REVEAL, reveal},
    skills::{Listing, described, inside},
};
use eframe::egui::{self, Context, RichText, Ui, WidgetInfo, WidgetType};
use ruca_sessions::{
    Store,
    chat::{
        Chats, Provider,
        bots::{Bot, own_skills::supported},
    },
};
use ruca_workspace::skill_copy;
use std::{
    io,
    path::{Path, PathBuf},
};

mod projects;
#[cfg(test)]
mod tests;

/// A folder as it was read. Exactly this is saved.
struct Picked {
    folder: String,
    name: String,
    description: Option<String>,
    contents: skill_copy::Contents,
}

#[derive(Default)]
pub(super) struct Skills {
    pub open: bool,
    projects: projects::Links,
    reading: Option<Job<Listing>>,
    read: Option<Listing>,
    looking: Option<Job<Picked>>,
    /// Waits for a yes.
    picked: Option<Picked>,
    /// The name and folder of the one to remove.
    removing: Option<(String, PathBuf)>,
    saving: Option<Job<()>>,
    error: Option<String>,
}

fn folder_name(folder: &Path) -> io::Result<&str> {
    let name = folder.file_name().and_then(|name| name.to_str());
    name.ok_or_else(|| io::Error::other("The folder's name cannot be read."))
}

fn look(folder: &Path) -> io::Result<Picked> {
    let contents = skill_copy::read(folder)?;
    let (name, description) = described(folder, contents.doc())?;
    Ok(Picked {
        folder: folder_name(folder)?.to_owned(),
        name,
        description,
        contents,
    })
}

fn description(ui: &mut Ui, text: Option<&str>) {
    let text = text.unwrap_or("No description, so the agent may not know when to use it.");
    ui.add(egui::Label::new(RichText::new(text).weak()).wrap());
}

impl Skills {
    pub(super) fn show(&mut self, ctx: &Context, sessions: &Store, bot: &Bot) {
        self.open = true;
        self.load(ctx, sessions, bot);
    }

    fn load(&mut self, ctx: &Context, sessions: &Store, bot: &Bot) {
        let (store, id) = (sessions.clone(), bot.id);
        self.reading = Some(Job::start(ctx, move || {
            Ok(inside(&store.chats()?.bot_skills_folder(id)))
        }));
    }

    fn look(&mut self, ctx: &Context, folder: PathBuf) {
        self.error = None;
        self.looking = Some(Job::start(ctx, move || look(&folder)));
    }

    fn write(
        &mut self,
        ctx: &Context,
        sessions: &Store,
        change: impl FnOnce(&Chats) -> io::Result<()> + Send + 'static,
    ) {
        let store = sessions.clone();
        self.error = None;
        self.saving = Some(Job::start(ctx, move || change(&store.chats()?)));
    }

    fn poll(&mut self, ctx: &Context, sessions: &Store, bot: &Bot) {
        if let Some(result) = self.looking.as_ref().and_then(Job::poll) {
            self.looking = None;
            match result {
                Ok(picked) => self.picked = Some(picked),
                Err(error) => self.error = Some(format!("Couldn’t add this folder. {error}")),
            }
        }
        if let Some(result) = self.saving.as_ref().and_then(Job::poll) {
            self.saving = None;
            self.removing = None;
            self.error = result.err().map(|error| error.to_string());
            self.load(ctx, sessions, bot);
        }
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            match result {
                Ok(read) => self.read = Some(read),
                Err(error) => self.error = Some(format!("Couldn’t read these skills. {error}")),
            }
        }
    }

    pub(super) fn ui(&mut self, ui: &mut Ui, sessions: &Store, bot: &Bot) {
        self.poll(ui.ctx(), sessions, bot);
        let name = &bot.role.name;
        ui.weak(format!(
            "Only {name} gets these, in addition to your own skills."
        ));
        let usable = supported(bot.provider);
        if bot.provider == Provider::Codex {
            ui.weak("Codex loads these in a dedicated app-server for each turn. If it can’t load the skill folder with the selected permissions, the message stays unsent.");
        }
        if bot.provider == Provider::Gemini {
            ui.weak("Gemini can use a skill’s instructions when you review and insert them into a message. Scheduled runs get no skills.");
        } else if !usable {
            ui.weak(format!(
                "{:?} cannot be given skills for one bot. {name} starts without them.",
                bot.provider
            ));
        } else if bot.provider != Provider::OpenCode {
            ui.weak("The bot asks you only while it answers a message you wrote to it. Without Full access its other work may be refused a skill’s scripts.");
        }
        if let Some(error) = &self.error {
            ui.colored_label(theme::palette(ui.ctx()).destructive, error);
            if self.read.is_none() && self.reading.is_none() && ui.button("Retry").clicked() {
                self.error = None;
                self.load(ui.ctx(), sessions, bot);
            }
        }
        if usable {
            self.projects.ui(ui, sessions, bot, self.saving.is_none());
        }
        let Some(read) = &self.read else {
            if self.reading.is_some() {
                crate::motion::spinner(ui);
            }
            return;
        };
        for unread in &read.unread {
            ui.weak(format!("Couldn’t read {unread}"));
        }
        if read.skills.is_empty() {
            ui.weak("No skills of its own yet.");
        }
        let free = self.saving.is_none() && self.looking.is_none();
        for skill in &read.skills {
            let folder = skill.file.parent().unwrap_or(&skill.file);
            ui.push_id(folder, |ui| {
                ui.separator();
                ui.label(RichText::new(&skill.name).strong());
                description(ui, skill.description.as_deref());
                ui.horizontal(|ui| {
                    for (label, enabled) in [(REVEAL, true), ("Remove…", free)] {
                        let button = controls::ghost_button(ui, enabled, label);
                        button.widget_info(|| {
                            let label = format!("{label} {}", skill.name);
                            WidgetInfo::labeled(WidgetType::Button, enabled, label)
                        });
                        if !button.clicked() {
                            continue;
                        }
                        if label == REVEAL {
                            reveal(ui.ctx(), folder);
                        } else {
                            self.error = None;
                            self.removing = Some((skill.name.clone(), folder.to_owned()));
                        }
                    }
                });
            });
        }
        if usable {
            let add = controls::ghost_button(ui, free, "Add skill from a folder…");
            if let Some(folder) = picker::folder(&add, ("bot-skill", bot.id), None) {
                self.look(ui.ctx(), folder);
            }
            if self.looking.is_some() {
                crate::motion::spinner(ui);
            }
        }
        self.adding(ui.ctx(), sessions, bot);
        self.question(ui.ctx(), sessions, bot);
    }

    fn adding(&mut self, ctx: &Context, sessions: &Store, bot: &Bot) {
        let Some(picked) = &self.picked else {
            return;
        };
        let listed = self.read.iter().flat_map(|read| &read.skills);
        // Some agents would use only one of two with the same name.
        let taken = listed
            .map(|skill| skill.name.to_lowercase())
            .any(|name| name == picked.name.to_lowercase());
        let bot_name = &bot.role.name;
        let mut add = false;
        let modal = egui::Modal::new(egui::Id::new("add-bot-skill"))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 380.);
                let title = format!("Add {} to {bot_name}?", picked.name);
                ui.label(RichText::new(title).size(16.).strong());
                controls::dialog_body(ui, 130., |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(200.)
                        .show(ui, |ui| description(ui, picked.description.as_deref()));
                    ui.label(match picked.contents.files() {
                        1 => "Ruca copies its 1 file.".to_owned(),
                        n => format!("Ruca copies its {n} files."),
                    });
                    ui.label(format!("A skill can contain scripts that {bot_name}’s agent runs on this computer, so add only one you trust."));
                    if taken {
                        ui.weak(format!(
                            "{bot_name} already has a skill named {}. Remove that one first.",
                            picked.name
                        ));
                    }
                });
                ui.add_space(8.);
                ui.horizontal(|ui| {
                    add = controls::primary_button(ui, !taken, "Add skill").clicked();
                    if controls::ghost_button(ui, true, "Cancel").clicked() {
                        ui.close();
                    }
                });
            });
        if add && let Some(picked) = self.picked.take() {
            let id = bot.id;
            self.write(ctx, sessions, move |chats| {
                chats.add_bot_skill(id, &picked.folder, &picked.contents)
            });
        } else if modal.should_close() {
            self.picked = None;
        }
    }

    fn question(&mut self, ctx: &Context, sessions: &Store, bot: &Bot) {
        let Some((name, folder)) = self.removing.clone() else {
            return;
        };
        let busy = self.saving.is_some();
        let mut remove = false;
        let modal = egui::Modal::new(egui::Id::new("remove-bot-skill"))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 360.);
                let title = format!("Remove {name}?");
                ui.label(RichText::new(title).size(16.).strong());
                ui.label(format!(
                    "{} can no longer use {name}, and Ruca’s copy of it is deleted. The folder you added it from is not touched.",
                    bot.role.name
                ));
                ui.add_space(8.);
                ui.horizontal(|ui| {
                    remove = controls::destructive_button(ui, !busy, "Remove").clicked();
                    if controls::ghost_button(ui, !busy, "Cancel").clicked() {
                        ui.close();
                    }
                });
            });
        if remove {
            let id = bot.id;
            self.write(ctx, sessions, move |chats| {
                chats.remove_bot_skill(id, folder_name(&folder)?)
            });
        } else if !busy && modal.should_close() {
            self.removing = None;
        }
    }
}
