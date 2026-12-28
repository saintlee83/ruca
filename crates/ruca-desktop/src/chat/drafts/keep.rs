//! The message box of a chat with what is attached to it: handed to its draft, and taken back.

use super::{Back, Piece, blank};
use crate::chat::{Chat, Uuid, choice::Choice, documents::Destination, egui};
use egui::{Event, Id, Key, Ui, text::CCursor};
use ruca_sessions::chat::mentions;
use serde::{Deserialize, Serialize};

/// How a file is to be sent.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::chat) enum Way {
    Reference,
    Contents,
    Copy,
}

/// What a [`Piece`] is.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::chat) enum About {
    /// The notes with the rectangle that each one marks.
    Picture {
        name: String,
        existing: usize,
        notes: Vec<([f32; 4], String)>,
    },
    /// A long paste, which goes as a file or in the text.
    Pasted { file: bool },
    /// A file of a message that came back.
    Kept { name: String },
    /// A file of the disk, and what it was when its way was chosen.
    File {
        path: String,
        way: Option<(Way, String)>,
    },
    /// An attachment of the same chat whose text is sent.
    Stored { chat: Uuid, id: Uuid, name: String },
    /// The bot that a new chat is for, whose ID is that of the piece.
    Bot,
    /// How a new chat is set up otherwise. The ID of the piece is nil.
    Choice(Choice),
}

impl About {
    pub fn piece(&self, id: Uuid, bytes: Option<std::sync::Arc<[u8]>>) -> Piece {
        Piece {
            id,
            about: serde_json::to_string(self).unwrap_or_default(),
            bytes,
        }
    }
}

impl Piece {
    /// None for one that a newer Ruca wrote.
    pub fn read(&self) -> Option<About> {
        serde_json::from_str(&self.about).ok()
    }
}

/// Whether the text can be replaced: nothing is typed, and no Enter sends what nobody has seen.
pub(in crate::chat) fn still(ui: &Ui) -> bool {
    ui.input(|i| {
        !i.key_down(Key::Enter)
            && !i.events.iter().any(|event| {
                let edits = [Key::Enter, Key::Backspace, Key::Delete];
                match event {
                    Event::Text(_) | Event::Paste(_) | Event::Ime(_) | Event::Cut => true,
                    Event::Key { pressed, key, .. } => *pressed && edits.contains(key),
                    _ => false,
                }
            })
    })
}

impl Chat {
    /// What is attached to the unsent message of `chat`, which is the one shown if it is `here`.
    pub(in crate::chat) fn pieces(&self, chat: Option<Uuid>, here: bool) -> Vec<Piece> {
        let mut pieces = self.pictures.pieces(chat, here);
        pieces.extend(self.documents.pieces(chat, here));
        if chat.is_none() {
            let text = match here {
                true => &self.prompt,
                false => self.drafts.get(&None).map_or("", |(text, _)| text),
            };
            if !blank(text, &pieces) || self.setup.stands_alone() && self.pending.is_none() {
                pieces.extend(self.bot.map(|bot| About::Bot.piece(bot, None)));
                let choice = self.choice_of_new_chat(here);
                pieces.push(About::Choice(choice).piece(Uuid::nil(), None));
            }
        }
        pieces
    }

    /// Whether what is in the message box of `chat` is on its way.
    fn on_its_way(&self, chat: Option<Uuid>) -> bool {
        let pending = self.pending.as_ref();
        pending.is_some_and(|sent| sent.typed.is_some() && sent.conversation == chat)
    }

    /// Hands over what the message box holds, which is that of `chat`.
    pub(in crate::chat) fn keep_draft(&mut self, chat: Option<Uuid>) {
        if self.on_its_way(chat) {
            return;
        }
        if chat.is_none() {
            let attached = !self.pictures.is_empty() || !self.documents.is_empty();
            (self.setup).goes_with(attached || !self.prompt.trim().is_empty());
        }
        let pieces = self.pieces(chat, true);
        let named = || mentions::notes(&self.mentions.named(chat, &self.prompt));
        self.recovery.keep(&self.prompt, &pieces, named);
    }

    /// The same for a chat of this pane that is not on screen.
    pub(in crate::chat) fn keep_parked(&mut self, chat: Option<Uuid>) {
        if self.on_its_way(chat) {
            return;
        }
        let pieces = self.pieces(chat, false);
        if let Some((draft, slot)) = self.drafts.get_mut(&chat) {
            let named = || mentions::notes(&self.mentions.named(chat, draft));
            slot.keep(draft, &pieces, named);
        }
    }

    /// Puts what was kept into the message box, above what is there already. True if it did.
    pub(in crate::chat) fn restore_draft(
        &mut self,
        ui: &Ui,
        field: Id,
        to: Option<Destination<'_>>,
    ) -> bool {
        let Some(to) = to.filter(|_| still(ui)) else {
            return false;
        };
        let pieces = self.pieces(self.current, true);
        let Some(back) = self.recovery.take(&self.prompt, &pieces) else {
            return false;
        };
        let Back {
            text,
            pieces,
            above,
            first,
        } = back;
        // A file was chosen for the agent that was shown then.
        let ours = above && (self.setup.picked || !self.documents.is_empty());
        let typed = std::mem::take(&mut self.prompt);
        let beside = if above { typed.as_str() } else { "" };
        let text = self.mentions.restore(self.current, beside, &text);
        self.prompt = self.strip_added(&text, None, None);
        if !beside.is_empty() {
            self.add_to_composer(beside);
        }
        self.pictures.restore(ui.ctx(), &pieces, above);
        self.documents.restore(to.workspace.cwd, &pieces, above);
        if self.current.is_none() {
            self.set_up_again(ui.ctx(), to, &pieces, ours);
        }
        let pieces = self.pieces(self.current, true);
        self.recovery.holds(&self.prompt, &pieces, above);
        if first {
            let mut state = egui::TextEdit::load_state(ui.ctx(), field).unwrap_or_default();
            let end = CCursor::new(self.prompt.chars().count());
            let end = egui::text::CCursorRange::one(end);
            state.cursor.set_char_range(Some(end));
            state.store(ui.ctx(), field);
        }
        true
    }

    /// The message of `chat` was not sent. Another try is another message.
    pub(in crate::chat) fn draft_stays(&mut self, chat: Option<Uuid>) {
        if chat == self.current {
            self.recovery.renew();
        } else if let Some((_, slot)) = self.drafts.get_mut(&chat) {
            slot.renew();
            self.keep_parked(chat);
        }
    }

    /// The tab of this new chat was closed. While Ruca runs it can be opened again, and is kept
    /// again then. Later nobody could reach the draft, but it would take the place of another.
    pub(crate) fn let_draft_go(&mut self) {
        self.recovery.clear();
    }

    /// Nobody wrote the `prompt` that this chat started with: it is kept once it is changed.
    pub(crate) fn generated(&mut self, prompt: &str) {
        if !prompt.is_empty() {
            self.recovery.starts(prompt);
        }
    }

    /// Whether something was written or attached here that would be gone if Ruca ended now.
    pub(crate) fn loses_words(&self) -> bool {
        let box_kept = self
            .recovery
            .kept(&self.prompt, &self.pieces(self.current, true))
            && self.pictures.read(self.current, true)
            && self.documents.read(self.current, true);
        let mut parked: Vec<_> = self.drafts.keys().copied().collect();
        parked.extend(self.pictures.elsewhere());
        parked.extend(self.documents.elsewhere());
        let parked_kept = parked.into_iter().all(|chat| {
            let pieces = self.pieces(chat, false);
            self.pictures.read(chat, false)
                && self.documents.read(chat, false)
                && match self.drafts.get(&chat) {
                    Some((draft, slot)) => slot.kept(draft, &pieces),
                    None => pieces.is_empty(),
                }
        });
        let edits = self.editing.iter().chain(self.edits.values());
        // Words that a workspace is made with are in no box yet.
        let waits = self
            .creation_queue
            .iter()
            .any(|text| !text.trim().is_empty());
        !box_kept || !parked_kept || waits || edits.into_iter().any(|edit| edit.loses_words())
    }

    /// Whether it is an answer to a question of the agent that is begun and not given.
    pub(crate) fn loses_answer(&self) -> bool {
        self.asks.begun()
    }
}

#[cfg(test)]
mod tests;
