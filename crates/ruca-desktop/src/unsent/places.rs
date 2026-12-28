//! Everything else in the window that the user wrote and that is in no file: each page says where
//! it has some. What is kept, blank or still as Ruca filled it in is none.

use super::titled;
use crate::{
    Desktop, Form,
    chat::Chat,
    sidebar::Prompt,
    tabs::{Tab, Tabs},
};
use std::path::Path;

pub(crate) fn written(text: &str) -> bool {
    !text.trim().is_empty()
}

fn folder(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

fn chat(chat: &Chat, folder: &str, places: &mut Vec<String>) {
    let name = chat.title().unwrap_or_else(|| folder.to_owned());
    if chat.loses_words() {
        places.push(titled("Message in a chat", &name));
    }
    if chat.loses_answer() {
        places.push(titled("Answer to an agent", &name));
    }
}

impl Desktop {
    /// Whether a message box holds something that the store of the drafts does not have.
    pub(super) fn boxes_lose(&self) -> bool {
        let mut new = self.benches.values().flat_map(Tabs::new_chats);
        let mut chats = self.chat_panes.values().chain(self.conversations.values());
        chats.any(Chat::loses_words)
            || new.any(Chat::loses_words)
            || self.bot_list.rooms.values().any(|room| room.loses_words())
    }

    pub(super) fn unsent_here(&self, places: &mut Vec<String>) {
        for (path, pane) in &self.chat_panes {
            chat(pane, &folder(path), places);
        }
        for pane in self.conversations.values() {
            chat(pane, "", places);
        }
        for (path, tabs) in &self.benches {
            for pane in tabs.new_chats() {
                chat(pane, &folder(path), places);
            }
            for tab in &tabs.list {
                let Tab::Terminal(split) = tab else { continue };
                for terminal in split.leaves() {
                    if terminal.unsent_message() {
                        places.push(titled("Message to a terminal’s agent", terminal.label()));
                    }
                }
            }
            #[cfg(target_os = "macos")]
            tabs.browser_pages.unsent(places);
        }
        #[cfg(target_os = "macos")]
        self.browser.unsent(places);
        for room in self.bot_list.rooms.values() {
            if room.loses_words() {
                let name = room.title().unwrap_or_default();
                places.push(titled("Message in a group", name));
            }
        }
        self.unsent_workspace(places);
        self.bot_list.unsent(places);
        if let Some(bot) = &self.new_bot {
            bot.unsent(places);
        }
        self.automations.unsent(places);
        self.review.unsent_messages(places);
        if let Some(launch) = &self.agent_launch {
            launch.unsent(places);
        }
        if let Some(fork) = &self.agent_fork {
            fork.unsent(places);
        }
        match &self.prompt {
            Some(Prompt::Details(details)) => details.unsent(places),
            Some(Prompt::Notes(notes)) => notes.unsent(places),
            _ => {}
        }
        if let Some((place, command)) = &self.quick_edit {
            let saved = place.and_then(|at| self.settings.quick_commands.get(at));
            if written(&command.text) && saved != Some(command) {
                places.push(titled("Quick command", &command.label));
            }
        }
        self.keybindings.unsent(places);
        self.plugins.unsent(places);
    }

    /// A workspace that is not made yet: what its agent is asked, and the note on it.
    fn unsent_workspace(&self, places: &mut Vec<String>) {
        let forms = [&self.form, &self.form_aside, &self.last_draft];
        let aside = self.creations_aside.iter().map(|(_, draft)| draft);
        for form in forms.into_iter().chain(aside).flatten() {
            let Form::Worktree {
                name,
                branch,
                prompt,
                note,
                source,
                ..
            } = form
            else {
                continue;
            };
            if written(note) || written(prompt) && *prompt != source.began {
                let name = if written(name) { name } else { branch };
                places.push(titled("New workspace", name));
            }
        }
        let made = self.creations().filter_map(|made| {
            let chat = made.opening.chat.as_ref()?;
            Some((made.branch.as_str(), chat))
        });
        let waiting = self.waiting_setups.iter().map(|made| made.message());
        for (name, chat) in made.chain(waiting) {
            if chat.written() {
                places.push(titled("New workspace", name));
            }
        }
    }
}
