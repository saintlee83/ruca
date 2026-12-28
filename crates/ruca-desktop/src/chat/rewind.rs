//! Orca's Rewind to here: asks first, with what goes away, then puts the message back into the
//! composer. The session store takes the chat back, all of it or nothing, and the workspace's
//! files with it when the user chose that.
use super::{Chat, Chats, Job, Store, Uuid, controls, egui, pictures, theme};
use crate::toast;
use eframe::egui::RichText;
use ruca_sessions::chat::{
    attachments::MAX_BYTES,
    rewind::{RETOLD, Rewind},
};
use ruca_workspace::file_snapshots::Changed;
use std::{
    io,
    path::PathBuf,
    time::{Duration, Instant},
};

mod changes;
mod undo;

const NO_ROOM: &str =
    "The composer has no room for this message's pictures. Close this and remove some there first.";
const FILES_BACK: &str = "rewind-files-back";
/// Of the dialogs.
const WIDTH: f32 = 460.;

/// A message on its way back into the composer, with the pictures and files it had.
pub(super) struct Message {
    prompt: String,
    pub pictures: Vec<pictures::Kept>,
    attached: Vec<pictures::File>,
    /// Names of files the user took from the chat before.
    missing: Vec<String>,
}

impl Message {
    /// Fails if any of what it had can't be read.
    pub fn read(
        ctx: &egui::Context,
        chats: &Chats,
        chat: Uuid,
        prompt: String,
        images: &[Uuid],
    ) -> io::Result<Self> {
        let pictures = images
            .iter()
            .map(|&id| pictures::Kept::read(ctx, chats, chat, id, &prompt))
            .collect::<io::Result<_>>()?;
        let stored = chats.attachments(chat)?;
        let (attached, missing): (Vec<_>, Vec<_>) = ruca_sessions::chat::files::split(&prompt)
            .1
            .into_iter()
            .partition(|file| stored.iter().any(|item| item.id == file.id));
        let attached = attached
            .iter()
            .map(|file| {
                let (item, bytes) = chats.verified_attachment(chat, file.id, MAX_BYTES)?;
                Ok(pictures::File {
                    name: item.name,
                    bytes: bytes.into(),
                    existing: 0,
                })
            })
            .collect::<io::Result<_>>()?;
        Ok(Self {
            prompt,
            pictures,
            attached,
            missing: missing.into_iter().map(|file| file.name).collect(),
        })
    }
}

struct Returned {
    shown: Rewind,
    message: Message,
    /// The files went back too, and those that were replaced or deleted are here.
    files: Option<Option<PathBuf>>,
}

struct Question {
    chat: Uuid,
    looking: Option<Job<Rewind>>,
    /// What goes away, or why the chat can't go back.
    found: Option<Result<Rewind, String>>,
    files: changes::Choice,
    /// Why it is asked once more.
    again: Option<String>,
}

#[derive(Default)]
pub(super) struct State {
    question: Option<Question>,
    /// The chat and the turn it goes back to.
    going: Option<(Uuid, u64, Job<Returned>)>,
    /// The chat has no session of its own until its next turn forks the earlier one.
    pub fork: bool,
    /// Whether the open chat is of a kind that can go back.
    pub offered: bool,
    pub undo: undo::State,
}

impl State {
    pub fn waiting(&self) -> bool {
        self.going.is_some() || self.undo.going().is_some()
    }

    /// The composer of this chat is about to get the message, and keeps the room its pictures
    /// need, or to lose it again.
    pub fn returns_to(&self, chat: Option<Uuid>) -> bool {
        let back = self.going.as_ref().map(|(to, ..)| *to);
        chat.is_some() && (back == chat || self.undo.going() == chat)
    }

    fn end(&self, until: Instant) {
        let left = || until.saturating_duration_since(Instant::now());
        if let Some((.., job)) = &self.going {
            job.settle(left());
        }
        self.undo.end(left());
    }
}

impl crate::Desktop {
    /// When no frame will come any more: files that are on their way back get there first.
    pub(crate) fn end_rewinds(&self) {
        let until = Instant::now() + Duration::from_secs(30);
        let tabs = self.benches.values().flat_map(|b| b.chat_drafts.values());
        let chats = self.chat_panes.values().chain(self.conversations.values());
        for chat in chats.chain(tabs) {
            chat.rewind.end(until);
        }
    }
}

/// Opens the folder of the notice that is up, also when its chat is not on screen.
pub(crate) fn show_files_back(ctx: &egui::Context) {
    if toast::acted(ctx, FILES_BACK)
        && let Some(folder) = replaced(ctx)
    {
        crate::sidebar::reveal(ctx, &folder);
    }
}

/// Where the files are that the last rewind replaced or deleted.
fn replaced(ctx: &egui::Context) -> Option<PathBuf> {
    ctx.data(|data| data.get_temp(egui::Id::new(FILES_BACK)))
}

fn count(n: u64, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// Says that the files went back, and where those are that this replaced or deleted.
fn note_replaced(ctx: &egui::Context, title: &str, replaced: Option<PathBuf>) {
    let Some(folder) = replaced else {
        return toast::info(ctx, title);
    };
    toast::action(
        ctx,
        title,
        "The files that were replaced or deleted stay in Ruca's folder for 30 days. Copy from there what you still need.",
        "Show those files",
        FILES_BACK,
        f64::INFINITY,
    );
    ctx.data_mut(|data| data.insert_temp(egui::Id::new(FILES_BACK), folder));
}

/// What a dialog says, which leaves its buttons in the window however much that is.
fn body(ui: &mut egui::Ui, show: impl FnOnce(&mut egui::Ui)) {
    let room = (ui.ctx().screen_rect().height() - 170.).max(140.);
    egui::ScrollArea::vertical()
        .id_salt("rewind-body")
        .max_height(room)
        // Else it keeps to the height of the frame before, when it had less to say.
        .min_scrolled_height(room)
        .show(ui, show);
}

/// `before`: an earlier rewind of the chat can be undone until this one.
fn told(shown: &Rewind, with_files: bool, before: bool) -> Vec<String> {
    let mut lines = vec![
        "Discard this message and everything after it. The message returns to the composer so you can edit and resend it."
            .to_owned(),
    ];
    let had = [(shown.pictures, "picture"), (shown.files, "file")];
    let had = had.into_iter().filter(|(n, _)| *n > 0);
    let had: Vec<_> = had.map(|(n, one)| count(n, one)).collect();
    if shown.later > 0 {
        let mut gone = count(shown.later, "later message");
        if !had.is_empty() {
            gone += &format!(" with {}", had.join(" and "));
        }
        lines.push(format!(
            "{gone} and the agent's work shown with them leave this chat."
        ));
    }
    if shown.answered > 0 {
        lines.push(format!(
            "What you attached to your answers in this turn leaves the chat too: {}.",
            count(shown.answered, "file")
        ));
    }
    lines.push(if shown.starts_over() {
        format!(
            "{:?} starts with your next message as in a new chat.",
            shown.agent
        )
    } else if shown.retells() {
        format!(
            "{0:?} can't go back in its own session, so your next message starts a new one and brings along the text of this chat before this message, the newest {1} KB at most. {0:?} won't know what its tools returned, any pictures, or what was said outside this chat, such as in a terminal.",
            shown.agent,
            RETOLD / 1000
        )
    } else {
        format!(
            "{:?} goes on from before this message and no longer knows what came after.",
            shown.agent
        )
    });
    if !with_files {
        lines.push("File changes on disk are kept.".to_owned());
    }
    lines.push(
        "You can undo this for 30 days, or until the chat goes on: when the agent gets your next message, with another rewind or a cleared context. What went stays in Ruca's data until then, and is deleted after that."
            .to_owned(),
    );
    if before {
        lines.push(
            "The rewind before this one can no longer be undone then. What it took away is deleted for good."
                .to_owned(),
        );
    }
    lines
}

impl Chat {
    /// Whether the menu of the user's messages has Rewind to here, and it can be chosen now.
    pub(super) fn can_rewind(&self, busy: bool) -> Option<bool> {
        let asks = self.rewind.question.is_some() || self.rewind.undo.asks();
        self.rewind
            .offered
            .then(|| !busy && !asks && !self.submitting())
    }

    pub(super) fn ask_rewind(&mut self, ctx: &egui::Context, sessions: &Store, turn: u64) {
        let Some(chat) = self.current else { return };
        let (sessions, store) = (sessions.clone(), sessions.clone());
        self.rewind.question = Some(Question {
            chat,
            looking: Some(Job::start(ctx, move || {
                sessions.chats()?.review_rewind(chat, turn)
            })),
            found: None,
            files: changes::Choice::new(
                Job::start(ctx, move || store.chats()?.review_rewind_files(chat, turn)),
                false,
            ),
            again: None,
        });
    }

    pub(super) fn show_rewind(&mut self, ctx: &egui::Context, sessions: &Store) {
        self.show_undo(ctx, sessions);
        self.poll_rewind(ctx, sessions);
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
        question.files.poll();
        let undo = &self.rewind.undo;
        let mut go = false;
        let modal = egui::Modal::new(id)
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(WIDTH);
                ui.label(RichText::new("Rewind to here?").size(16.).strong());
                let mut ready = false;
                body(ui, |ui| {
                    let text = |ui: &mut egui::Ui, text: &str, ink| {
                        let text = RichText::new(text).size(13.).color(ink);
                        ui.add(egui::Label::new(text).wrap());
                    };
                    let p = theme::palette(ui.ctx());
                    if let Some(again) = &question.again {
                        text(ui, again, p.destructive);
                    }
                    match &question.found {
                        None => text(ui, "Checking this chat…", p.muted_foreground),
                        Some(Err(why)) => text(ui, why, p.destructive),
                        Some(Ok(shown)) => {
                            let before = undo.ended_by(shown.chat, shown.turn);
                            for line in told(shown, question.files.chosen, before) {
                                text(ui, &line, p.muted_foreground);
                            }
                            ui.add_space(4.);
                            question.files.show(ui);
                            ready = shown.images.len() <= room;
                            if !ready {
                                text(ui, NO_ROOM, p.destructive);
                            }
                        }
                    }
                });
                ui.add_space(8.);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !matches!(question.found, Some(Err(_))) {
                        go = if question.files.chosen {
                            controls::destructive_button(ui, ready, "Rewind chat & files")
                        } else {
                            controls::primary_button(ui, ready, "Rewind")
                        }
                        .clicked();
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
        let Some(question) = self.rewind.question.take() else {
            return;
        };
        let files = question.files.into_files();
        if let Some(Ok(shown)) = question.found {
            let (sessions, draw) = (sessions.clone(), ctx.clone());
            let (chat, turn) = (shown.chat, shown.turn);
            let work = move || {
                let chats = sessions.chats()?;
                // Read before they go from the store. One that can't be read stops it all.
                let message =
                    Message::read(&draw, &chats, chat, shown.prompt.clone(), &shown.images)?;
                let files = match &files {
                    Some(files) => Some(chats.rewind_with_files(&shown, files)?),
                    None => {
                        chats.rewind(&shown)?;
                        None
                    }
                };
                Ok(Returned {
                    shown,
                    message,
                    files,
                })
            };
            self.rewind.going = Some((chat, turn, Job::start(ctx, work)));
        }
    }

    fn poll_rewind(&mut self, ctx: &egui::Context, sessions: &Store) {
        let Some(result) = self.rewind.going.as_ref().and_then(|(.., job)| job.poll()) else {
            return;
        };
        let Some((to, turn, _)) = self.rewind.going.take() else {
            return;
        };
        let chat = Some(to);
        let here = chat == self.current;
        self.updated = None;
        match result {
            Err(e) if here && Changed::is(&e) => {
                self.ask_rewind(ctx, sessions, turn);
                if let Some(question) = &mut self.rewind.question {
                    question.again = Some(format!("{e} This is what would happen now."));
                }
            }
            Err(e) if here => self.error = Some(e.to_string()),
            Err(e) => toast::info(ctx, e.to_string()),
            Ok(Returned {
                shown,
                message,
                files,
            }) => {
                self.replies.forget(shown.chat, shown.turn);
                let given = self.give_back(ctx, to, message);
                self.rewind.undo.given.insert(to, given);
                if let Some(replaced) = files {
                    let title = "The workspace files went back to before that message.";
                    note_replaced(ctx, title, replaced);
                }
                if here {
                    self.error = None;
                    self.stalled = false;
                    self.turns.clear();
                    self.go_latest();
                }
            }
        }
    }

    /// Puts the message into its chat's composer, or into the draft that waits there, after what
    /// that has already. Gives the IDs its files have in the draft.
    pub(super) fn give_back(
        &mut self,
        ctx: &egui::Context,
        to: Uuid,
        message: Message,
    ) -> Vec<Uuid> {
        let Message {
            prompt,
            pictures,
            attached,
            missing,
        } = message;
        if !missing.is_empty() {
            let missing = missing.join(", ");
            toast::info(
                ctx,
                format!("Removed from this chat before, so not attached again: {missing}"),
            );
        }
        let chat = Some(to);
        let here = chat == self.current;
        let draft = if here {
            &self.prompt
        } else {
            &self.drafts.entry(chat).or_default().0
        };
        let prompt = self.mentions.restore(chat, draft, &prompt);
        self.pictures.give_back(chat, here, pictures);
        let given = self.documents.give_back(chat, here, attached);
        if here {
            // A goal takes no pictures, and the message was none.
            self.goal_mode = false;
            self.add_to_composer(&prompt);
            self.focus_composer = true;
        } else {
            let (draft, slot) = self.drafts.entry(chat).or_default();
            if !draft.trim().is_empty() {
                draft.push_str("\n\n");
            }
            draft.push_str(&prompt);
            slot.injected();
        }
        given
    }
}

#[cfg(test)]
pub(super) mod tests;
