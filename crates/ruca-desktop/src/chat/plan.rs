//! Orca's Plan mode: whether the composer's next message is planned first, and the plans shown.
use super::{Chat, FileAction, Provider, Store, appearance, egui, message};
use std::path::Path;

#[derive(Default)]
pub(super) struct Plan {
    /// Of the open conversation. None if it has no Plan mode.
    pub chat: Option<bool>,
    /// Of the conversation the next message starts.
    pub new_chat: bool,
}

/// How a plan is drawn: as the replies are.
pub(super) struct Text<'a> {
    pub cache: &'a mut egui_commonmark::CommonMarkCache,
    pub action: &'a mut Option<FileAction>,
    pub leading: f32,
    pub cwd: &'a Path,
    pub previews: bool,
}

impl Text<'_> {
    pub fn show(&mut self, ui: &mut egui::Ui, id: impl std::hash::Hash, text: &str) {
        let p = appearance::palette(ui);
        let message = message::Message::new(id, self.leading, p, self.cwd, self.previews);
        message.show(ui, self.cache, text);
        if let Some(action) = message.file() {
            *self.action = Some(action);
        }
    }
}

impl Chat {
    /// Whether the composer is in Plan mode. None where there is none.
    pub(super) fn plan_mode(&self, agent: Provider) -> Option<bool> {
        match self.current {
            Some(_) => self.plan.chat,
            None => (agent == Provider::Claude && self.bot.is_none()).then_some(self.plan.new_chat),
        }
    }

    /// Sets it for the next message in every window. False, with the reason shown, if it failed.
    pub(super) fn set_plan_mode(&mut self, sessions: &Store, on: bool) -> bool {
        let stored = sessions.chats().and_then(|chats| match self.current {
            Some(chat) => chats.set_plan_mode(chat, on),
            None if self.bot.is_some() => Err(std::io::Error::other("This chat has no Plan mode")),
            // A draft that is kept keeps its mode.
            None => match self.recovery.scope() {
                Some(draft) => chats.set_draft_plan_mode(&draft, on),
                None => Ok(()),
            },
        });
        match stored {
            Ok(()) if self.current.is_some() => self.plan.chat = Some(on),
            Ok(()) => self.plan.new_chat = on,
            Err(e) => {
                self.error = Some(e.to_string());
                return false;
            }
        }
        true
    }

    /// A new chat's draft came back with the mode it was written in.
    pub(super) fn restore_plan_mode(&mut self, sessions: &Store) {
        if self.current.is_none()
            && let Some(draft) = self.recovery.scope()
        {
            match sessions.chats().and_then(|c| c.draft_plan_mode(&draft)) {
                Ok(plan) => self.plan.new_chat |= plan,
                Err(e) => self.error = Some(e.to_string()),
            }
        }
    }
}

#[cfg(test)]
mod tests;
