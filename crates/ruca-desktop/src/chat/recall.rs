//! Up in an empty message box brings back what was sent in the chat, and Down goes on to the
//! newer ones, as in a shell. As in Orca only the words come back, without pictures, files or
//! the reply they quoted, and nothing is sent.
use super::{
    Chat, Job, Quote, Store, Uuid,
    composer::{self, List},
    documents,
    picker::{Here, take},
    pictures,
};
use eframe::egui::{self, Id, Key, Ui};
use ruca_sessions::chat::{
    mentions::{notes, split},
    said::Reach,
};

#[derive(Default)]
pub(super) struct Recall {
    reading: Option<(Uuid, Job<Vec<String>>)>,
    back: Option<Back>,
}

struct Back {
    chat: Uuid,
    /// What can be brought back, the oldest first.
    said: Vec<String>,
    at: usize,
    /// What stands in the box for it. Once edited, that is a draft like any other.
    shown: String,
}

/// The words of messages as they were sent, an equal one only once in a row.
fn written<'a>(sent: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut said: Vec<_> = sent
        .filter_map(|sent| {
            let (text, mut mentions) = split(sent);
            let text = pictures::without_notes(documents::authored(text));
            let text = Quote::split(text).1.trim();
            // The agent gets these lines again if the message is sent again.
            mentions.retain(|mention| text.contains(&mention.token()));
            (!text.is_empty()).then(|| format!("{text}{}", notes(&mentions)))
        })
        .collect();
    said.dedup();
    said
}

impl Chat {
    /// Reads Up and Down for the message box, unless a list is open there, which has them.
    pub(super) fn recall(&mut self, ui: &Ui, field: Id, sessions: &Store, here: &Here, list: List) {
        let Some(chat) = self.current else {
            return;
        };
        let back = self.recall.back.take();
        let back = back.filter(|back| back.chat == chat && back.shown == self.prompt);
        let empty = self.prompt.is_empty() && self.pictures.is_empty() && self.documents.is_empty();
        let keys = here.editable
            && !here.composing
            && list == List::Closed
            && ui.memory(|m| m.has_focus(field))
            && !egui::Popup::is_any_open(ui.ctx());
        let read = self.recall.reading.as_ref();
        if let Some((of, read)) = read.and_then(|(of, job)| Some((*of, job.poll()?))) {
            self.recall.reading = None;
            match read {
                // Something else can have been begun since the key.
                Ok(said) if of == chat && keys && empty && !said.is_empty() => {
                    let at = said.len() - 1;
                    let shown = String::new();
                    let back = Back {
                        chat,
                        said,
                        at,
                        shown,
                    };
                    return self.bring_back(ui, field, back, at);
                }
                Err(e) if of == chat => self.error = Some(e.to_string()),
                _ => {}
            }
        }
        let pressed = |key| keys && ui.input_mut(|i| take(i, key));
        let Some(back) = back else {
            if empty && pressed(Key::ArrowUp) && self.recall.reading.is_none() {
                let sessions = sessions.clone();
                let read = move || {
                    let read = sessions.chats()?.said(chat, Reach::default())?;
                    Ok(written(read.said.iter().map(|said| &*said.text)))
                };
                self.recall.reading = Some((chat, Job::start(ui.ctx(), read)));
            }
            return;
        };
        // Within a longer message the arrows move the cursor.
        let (first, last) = composer::at_edges(ui, field);
        let at = back.at;
        if first && pressed(Key::ArrowUp) {
            self.bring_back(ui, field, back, at.saturating_sub(1));
        } else if last && pressed(Key::ArrowDown) {
            if at + 1 < back.said.len() {
                self.bring_back(ui, field, back, at + 1);
            } else {
                let all = 0..self.prompt.len();
                composer::replace(ui, field, &mut self.prompt, all, "");
                self.recovery.clear();
            }
        } else {
            self.recall.back = Some(back);
        }
    }

    fn bring_back(&mut self, ui: &Ui, field: Id, mut back: Back, at: usize) {
        let text = self.mentions.restore(Some(back.chat), "", &back.said[at]);
        if text != self.prompt {
            let all = 0..self.prompt.len();
            composer::replace(ui, field, &mut self.prompt, all, &text);
            self.recovery.starts(&text);
        }
        // It opens no list, which would take the next arrow.
        self.picker.quiet = Some(text.clone());
        back.at = at;
        back.shown = text;
        self.recall.back = Some(back);
    }
}

#[cfg(test)]
mod tests;
