//! Which news of one bot raises a notification: Orca's three switches and its mute. They only
//! take away from what Settings › Notifications allows, and leave unread marks and the bot's
//! status alone.
use super::Preferences;
use crate::controls;
use eframe::egui::{Label, RichText, Ui};
use ruca_sessions::{Store, Uuid};
use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Notifications {
    /// Orca's Mute Notifications, which leaves the three switches as they are.
    pub(super) muted: bool,
    needs_permission: bool,
    task_complete: bool,
    could_not_finish: bool,
}

impl Default for Notifications {
    fn default() -> Self {
        Self {
            muted: false,
            needs_permission: true,
            task_complete: true,
            could_not_finish: true,
        }
    }
}

impl Notifications {
    pub(super) fn rows(&mut self, ui: &mut Ui) {
        for (on, title, about) in [
            (
                &mut self.muted,
                "Mute notifications",
                "None of the news below notifies while this is on.",
            ),
            (
                &mut self.needs_permission,
                "Needs permission",
                "When the bot needs your approval or has a question.",
            ),
            (
                &mut self.task_complete,
                "Task complete",
                "When a chat, automation or group answer finishes.",
            ),
            (
                &mut self.could_not_finish,
                "Couldn’t finish",
                "When a chat, automation or group answer fails.",
            ),
        ] {
            controls::switch_row(ui, on, title);
            ui.add(Label::new(RichText::new(about).weak().size(12.)).wrap());
        }
    }
}

impl Preferences {
    pub(super) fn notifications(&self, bot: Uuid) -> Notifications {
        self.notifications.get(&bot).copied().unwrap_or_default()
    }

    pub(super) fn set_notifications(&mut self, bot: Uuid, set: Notifications) {
        if set == Notifications::default() {
            self.notifications.remove(&bot);
        } else {
            self.notifications.insert(bot, set);
        }
    }

    /// Whether the bot of this chat, if it has one, lets a turn that came to `state` notify.
    pub(crate) fn notifies(&self, sessions: &Store, chat: Uuid, state: &str) -> bool {
        if self.notifications.is_empty() {
            return true;
        }
        let bot = sessions
            .chats()
            .and_then(|chats| chats.bot_behind_chat(chat))
            .ok()
            .flatten();
        bot.is_none_or(|bot| {
            let set = self.notifications(bot);
            let wanted = match state {
                "asking" => set.needs_permission,
                "failed" => set.could_not_finish,
                _ => set.task_complete,
            };
            wanted && !set.muted
        })
    }
}
