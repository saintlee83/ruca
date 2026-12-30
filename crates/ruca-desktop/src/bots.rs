//! Local bot navigation, chat history and owner settings.
mod cards;
mod catalog;
mod delete;
mod editor;
mod groups;
mod hand_over;
mod history;
mod link;
mod look_around;
mod manage;
mod memory;
mod needs;
mod notifications;
mod order;
mod panel;
mod picture;
mod preferences;
pub(crate) mod request;
mod settings;
mod several;
mod sidebar;
mod skills;
#[cfg(test)]
mod tests;
mod tools;
mod visit;

pub(crate) use catalog::Catalog;
pub(crate) use editor::NewBot;
pub(crate) use picture::Pictures;
pub(crate) use preferences::Preferences;
use visit::BotPlace;
pub(crate) use visit::Visit;

use crate::{
    Desktop, controls,
    icons::{self, Icon},
    theme,
};
use eframe::egui;
use ruca_sessions::{
    Uuid,
    chat::{Provider, bots::Bot},
};
use std::io;

// Work items created without an explicit chat use this same named thread.
const HOME: &str = "home";
const HOME_TITLE: &str = "Home Chat";
const ENABLED: &str = "ruca-bots-enabled";

pub(crate) fn enabled(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp(egui::Id::new(ENABLED)))
        .unwrap_or(true)
}

pub(crate) fn user_bot(bot: &Bot) -> bool {
    !ruca_sessions::chat::schedule::local::workspace_helper(&bot.role)
}

/// The name of the bots that the Automations page keeps for itself.
const AUTOMATIONS: &str = ruca_sessions::chat::schedule::local::WORKSPACE_BOT;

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

enum Ask {
    Create(Option<Provider>),
    Import,
    Group(groups::Ask),
    Visit(Visit),
    Rename(Uuid, String),
    Edit(Uuid),
    Picture(Uuid),
    History(Uuid),
    Automation(Uuid),
    OpenAutomation(Uuid),
    Needs(Uuid, egui::Pos2),
    Pause(Vec<Uuid>, bool),
    /// Marks what they finished as read, or their last chat as unread.
    Read(Vec<Uuid>, bool),
    Mute(Vec<Uuid>, bool),
    /// The bot's Home beside its chat, where its suggestions are listed.
    Suggestions(Uuid),
    /// Something a suggestion of this bot rests on.
    Link(Uuid, String),
    Hide(Uuid),
    Show(Uuid),
    Delete(Vec<Uuid>),
    Settings,
}

impl Desktop {
    /// A tidy-up spends tokens, so its agent ends with the page that shows it.
    pub(crate) fn stop_hidden_tidy_ups(&mut self) {
        let shown = self.page == crate::Page::Settings
            && self.settings_pane == crate::settings::Pane::Bots
            && self.settings_project.is_none();
        if !shown {
            self.bot_list.panel.stop_tidying();
        }
    }

    pub(crate) fn finish_tidy_ups(&mut self) {
        self.bot_list.panel.stop_tidying();
        self.bot_list.nightly = Default::default();
        memory::tidy::finish();
    }

    fn clear_bot_filters(&mut self) {
        self.bot_list.search = None;
        self.settings.bots.show = catalog::Show::All;
        self.settings.bots.workspace_only = false;
    }

    fn rename_home(&mut self, prior: &Bot, next: &str) {
        let Some(chat) = self
            .bot_list
            .rows
            .iter()
            .find(|row| row.bot.id == prior.id)
            .and_then(|row| {
                row.entries
                    .iter()
                    .find(|entry| entry.kind == "thread" && entry.title == HOME)
            })
        else {
            return;
        };
        let chat = chat.session_id;
        self.retitle_home(chat, prior, &format!("{next} · {HOME_TITLE}"));
    }

    /// Gives the tab of a bot's Home Chat another title, unless the owner gave it one.
    fn retitle_home(&mut self, chat: Uuid, prior: &Bot, title: &str) {
        let key = crate::tabs::Tab::Conversation(chat, String::new()).key();
        let old = format!("{} · {HOME_TITLE}", prior.role.name);
        for tabs in self.benches.values_mut() {
            if let Some(stored) = tabs.titles.get_mut(&key)
                && *stored == old
            {
                title.clone_into(stored);
            }
        }
    }

    fn bot_action(&mut self, ctx: &egui::Context, action: Ask) {
        let result = (|| -> io::Result<()> {
            match action {
                Ask::Create(provider) => self.create_bot(provider),
                Ask::Import => self.bot_list.import = Some(editor::Find::open(ctx)),
                Ask::Group(ask) => self.group_action(ctx, ask),
                Ask::Visit(visit) => self.request_bot(visit),
                Ask::Settings => self.open_settings(ctx, Some(crate::settings::Pane::Bots)),
                Ask::Rename(id, name) => {
                    if name.is_empty() {
                        self.renaming_bot = None;
                        return Ok(());
                    }
                    if let Some(reason) = editor::problem(&name) {
                        return Err(io::Error::other(reason));
                    }
                    let chats = self.sessions.chats()?;
                    let bot = chats.bot(id)?;
                    chats.rename_bot(id, &name)?;
                    self.rename_home(&bot, &name);
                    if let Some(row) = self.bot_list.rows.iter_mut().find(|row| row.bot.id == id) {
                        row.bot.role.name = name;
                        row.fold();
                    }
                    self.bot_list.invalidate();
                    self.renaming_bot = None;
                }
                Ask::Edit(id) => {
                    self.new_bot = Some(NewBot::for_bot(
                        self.sessions.chats()?.bot(id)?,
                        self.settings.bots.notifications(id),
                    )?)
                }
                Ask::Picture(id) => self.bot_list.pictures.get_mut().edit(
                    ctx,
                    &self.sessions,
                    &self.sessions.chats()?.bot(id)?,
                ),
                Ask::Automation(id) => self.automation_for_bot(id),
                Ask::OpenAutomation(id) => self.open_automation(id),
                Ask::History(id) => {
                    self.bot_list.history = Some(history::History::open(
                        &self.sessions.chats()?.bot(id)?,
                        ctx,
                        &self.sessions,
                    ))
                }
                Ask::Needs(id, at) => {
                    let bot = self.sessions.chats()?.bot(id)?;
                    self.bot_list.needs = Some(needs::Needs::open(
                        id,
                        bot.role.name,
                        at,
                        ctx,
                        &self.sessions,
                    ));
                }
                Ask::Pause(bots, paused) => {
                    self.change_bots(ctx, several::Change::Pause(paused), bots);
                }
                Ask::Read(bots, read) => {
                    self.change_bots(ctx, several::Change::Read(read), bots);
                }
                Ask::Mute(bots, muted) => {
                    let prefs = &mut self.settings.bots;
                    for id in bots {
                        let mut set = prefs.notifications(id);
                        set.muted = muted;
                        prefs.set_notifications(id, set);
                    }
                }
                Ask::Suggestions(id) => self.show_suggestions(id)?,
                Ask::Link(id, link) => self.open_suggestion_link(ctx, id, link)?,
                Ask::Hide(id) => {
                    let id = id.to_string();
                    if !self.settings.hidden_bots.contains(&id) {
                        self.settings.hidden_bots.push(id);
                    }
                }
                Ask::Delete(bots) => {
                    let named = |id| {
                        let row = self.bot_list.rows.iter().find(|row| row.bot.id == id);
                        Ok(match row {
                            Some(row) => (id, row.bot.role.name.clone()),
                            None => (id, self.sessions.chats()?.bot(id)?.role.name),
                        })
                    };
                    let bots = bots.into_iter().map(named).collect::<io::Result<_>>()?;
                    self.bot_list.deleting =
                        Some(delete::Deleting::bots(ctx, &self.sessions, bots));
                }
                Ask::Show(id) => self
                    .settings
                    .hidden_bots
                    .retain(|current| *current != id.to_string()),
            }
            Ok(())
        })();
        if let Err(error) = result {
            self.error = Some(error.to_string());
        }
        ctx.request_repaint();
    }
}
