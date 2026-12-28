//! Undoing a rewind: a line over the message box for as long as that is possible, and a question
//! with the files by name where they went back too.
use super::{
    super::{Chat, as_shown, hidden},
    Job, Store, Uuid, changes, controls, egui, note_replaced, theme,
};
use crate::{
    icons::{self, Icon},
    toast,
};
use egui::{Align, Frame, Label, Layout, Margin, RichText, Ui};
use ruca_sessions::chat::rewind::{Files, Undo};
use ruca_workspace::file_snapshots::Changed;
use std::{collections::HashMap, path::PathBuf, time::Duration};

const TOLD: &str = "The messages come back as they were, and the agent goes on from the last one. The message in the composer goes from there, unless you changed it.";
const HINT: &str = "Brings back what the rewind took away. This is possible until the agent gets another message, for 30 days at most.";

struct Question {
    undo: Undo,
    files: changes::Choice,
    /// Why it is asked once more.
    again: Option<String>,
}

struct Undone {
    /// The pictures of the message that had come back to the composer, by their SHA-256.
    pictures: Vec<String>,
    /// The files went along, and those that were replaced or deleted are here.
    replaced: Option<Option<PathBuf>>,
}

#[derive(Default)]
pub(in crate::chat) struct State {
    /// The rewind that can be undone, and its message in one line.
    offer: Option<(Undo, String)>,
    question: Option<Question>,
    /// What is being undone.
    going: Option<(Undo, Job<Undone>)>,
    /// The files that a chat's last rewind put into the composer, by their IDs there.
    pub given: HashMap<Uuid, Vec<Uuid>>,
}

impl State {
    pub fn offer(&mut self, undo: Option<Undo>) {
        if self.offer.as_ref().map(|(undo, _)| undo) != undo.as_ref() {
            self.offer = undo.map(|undo| {
                let said = as_shown(&undo.prompt);
                let said = hidden::strip(&said, None, None).0;
                let words: Vec<_> = said.split_whitespace().take(40).collect();
                let words = words.join(" ");
                (undo, words.chars().take(200).collect())
            });
        }
    }

    /// Whether a rewind of this chat to `turn` ends the undo of the one before.
    pub fn ended_by(&self, chat: Uuid, turn: u64) -> bool {
        self.offer
            .as_ref()
            .is_some_and(|(undo, _)| undo.chat == chat && !undo.takes(turn))
    }

    pub fn asks(&self) -> bool {
        self.question.is_some()
    }

    /// The chat that is on its way back.
    pub fn going(&self) -> Option<Uuid> {
        self.going.as_ref().map(|(undo, _)| undo.chat)
    }

    pub fn end(&self, limit: Duration) {
        if let Some((_, job)) = &self.going {
            job.settle(limit);
        }
    }

    /// The line over the message box. True when the user asks to undo the rewind.
    pub fn row(&self, ui: &mut Ui, chat: Option<Uuid>, enabled: bool) -> bool {
        let offer = self
            .offer
            .as_ref()
            .filter(|(undo, _)| Some(undo.chat) == chat);
        let Some((_, said)) = offer else { return false };
        let p = crate::chat::appearance::palette(ui);
        let asked = Frame::new()
            .fill(p.card)
            .stroke(p.hairline())
            .corner_radius(8)
            .inner_margin(Margin::symmetric(12, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(icons::widget(Icon::RotateCcw, 14., p.muted_foreground));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let undo = egui::Button::new("Undo rewind").small();
                        let asked = ui.add_enabled(enabled, undo).on_hover_text(HINT).clicked();
                        let text = match said.as_str() {
                            "" => "Rewound to an earlier message".to_owned(),
                            said => format!("Rewound to before “{said}”"),
                        };
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let text = RichText::new(text).size(12.).color(p.muted_foreground);
                            ui.add(Label::new(text).truncate());
                        });
                        asked
                    })
                    .inner
                })
                .inner
            })
            .inner;
        ui.add_space(6.);
        asked
    }
}

impl Chat {
    /// Undoes the rewind at once, or asks first where that changes files.
    pub(in crate::chat) fn ask_undo(&mut self, ctx: &egui::Context, sessions: &Store) {
        let offer = self.rewind.undo.offer.clone();
        let Some((undo, _)) = offer.filter(|(undo, _)| Some(undo.chat) == self.current) else {
            return;
        };
        if undo.has_files() {
            self.ask_undo_files(ctx, sessions, undo, None);
        } else {
            self.undo(ctx, sessions, undo, None);
        }
    }

    fn ask_undo_files(
        &mut self,
        ctx: &egui::Context,
        sessions: &Store,
        undo: Undo,
        again: Option<String>,
    ) {
        let (sessions, asked) = (sessions.clone(), undo.clone());
        let looking = Job::start(ctx, move || sessions.chats()?.review_undo_files(&asked));
        self.rewind.undo.question = Some(Question {
            undo,
            files: changes::Choice::new(looking, true),
            again,
        });
    }

    /// `with`: the files, as the user was shown them.
    fn undo(&mut self, ctx: &egui::Context, sessions: &Store, undo: Undo, with: Option<Files>) {
        let (sessions, asked) = (sessions.clone(), undo.clone());
        let job = Job::start(ctx, move || {
            let chats = sessions.chats()?;
            let replaced = chats.undo_rewind(&asked, with.as_ref())?;
            // It is done by now. At worst a picture stays in the composer.
            let mut pictures = chats.attachments(asked.chat).unwrap_or_default();
            pictures.retain(|item| asked.images.contains(&item.id));
            Ok(Undone {
                pictures: pictures
                    .into_iter()
                    .filter_map(|item| item.sha256)
                    .collect(),
                replaced: with.map(|_| replaced),
            })
        });
        self.rewind.undo.going = Some((undo, job));
    }

    pub(super) fn show_undo(&mut self, ctx: &egui::Context, sessions: &Store) {
        self.poll_undo(ctx, sessions);
        let id = self.composer_scope.with("undo-rewind");
        let Some(question) = &mut self.rewind.undo.question else {
            return;
        };
        if self.current != Some(question.undo.chat) {
            self.rewind.undo.question = None;
            return;
        }
        question.files.poll();
        let mut go = false;
        let modal = egui::Modal::new(id)
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, super::WIDTH);
                ui.label(RichText::new("Undo this rewind?").size(16.).strong());
                controls::dialog_body(ui, 170., |ui| {
                    let p = theme::palette(ui.ctx());
                    let text = |ui: &mut Ui, text: &str, ink| {
                        let text = RichText::new(text).size(13.).color(ink);
                        ui.add(Label::new(text).wrap());
                    };
                    if let Some(again) = &question.again {
                        text(ui, again, p.destructive);
                    }
                    text(ui, TOLD, p.muted_foreground);
                    ui.add_space(4.);
                    question.files.show(ui);
                });
                ui.add_space(8.);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let ready = question.files.ready();
                        go = if question.files.chosen {
                            controls::destructive_button(ui, ready, "Undo chat & files")
                        } else {
                            controls::primary_button(ui, ready, "Undo chat only")
                        }
                        .clicked();
                        if controls::ghost_button(ui, true, "Cancel").clicked() {
                            ui.close();
                        }
                    });
                });
            });
        if go && let Some(question) = self.rewind.undo.question.take() {
            self.undo(ctx, sessions, question.undo, question.files.into_files());
        } else if modal.should_close() {
            self.rewind.undo.question = None;
        }
    }

    fn poll_undo(&mut self, ctx: &egui::Context, sessions: &Store) {
        let Some(result) = self
            .rewind
            .undo
            .going
            .as_ref()
            .and_then(|(_, job)| job.poll())
        else {
            return;
        };
        let Some((undo, _)) = self.rewind.undo.going.take() else {
            return;
        };
        let here = self.current == Some(undo.chat);
        self.updated = None;
        let done = match result {
            Ok(done) => done,
            Err(e) if here && Changed::is(&e) => {
                let again = format!("{e} This is what would happen now.");
                return self.ask_undo_files(ctx, sessions, undo, Some(again));
            }
            Err(e) if here => {
                self.error = Some(e.to_string());
                return;
            }
            Err(e) => return toast::warning(ctx, e.to_string()),
        };
        if let Some(replaced) = done.replaced {
            let title = "The files that the rewind changed are back as they were before it.";
            note_replaced(ctx, title, replaced);
        }
        self.take_back(&undo, here, &done.pictures);
        if here {
            self.focus_composer = true;
            self.error = None;
            self.turns.clear();
            self.go_latest();
        }
    }

    /// Takes the message that the rewind gave back out of the composer, unless the user changed it.
    fn take_back(&mut self, undo: &Undo, here: bool, pictures: &[String]) {
        let chat = Some(undo.chat);
        let files = self
            .rewind
            .undo
            .given
            .remove(&undo.chat)
            .unwrap_or_default();
        let draft = if here {
            self.prompt.clone()
        } else {
            let parked = self.drafts.get(&chat);
            parked.map(|(draft, _)| draft.clone()).unwrap_or_default()
        };
        let said = self.mentions.restore(chat, &draft, &undo.prompt);
        let said = hidden::strip(&said, None, None).0;
        let left = match draft.strip_suffix(said.as_str()) {
            Some(before) if said.is_empty() || before.is_empty() => before,
            Some(before) => match before.strip_suffix("\n\n") {
                Some(before) => before,
                None => return,
            },
            None => return,
        };
        let left = left.to_owned();
        self.mentions.keep(chat, &left);
        self.pictures.take_back(chat, here, pictures);
        self.documents.take_back(chat, here, &files);
        let mut slot = super::super::drafts::Slot::default();
        if !left.is_empty() {
            slot.injected();
        }
        if here {
            (self.prompt, self.recovery) = (left, slot);
        } else if left.is_empty() {
            self.drafts.remove(&chat);
        } else {
            self.drafts.insert(chat, (left, slot));
        }
    }
}
