//! Shows the bot or the chat a `ruca://` link names. It creates, starts and sends nothing.
use super::{HOME, Visit, user_bot};
use crate::{Desktop, Page, chat::Chat, job::Job, links::Link, navigation::Navigation, tabs::Tab};
use eframe::egui;
use ruca_sessions::{Store, Uuid};
use std::{io, path::PathBuf};

const MISSING: &str = "That conversation isn't open on this computer.";

fn find(sessions: &Store, bot: Uuid, chat: Option<Uuid>) -> io::Result<Visit> {
    let missing = || io::Error::other(MISSING);
    let chats = sessions.chats()?;
    let bot = match chats.bot(bot) {
        Ok(bot) if user_bot(&bot) => bot,
        Ok(_) => return Err(missing()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(missing()),
        Err(e) => return Err(e),
    };
    let mut found = None;
    chats.visit_bot_activity(bot.id, |entry, _| {
        if chat.map_or(entry.kind == "thread" && entry.title == HOME, |chat| {
            entry.session_id == chat
        }) {
            found = Some(Visit::existing(bot.id, &bot.cwd, &entry));
        }
    })?;
    let mut visit = found.ok_or_else(|| match chat {
        Some(_) => missing(),
        None => io::Error::other(
            "This bot has no Home Chat yet. Open the bot from the sidebar to start one.",
        ),
    })?;
    visit.linked = true;
    Ok(visit)
}

impl Desktop {
    pub(crate) fn open_bot_link(&mut self, ctx: &egui::Context, link: Link) {
        if ctx.cumulative_frame_nr() == 0 {
            // The link started Ruca, and must not set the last run's queues going.
            self.hold_queues(&[]);
        }
        // An Enter meant for the web page must not send a draft.
        ctx.memory_mut(|m| m.stop_text_input());
        if let Link::Plugin(key) = &link {
            if !self.asking() {
                self.open_settings(ctx, Some(crate::settings::Pane::Plugins));
                self.plugins.request_install(key.clone());
            }
            return;
        }
        if let Link::Connector(connector) = link {
            if !self.asking() {
                self.open_settings(ctx, Some(crate::settings::Pane::Integrations));
                self.settings_target = Some((
                    match connector {
                        crate::links::Connector::GitHub => "GitHub",
                        crate::links::Connector::Linear => "Linear",
                    }
                    .to_owned(),
                    None,
                ));
                self.integrations.returned();
            }
            return;
        }
        if let Link::Access { bot, request } = link {
            self.review_bot_request(ctx, bot, request);
            return;
        }
        if let Link::BotTemplate(data) = &link {
            self.open_bot_template(data);
            return;
        }
        if let Link::SharedSkill(data) = &link {
            self.review_shared_skill(data);
            return;
        }
        if let Link::Notification(id) = link {
            self.follow_notification(ctx, id);
            return;
        }
        let Link::Bot { bot, chat } = link else {
            self.error =
                Some("Ruca can't open this link. Check its address and open it again.".into());
            return;
        };
        if !self.settings.bots.enabled {
            self.error =
                Some("Bots are off. Turn them on in Settings, then open the link again.".into());
            return;
        }
        let sessions = self.sessions.clone();
        self.file_launched = Some(Job::start(ctx, move || {
            find(&sessions, bot, chat)
                .map(|visit| crate::open_files::Ready::Navigate(Box::new(Navigation::Bot(visit))))
        }));
    }

    /// The chats on screen, where each sends its queued messages. The workspace's own chat
    /// has no number here.
    pub(super) fn chats_on_screen(&self) -> Vec<(PathBuf, Option<Uuid>)> {
        let Some(workspace) = &self.workspace else {
            return vec![];
        };
        let Some(tabs) = self.benches.get(workspace) else {
            return vec![];
        };
        if self.page != Page::Workbench || self.activity_view {
            return vec![];
        }
        let (one, two) = tabs.group_fronts().unwrap_or((tabs.front, tabs.front));
        [Some(one), Some(two), tabs.beside()]
            .into_iter()
            .flatten()
            .filter_map(|at| match tabs.list.get(at)? {
                Tab::Conversation(id, _) => Some((workspace.clone(), Some(*id))),
                Tab::Chat => Some((workspace.clone(), None)),
                _ => None,
            })
            .collect()
    }

    /// Leaves it to the user to send what is queued in the chats that came on screen since
    /// `before`.
    pub(super) fn hold_queues(&mut self, before: &[(PathBuf, Option<Uuid>)]) {
        for chat in self.chats_on_screen() {
            if before.contains(&chat) {
                continue;
            }
            match chat {
                (_, Some(id)) => self
                    .conversations
                    .entry(id)
                    .or_insert_with(|| Chat::of(id))
                    .hold_queue(),
                (workspace, None) => self.chat_panes.entry(workspace).or_default().hold_queue(),
            }
        }
    }
}

#[cfg(test)]
mod tests;
