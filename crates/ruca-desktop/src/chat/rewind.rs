//! Orca's Rewind to here: asks first, with what goes away, then puts the message back into the
//! composer. The session store takes the chat back, all of it or nothing.
use super::{Chat, Job, Store, Uuid, controls, egui, pictures, theme};
use eframe::egui::RichText;
use ruca_sessions::chat::rewind::Rewind;
use std::io;

/// The message, and the pictures it had.
struct Returned {
    shown: Rewind,
    pictures: Vec<pictures::Kept>,
}

struct Question {
    chat: Uuid,
    looking: Option<Job<Rewind>>,
    /// What goes away, or why the chat can't go back.
    found: Option<Result<Rewind, String>>,
}

#[derive(Default)]
pub(super) struct State {
    question: Option<Question>,
    going: Option<(Uuid, Job<Returned>)>,
    /// The chat has no session of its own until its next turn forks the earlier one.
    pub fork: bool,
    /// Whether the open chat is of a kind that can go back.
    pub offered: bool,
}

impl State {
    pub fn waiting(&self) -> bool {
        self.going.is_some()
    }

    /// The composer of this chat is about to get the message, and keeps the room its pictures need.
    pub fn returns_to(&self, chat: Option<Uuid>) -> bool {
        self.going.as_ref().is_some_and(|(to, _)| Some(*to) == chat)
    }
}

fn count(n: u64, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn told(shown: &Rewind) -> Vec<String> {
    let mut lines = vec![
        "Discard this message and everything after it. The message returns to the composer so you can edit and resend it."
            .to_owned(),
    ];
    if shown.later > 0 {
        let mut gone = count(shown.later, "later message");
        if shown.pictures > 0 {
            gone += &format!(" with {}", count(shown.pictures, "picture"));
        }
        lines.push(format!(
            "{gone} and the agent's work shown with them leave this chat for good."
        ));
    }
    lines.push(if shown.starts_over() {
        format!(
            "{:?} starts with your next message as in a new chat.",
            shown.agent
        )
    } else {
        format!(
            "{:?} goes on from before this message and no longer knows what came after.",
            shown.agent
        )
    });
    lines.push("File changes on disk are kept.".to_owned());
    lines
}

impl Chat {
    /// Whether the menu of the user's messages has Rewind to here, and it can be chosen now.
    pub(super) fn can_rewind(&self, busy: bool) -> Option<bool> {
        self.rewind
            .offered
            .then(|| !busy && self.question().is_none() && !self.submitting())
    }

    fn question(&self) -> Option<&Question> {
        self.rewind.question.as_ref()
    }

    pub(super) fn ask_rewind(&mut self, ctx: &egui::Context, sessions: &Store, turn: u64) {
        let Some(chat) = self.current else { return };
        let sessions = sessions.clone();
        self.rewind.question = Some(Question {
            chat,
            looking: Some(Job::start(ctx, move || {
                sessions.chats()?.review_rewind(chat, turn)
            })),
            found: None,
        });
    }

    pub(super) fn show_rewind(&mut self, ctx: &egui::Context, sessions: &Store) {
        self.poll_rewind(ctx);
        let room = pictures::MAX.saturating_sub(self.pictures.count());
        let id = self.composer_scope.with("rewind");
        let Some(question) = &mut self.rewind.question else {
            return;
        };
        if self.current != Some(question.chat) {
            self.rewind.question = None;
            return;
        }
        if let Some(found) = question.looking.as_ref().and_then(Job::poll) {
            question.looking = None;
            question.found = Some(found.map_err(|e| e.to_string()));
        }
        let mut go = false;
        let modal = egui::Modal::new(id)
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(400.);
                ui.label(RichText::new("Rewind to here?").size(16.).strong());
                let text = |ui: &mut egui::Ui, text: &str, ink| {
                    let text = RichText::new(text).size(13.).color(ink);
                    ui.add(egui::Label::new(text).wrap());
                };
                let p = theme::palette(ui.ctx());
                let mut ready = false;
                match &question.found {
                    None => text(ui, "Checking this chat…", p.muted_foreground),
                    Some(Err(why)) => text(ui, why, p.destructive),
                    Some(Ok(shown)) => {
                        for line in told(shown) {
                            text(ui, &line, p.muted_foreground);
                        }
                        ready = shown.images.len() <= room;
                        if !ready {
                            let why = "The composer has no room for this message's pictures. Close this and remove some there first.";
                            text(ui, why, p.destructive);
                        }
                    }
                }
                ui.add_space(8.);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !matches!(question.found, Some(Err(_))) {
                        go = controls::destructive_button(ui, ready, "Rewind").clicked();
                    }
                    if controls::ghost_button(ui, true, "Cancel").clicked() {
                        ui.close();
                    }
                });
            });
        if !go {
            if modal.should_close() {
                self.rewind.question = None;
            }
            return;
        }
        let shown = self
            .rewind
            .question
            .take()
            .and_then(|question| question.found);
        if let Some(Ok(shown)) = shown {
            let (sessions, draw) = (sessions.clone(), ctx.clone());
            let chat = shown.chat;
            let work = move || {
                let chats = sessions.chats()?;
                // Read before they go from the store. One that can't be read stops it all.
                let pictures = shown
                    .images
                    .iter()
                    .map(|&id| pictures::Kept::read(&draw, &chats, chat, id, &shown.prompt))
                    .collect::<io::Result<_>>()?;
                chats.rewind(&shown)?;
                Ok(Returned { shown, pictures })
            };
            self.rewind.going = Some((chat, Job::start(ctx, work)));
        }
    }

    fn poll_rewind(&mut self, ctx: &egui::Context) {
        let Some(result) = self.rewind.going.as_ref().and_then(|(_, job)| job.poll()) else {
            return;
        };
        let chat = self.rewind.going.take().map(|(chat, _)| chat);
        let here = chat == self.current;
        self.updated = None;
        match result {
            Err(e) if here => self.error = Some(e.to_string()),
            Err(e) => crate::toast::info(ctx, e.to_string()),
            Ok(Returned { shown, pictures }) => {
                self.replies.forget(shown.chat, shown.turn);
                self.pictures.give_back(chat, here, pictures);
                if here {
                    // A goal takes no pictures, and the message was none.
                    self.goal_mode = false;
                    self.add_to_composer(&shown.prompt);
                    self.focus_composer = true;
                    self.error = None;
                    self.stalled = false;
                    self.turns.clear();
                    self.go_latest();
                } else {
                    let (draft, slot) = self.drafts.entry(chat).or_default();
                    if !draft.trim().is_empty() {
                        draft.push_str("\n\n");
                    }
                    draft.push_str(&shown.prompt);
                    slot.injected();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
