//! A user-created chat has its own composer before the first successful send.
//! The workspace's legacy Chat tab remains a switchable history view.
use super::{Chat, Provider, Uuid, available};
use crate::{
    Desktop,
    activity::ThreadKey,
    tabs::{Tab, Tabs},
};
use ruca_terminal::agents::Agent;
use std::path::PathBuf;

pub(crate) enum Open {
    New,
    Conversation(Uuid, String),
    Fork(Uuid, String),
}

impl Chat {
    pub(crate) fn draft_title(&self) -> String {
        if let Some(bot) = self.bots.iter().find(|bot| Some(bot.id) == self.bot) {
            return format!("{} Chat", bot.role.name);
        }
        if self.providers.as_ref().is_some_and(Vec::is_empty) {
            return "New chat".to_owned();
        }
        format!("{:?} Chat", self.provider)
    }

    pub(crate) fn tab_agent(&self) -> Option<&'static str> {
        let provider = match self.current {
            Some(id) => self.list.iter().find(|c| c.id == id)?.provider,
            None if self.bot.is_some() => {
                self.bots.iter().find(|b| Some(b.id) == self.bot)?.provider
            }
            None if self.providers.as_ref().is_some_and(Vec::is_empty) => return None,
            None => self.provider,
        };
        Some(match provider {
            Provider::Codex => "codex",
            Provider::Claude => "claude",
            Provider::Gemini => "gemini",
            Provider::OpenCode => "opencode",
            Provider::Copilot => "copilot",
            Provider::Unsupported => return None,
        })
    }

    pub(crate) fn take_open_tab(&mut self) -> Option<Open> {
        self.open_tab.take()
    }
}

impl Tabs {
    pub(crate) fn chat_draft(&mut self, id: Uuid, installed: &[Agent]) -> &mut Chat {
        let focus_composer = matches!(self.front(), Some(Tab::Draft(front)) if *front == id);
        let chat = self.chat_drafts.entry(id).or_insert_with(|| Chat {
            // The first load must not select the workspace's most recent conversation.
            loaded: true,
            pinned: true,
            focus_composer,
            providers: Some(available(
                &installed.iter().map(|agent| agent.id).collect::<Vec<_>>(),
            )),
            ..Chat::default()
        });
        chat.focus_composer &= focus_composer;
        chat
    }

    /// The new chats whose tab is open.
    pub(crate) fn new_chats(&self) -> impl Iterator<Item = &Chat> {
        let ids = self.list.iter().filter_map(|tab| match tab {
            Tab::Draft(id) => Some(id),
            _ => None,
        });
        ids.filter_map(|id| self.chat_drafts.get(id))
    }

    fn promote_draft(&mut self, draft: Uuid, id: Uuid, title: String) -> bool {
        let conversation = Tab::Conversation(id, title);
        let Some(index) = self.index_of(&Tab::Draft(draft).key()) else {
            return self.closed.replace_draft(draft, conversation);
        };
        let key = conversation.key();
        if self.replace_tab(index, conversation).is_none() {
            // History may have opened this session between creation and the send receipt.
            // Keep that pane and any text already entered there, without a second owner.
            let active = self.front == index;
            self.close(index);
            if active && let Some(existing) = self.index_of(&key) {
                self.focus(existing);
            }
        }
        true
    }
}

impl Desktop {
    /// Opens what the chat in tab `index` asked for. A fork goes beside it and gets the keyboard.
    pub(crate) fn open_from_chat(&mut self, workspace: PathBuf, index: usize, open: Open) {
        let tabs = self.benches.entry(workspace).or_default();
        match open {
            Open::New => tabs.reveal(Tab::new_chat()),
            Open::Conversation(id, title) => tabs.reveal(Tab::Conversation(id, title)),
            Open::Fork(id, title) => {
                let second = tabs.in_group(index);
                tabs.insert_in_group(Tab::Conversation(id, title), second, Some(index));
                let chat = self.conversations.entry(id);
                chat.or_insert_with(|| Chat::of(id)).focus_composer = true;
                // Its last reply is no news, also if Ruca's window is not in front by now.
                self.mark_items(&[ThreadKey::Chat(id)], true);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn open_chat_draft(&mut self, workspace: PathBuf) -> &mut Chat {
        let second = self
            .benches
            .get(&workspace)
            .is_some_and(|tabs| tabs.in_group(tabs.front));
        self.open_chat_draft_in_group(workspace, second)
    }

    pub(crate) fn open_chat_draft_in_group(
        &mut self,
        workspace: PathBuf,
        second: bool,
    ) -> &mut Chat {
        let id = Uuid::new_v4();
        let tabs = self.benches.entry(workspace).or_default();
        tabs.insert_in_group(Tab::Draft(id), second, None);
        tabs.chat_draft(id, &self.installed_agents)
    }

    /// A send can finish after switching groups or workspaces, moving the tab, or closing it.
    /// Keep the same pane on success and keep the draft untouched on failure.
    pub(crate) fn finish_chat_drafts(&mut self, ctx: &eframe::egui::Context) {
        let frame = ctx.cumulative_frame_nr();
        for chat in self
            .chat_panes
            .values_mut()
            .chain(self.conversations.values_mut())
        {
            chat.pictures.release_hidden(frame);
            chat.documents.release_hidden(frame);
        }
        for (id, chat) in &mut self.conversations {
            let mut tabs = self.benches.values().flat_map(|tabs| &tabs.list);
            if !tabs.any(|tab| matches!(tab, Tab::Conversation(open, _) if open == id)) {
                chat.release_closed(frame);
            }
        }
        for (workspace, chat) in &mut self.chat_panes {
            let mut tabs = self
                .benches
                .get(workspace)
                .into_iter()
                .flat_map(|t| &t.list);
            if !tabs.any(|tab| matches!(tab, Tab::Chat)) {
                chat.release_closed(frame);
            }
        }
        for room in self.bot_list.rooms.values_mut() {
            room.release_hidden(frame);
        }
        for tabs in self.benches.values_mut() {
            let ready: Vec<_> = tabs
                .chat_drafts
                .iter_mut()
                .filter_map(|(&id, chat)| {
                    chat.documents.release_hidden(frame);
                    chat.poll_send(ctx);
                    Some((id, chat.current?))
                })
                .collect();
            for (draft, id) in ready {
                let chat = tabs.chat_drafts.remove(&draft).unwrap();
                let title = chat.title().unwrap_or_else(|| chat.draft_title());
                if tabs.promote_draft(draft, id, title) {
                    self.conversations.entry(id).or_insert(chat);
                    // The tab strip for this frame was drawn before the receipt was processed.
                    ctx.request_repaint();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
