//! The question before a bot or a group is deleted, and what its end leaves to close.
use super::{Desktop, controls, theme};
use crate::{chat::room::Replies, job::Job, tabs::Tab};
use eframe::egui::{self, RichText};
use ruca_sessions::{
    Store, Uuid,
    chat::{
        bots::{self, Bot},
        groups::management as groups,
    },
};

#[cfg(test)]
mod tests;

#[derive(Clone)]
enum Contents {
    Bot(bots::delete::Contents),
    Group(groups::Contents),
}

pub(super) struct Deleting {
    id: Uuid,
    group: bool,
    name: String,
    review: Option<Job<Contents>>,
    /// What is deleted when the owner agrees, and nothing else.
    shown: Option<Contents>,
    /// The chats that had no message and are gone.
    delete: Option<Job<Vec<Uuid>>>,
    error: Option<String>,
}

fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn list(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

impl Contents {
    fn goes(&self) -> String {
        match self {
            Self::Bot(bot) => {
                let mut parts = vec!["its settings".to_owned()];
                for (n, one, many) in [
                    (bot.items, "item", "items"),
                    (bot.memories, "memory", "memories"),
                    (bot.skills, "skill", "skills"),
                    (bot.automations, "automation", "automations"),
                    (bot.queued, "unsent message", "unsent messages"),
                ] {
                    if n > 0 {
                        parts.push(count(n, one, many));
                    }
                }
                let mut text = format!("This deletes {}.", list(&parts));
                if bot.groups > 0 {
                    text += &format!(" It also leaves {}.", count(bot.groups, "group", "groups"));
                }
                text
            }
            Self::Group(group) => format!(
                "This deletes {} with {}.",
                count(group.threads, "thread", "threads"),
                count(group.messages, "message", "messages")
            ),
        }
    }

    fn stays(&self) -> String {
        let (always, whose, chats) = match self {
            Self::Bot(bot) => ("The files in its folder are not touched.", "Its", bot.chats),
            Self::Group(group) => ("Its bots are not deleted.", "Their", group.chats),
        };
        match chats {
            0 => always.to_owned(),
            1 => format!("{always} {whose} 1 chat stays as an ordinary chat."),
            _ => format!("{always} {whose} {chats} chats stay as ordinary chats."),
        }
    }
}

impl Deleting {
    pub(super) fn bot(ctx: &egui::Context, sessions: &Store, bot: &Bot) -> Self {
        Self::open(ctx, sessions, bot.id, false, &bot.role.name)
    }

    pub(super) fn group(ctx: &egui::Context, sessions: &Store, id: Uuid, name: &str) -> Self {
        Self::open(ctx, sessions, id, true, name)
    }

    fn open(ctx: &egui::Context, sessions: &Store, id: Uuid, group: bool, name: &str) -> Self {
        let mut deleting = Self {
            id,
            group,
            name: name.to_owned(),
            review: None,
            shown: None,
            delete: None,
            error: None,
        };
        deleting.look(ctx, sessions);
        deleting
    }

    fn look(&mut self, ctx: &egui::Context, sessions: &Store) {
        let (store, id, group) = (sessions.clone(), self.id, self.group);
        self.shown = None;
        self.review = Some(Job::start(ctx, move || {
            let chats = store.chats()?;
            Ok(if group {
                Contents::Group(chats.review_group_deletion(id)?)
            } else {
                Contents::Bot(chats.review_bot_deletion(id)?)
            })
        }));
    }

    fn start(&mut self, ctx: &egui::Context, sessions: &Store) {
        let Some(shown) = self.shown.clone() else {
            return;
        };
        let (store, id) = (sessions.clone(), self.id);
        self.error = None;
        self.delete = Some(Job::start(ctx, move || {
            let chats = store.chats()?;
            match shown {
                Contents::Bot(shown) => chats.delete_bot(id, &shown),
                Contents::Group(shown) => chats.delete_group(id, &shown),
            }
        }));
    }

    /// Whether to delete, and whether to close.
    fn show(&self, ctx: &egui::Context) -> (bool, bool) {
        let p = theme::palette(ctx);
        let busy = self.delete.is_some();
        let mut delete = false;
        let modal = egui::Modal::new(egui::Id::new("delete-bot-or-group"))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(360.);
                ui.label(
                    RichText::new(format!("Delete {}?", self.name))
                        .size(16.)
                        .strong(),
                );
                if let Some(shown) = &self.shown {
                    ui.label(shown.goes());
                    ui.weak(shown.stays());
                } else if self.review.is_some() {
                    ui.spinner();
                }
                if let Some(error) = &self.error {
                    ui.colored_label(p.destructive, error);
                }
                ui.add_space(8.);
                ui.horizontal(|ui| {
                    let label = match (busy, self.group) {
                        (true, _) => "Deleting…",
                        (_, true) => "Delete group",
                        (_, false) => "Delete bot",
                    };
                    let ready = self.shown.is_some() && !busy;
                    delete = controls::destructive_button(ui, ready, label).clicked();
                    if controls::ghost_button(ui, !busy, "Cancel").clicked() {
                        ui.close();
                    }
                });
            });
        (delete, !busy && modal.should_close())
    }
}

impl Desktop {
    pub(crate) fn delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(deleting) = &mut self.bot_list.deleting else {
            return;
        };
        if let Some(found) = deleting.review.as_ref().and_then(Job::poll) {
            deleting.review = None;
            match found {
                Ok(contents) => deleting.shown = Some(contents),
                Err(error) => deleting.error = Some(error.to_string()),
            }
        }
        if let Some(done) = deleting.delete.as_ref().and_then(Job::poll) {
            deleting.delete = None;
            match done {
                Ok(gone) => {
                    let (id, group) = (deleting.id, deleting.group);
                    self.bot_list.deleting = None;
                    self.deleted(id, group, &gone);
                    return;
                }
                Err(error) => {
                    deleting.error = Some(error.to_string());
                    // The question shows what there is now before it can be agreed to again.
                    deleting.look(ctx, &self.sessions);
                }
            }
        }
        let (delete, close) = deleting.show(ctx);
        if delete {
            deleting.start(ctx, &self.sessions);
        } else if close {
            self.bot_list.deleting = None;
        }
    }

    fn deleted(&mut self, id: Uuid, group: bool, gone: &[Uuid]) {
        for tabs in self.benches.values_mut() {
            tabs.retain(|tab| match tab {
                Tab::Room(of, ..) => *of != id,
                Tab::Conversation(chat, _) => !gone.contains(chat),
                _ => true,
            });
        }
        for chat in gone {
            self.conversations.remove(chat);
        }
        let replies = &mut self.settings.bots.group_replies;
        if group {
            self.bot_list.rooms.retain(|_, room| room.group() != id);
            replies.remove(&id);
        } else {
            replies.retain(|_, reply| *reply != Replies::Bot(id));
            for room in self.bot_list.rooms.values_mut() {
                room.invalidate();
            }
            self.settings.bots.order.retain(|bot| *bot != id);
            self.settings.bots.notifications.remove(&id);
            let key = id.to_string();
            self.settings.hidden_bots.retain(|bot| *bot != key);
            self.bot_list.panel.forget(id);
            self.bot_list.rows.retain(|row| row.bot.id != id);
            self.renaming_bot.take_if(|(bot, _)| *bot == id);
            self.new_bot.take_if(|draft| draft.edits(id));
        }
        self.bot_list.invalidate();
    }
}
