//! Orca's Rewind to here: asks first, with what goes away, then puts the message back into the
//! composer. The session store takes the chat back, all of it or nothing, and the workspace's
//! files with it when the user chose that.
use super::{Chat, Job, Store, Uuid, controls, egui, pictures, theme};
use crate::toast;
use eframe::egui::RichText;
use ruca_sessions::chat::{
    attachments::MAX_BYTES,
    rewind::{Files, Rewind},
};
use std::{io, path::PathBuf};

const FILES_BACK: &str = "rewind-files-back";

/// The message, and the pictures and files it had.
struct Returned {
    shown: Rewind,
    pictures: Vec<pictures::Kept>,
    attached: Vec<pictures::File>,
    /// Names of files the user took from the chat before.
    missing: Vec<String>,
    /// The files went back too, and those that were replaced or deleted are here.
    files: Option<Option<PathBuf>>,
}

struct Question {
    chat: Uuid,
    looking: Option<Job<Rewind>>,
    /// What goes away, or why the chat can't go back.
    found: Option<Result<Rewind, String>>,
    looking_at_files: Option<Job<Files>>,
    /// What going back does to the files, or why they can't go back.
    files: Option<Result<Files, String>>,
    /// Also rewind workspace files.
    with_files: bool,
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

/// What happens to the files, or why nothing can.
fn told_of_files(files: &Files) -> (bool, String) {
    let plan = &files.plan;
    let (back, deleted) = (plan.put_back() as u64, plan.deleted() as u64);
    let mut does = vec![];
    if back > 0 {
        does.push(format!(
            "puts {} back as before this message",
            count(back, "file")
        ));
    }
    if deleted > 0 {
        does.push(format!("deletes {} made since", count(deleted, "file")));
    }
    let mut text = if does.is_empty() {
        "The files are as they were before this message.".to_owned()
    } else {
        format!(
            "This {}. It undoes the edits of the agent, your own and those of others. Copies of those files as they are now stay for 30 days. Files that Git ignores, submodules and files over 10 MB stay as they are, as do commits, staged changes and unsaved text in open tabs.",
            does.join(" and ")
        )
    };
    if plan.left > 0 {
        text += &format!(
            " {} can't be put back: too large by now, behind a link, in a repository of its own, or with access rules for other accounts.",
            count(plan.left as u64, "more file")
        );
    }
    if let Some(copies) = &plan.unfinished {
        text += &format!(
            " Ruca was closed while it put files back earlier. Copies of the files from before that are in {}.",
            copies.display()
        );
    }
    (!does.is_empty(), text)
}

fn told(shown: &Rewind, with_files: bool) -> Vec<String> {
    let mut lines = vec![
        "Discard this message and everything after it. The message returns to the composer so you can edit and resend it."
            .to_owned(),
    ];
    if shown.later > 0 {
        let mut gone = count(shown.later, "later message");
        let had = [(shown.pictures, "picture"), (shown.files, "file")];
        let had = had.into_iter().filter(|(n, _)| *n > 0);
        let had: Vec<_> = had.map(|(n, one)| count(n, one)).collect();
        if !had.is_empty() {
            gone += &format!(" with {}", had.join(" and "));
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
    if !with_files {
        lines.push("File changes on disk are kept.".to_owned());
    }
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
        let (sessions, store) = (sessions.clone(), sessions.clone());
        self.rewind.question = Some(Question {
            chat,
            looking: Some(Job::start(ctx, move || {
                sessions.chats()?.review_rewind(chat, turn)
            })),
            found: None,
            looking_at_files: Some(Job::start(ctx, move || {
                store.chats()?.review_rewind_files(chat, turn)
            })),
            files: None,
            with_files: false,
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
        if let Some(files) = question.looking_at_files.as_ref().and_then(Job::poll) {
            question.looking_at_files = None;
            question.files = Some(files.map_err(|e| e.to_string()));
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
                        for line in told(shown, question.with_files) {
                            text(ui, &line, p.muted_foreground);
                        }
                        ui.add_space(4.);
                        let (can, note) = match &question.files {
                            None => (false, "Checking file snapshot…".to_owned()),
                            Some(Ok(files)) => told_of_files(files),
                            Some(Err(why)) => (false, why.clone()),
                        };
                        ui.add_enabled(
                            can,
                            egui::Checkbox::new(
                                &mut question.with_files,
                                "Also rewind workspace files",
                            ),
                        );
                        text(ui, &note, p.muted_foreground);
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
                        go = if question.with_files {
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
        let files = question.files.and_then(Result::ok);
        let files = files.filter(|_| question.with_files);
        if let Some(Ok(shown)) = question.found {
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
                let stored = chats.attachments(chat)?;
                let (attached, missing): (Vec<_>, Vec<_>) =
                    ruca_sessions::chat::files::split(&shown.prompt)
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
                let files = match &files {
                    Some(files) => Some(chats.rewind_with_files(&shown, files)?),
                    None => {
                        chats.rewind(&shown)?;
                        None
                    }
                };
                Ok(Returned {
                    shown,
                    pictures,
                    attached,
                    missing: missing.into_iter().map(|file| file.name).collect(),
                    files,
                })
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
            Err(e) => toast::info(ctx, e.to_string()),
            Ok(Returned {
                shown,
                pictures,
                attached,
                missing,
                files,
            }) => {
                if !missing.is_empty() {
                    let missing = missing.join(", ");
                    toast::info(
                        ctx,
                        format!("Removed from this chat before, so not attached again: {missing}"),
                    );
                }
                if let Some(replaced) = files {
                    let title = "The workspace files went back to before that message.";
                    match replaced {
                        Some(folder) => {
                            toast::action(
                                ctx,
                                title,
                                "The files that were replaced or deleted stay in Ruca's folder for 30 days. Copy from there what you still need.",
                                "Show those files",
                                FILES_BACK,
                                f64::INFINITY,
                            );
                            ctx.data_mut(|data| {
                                data.insert_temp(egui::Id::new(FILES_BACK), folder);
                            });
                        }
                        None => toast::info(ctx, title),
                    }
                }
                self.replies.forget(shown.chat, shown.turn);
                let draft = if here {
                    &self.prompt
                } else {
                    &self.drafts.entry(chat).or_default().0
                };
                let prompt = self.mentions.restore(chat, draft, &shown.prompt);
                self.pictures.give_back(chat, here, pictures);
                self.documents.give_back(chat, here, attached);
                if here {
                    // A goal takes no pictures, and the message was none.
                    self.goal_mode = false;
                    self.add_to_composer(&prompt);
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
                    draft.push_str(&prompt);
                    slot.injected();
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
