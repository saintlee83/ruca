//! What the window says when it cannot use its chats, and the way out of a damaged file: with the
//! user's yes it is set aside under another name, and Ruca begins with an empty one.
use crate::{Desktop, chat, controls, egui, job::Job, navigation::Navigation, toast};
use ruca_sessions::{
    Store,
    chat::{CHATS_UNUSABLE, ChatTrouble, chat_troubles_met},
};
use ruca_workspace::program::RESTART;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

const NOTICE: &str = "chats-unusable";
/// A look reads the whole file. One that found nothing wrong is not repeated before this.
const LOOK_AGAIN: Duration = Duration::from_secs(60);
/// After this long Ruca looks whether the chats still cannot be opened. If so, a notice that was
/// closed comes back, as every page about chats stays empty.
const REMIND: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub(crate) struct Recovery {
    started: bool,
    trouble: Option<ChatTrouble>,
    looking: Option<Job<Option<ChatTrouble>>>,
    moving: Option<Job<PathBuf>>,
    /// Said in place of the pages, which would wait for the file and hold the window up, or open it
    /// while it is set aside.
    cover: Option<&'static str>,
    /// The troubles met by the last look, and when it ended.
    met: u64,
    looked: Option<Instant>,
    open: bool,
    failed: Option<String>,
}

impl Recovery {
    pub(crate) fn covers(&self) -> bool {
        self.cover.is_some()
    }

    /// Asks again soon what is wrong: something changed that the answer depends on.
    pub(crate) fn look_soon(&mut self) {
        self.looked = None;
    }

    fn look(&mut self, ctx: &egui::Context, sessions: &Store, cover: Option<&'static str>) {
        let sessions = sessions.clone();
        self.cover = cover;
        self.looking = Some(Job::start(ctx, move || match cover {
            Some(_) => sessions.chat_trouble(),
            None => sessions.chat_trouble_still(),
        }));
    }

    /// Lets a file that is being set aside go all the way when no frame will come any more.
    pub(crate) fn finish(&mut self) {
        if let Some(moving) = self.moving.take() {
            moving.settle(Duration::from_secs(5));
        }
    }

    fn remind(&mut self, ctx: &egui::Context) {
        let Some(trouble) = &self.trouble else {
            return;
        };
        self.looked = Some(Instant::now());
        let detail = format!(
            "{} Your projects and terminals are not affected.",
            trouble.reason
        );
        let action = Some(("Review recovery".into(), NOTICE));
        toast::card(
            ctx,
            NOTICE,
            CHATS_UNUSABLE,
            detail,
            action,
            toast::Card::default(),
            f64::INFINITY,
        );
    }

    fn found(&mut self, ctx: &egui::Context, trouble: Option<ChatTrouble>) {
        self.met = chat_troubles_met();
        self.looked = Some(Instant::now());
        let known = std::mem::replace(&mut self.trouble, trouble);
        if let Some(trouble) = &self.trouble {
            // A card that says the same may stay as it is.
            let said = known.is_some_and(|known| known.reason == trouble.reason)
                && toast::showing(ctx, NOTICE);
            if !self.open && !said {
                self.remind(ctx);
            }
            return;
        }
        toast::dismiss(ctx, NOTICE);
        if std::mem::take(&mut self.open) {
            let failed = self.failed.take().map_or_else(String::new, |e| e + " ");
            toast::info(ctx, format!("{failed}Your chats can be opened."));
        }
    }
}

impl Desktop {
    /// Before the window asks for any chat: brings them to the form of this version on a worker.
    /// Tells whether the pages have to wait for that, or for a file that is set aside.
    pub(crate) fn chats_held(&mut self, ctx: &egui::Context) -> bool {
        let recovery = &mut self.chat_recovery;
        if !std::mem::replace(&mut recovery.started, true) {
            let sessions = self.sessions.clone();
            if sessions.chats_outdated() {
                recovery.cover = Some("Bringing your chats to the form of this version…");
                recovery.looking = Some(Job::start(ctx, move || sessions.update_chats()));
            } else {
                std::thread::spawn(move || sessions.tidy_chat_copy());
            }
        }
        if let Some(looked) = recovery.looking.as_ref().and_then(Job::poll) {
            recovery.looking = None;
            recovery.cover = None;
            match looked {
                Ok(found) => recovery.found(ctx, found),
                // Somebody else is at them. What was known stays.
                Err(e) => {
                    recovery.failed.get_or_insert(e.to_string());
                    recovery.found(ctx, recovery.trouble.clone());
                }
            }
        }
        if let Some(moved) = recovery.moving.as_ref().and_then(Job::poll) {
            recovery.moving = None;
            recovery.cover = None;
            match moved {
                Ok(kept) => {
                    recovery.open = false;
                    recovery.found(ctx, None);
                    let mut said = "Ruca begins with no chats.".to_owned();
                    // It may have been gone.
                    if kept.exists() {
                        let name = kept.file_name().unwrap_or_default().display();
                        let folder = kept.parent().unwrap_or(&kept).display();
                        said += &format!(" The damaged file is now {name} in {folder}.");
                    }
                    toast::warning(ctx, said);
                }
                Err(e) => {
                    recovery.failed = Some(e.to_string());
                    recovery.look(ctx, &self.sessions, None);
                }
            }
        }
        let Some(cover) = recovery.cover else {
            return false;
        };
        // Closing asks about unsaved files, which is for the pages.
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.next = Some(Navigation::Close);
        }
        // Another start gets its answer meanwhile, and what it opens waits.
        self.later_launches(ctx);
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(ui.available_height() / 3.);
            ui.vertical_centered(|ui| {
                crate::motion::spinner(ui);
                ui.add_space(8.);
                ui.label(cover);
                ui.weak("This can take a moment when there are many.");
            });
        });
        true
    }

    pub(crate) fn chat_recovery(&mut self, ctx: &egui::Context) {
        let recovery = &mut self.chat_recovery;
        if toast::acted(ctx, NOTICE) {
            recovery.open = recovery.trouble.is_some();
            recovery.failed = None;
        }
        let quiet = |since: Duration| recovery.looked.is_none_or(|at| at.elapsed() >= since);
        let due = if recovery.trouble.is_none() {
            chat_troubles_met() != recovery.met && quiet(LOOK_AGAIN)
        } else {
            !recovery.open && quiet(REMIND)
        };
        if due && recovery.looking.is_none() {
            recovery.look(ctx, &self.sessions, None);
        }
        // The notice says it, once for all that failed. A form shows its own error.
        if self.form.is_none()
            && self.prompt.is_none()
            && (recovery.trouble.is_some() || recovery.looking.is_some())
            && self
                .error
                .as_ref()
                .is_some_and(|e| e.contains(CHATS_UNUSABLE))
        {
            self.error = None;
            if !recovery.open && !toast::showing(ctx, NOTICE) {
                recovery.remind(ctx);
            }
        }
        self.chat_dialog(ctx);
    }

    fn chat_dialog(&mut self, ctx: &egui::Context) {
        let recovery = &mut self.chat_recovery;
        let Some(trouble) = recovery.trouble.as_ref().filter(|_| recovery.open) else {
            return;
        };
        let busy = recovery.looking.is_some();
        let (mut close, mut again, mut aside, mut restart) = (false, false, false, false);
        let modal = egui::Modal::new("chat-recovery".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 470.0);
                ui.heading(CHATS_UNUSABLE);
                controls::dialog_body(ui, 135.0, |ui| {
                    ui.monospace(trouble.path.display().to_string());
                    ui.label(&trouble.reason);
                    if trouble.damaged {
                        ui.label("This file holds your chats with their queued messages, your bots with their items and memory, group rooms, automations, and the accounts and webhooks set up for them.");
                        ui.label("Ruca can set it aside and begin with an empty file. All of that is then missing from Ruca, and no automation runs any more. Nothing is deleted: the damaged file and the files attached in your chats stay in the same folder under a name with today's date.");
                    }
                    ui.label("Project folders, worktrees and terminals are not affected. Neither are the sessions that the agents keep themselves, which Agents in the right sidebar lists.");
                });
                if let Some(failed) = &recovery.failed {
                    controls::dialog_error(ui, failed);
                }
                ui.add_space(8.);
                ui.horizontal_wrapped(|ui| {
                    close = ui.button("Cancel").clicked();
                    again = ui
                        .add_enabled(!busy, egui::Button::new("Check again"))
                        .clicked();
                    let name = trouble.path.file_name().unwrap_or_default().display();
                    let label = format!("Set {name} aside and start empty");
                    aside = trouble.damaged
                        && controls::destructive_button(ui, !busy, &label).clicked();
                    restart = trouble.reason.contains(RESTART)
                        && controls::primary_button(ui, !busy, RESTART).clicked();
                });
            });
        if aside {
            recovery.failed = None;
            recovery.cover = Some("Setting the damaged file aside…");
            // These two stay open between looks, and would go on with the old file.
            *chat::shared_connection(ctx).lock() = Default::default();
            self.chat_completions = Default::default();
            let sessions = self.sessions.clone();
            recovery.moving = Some(Job::start(ctx, move || sessions.set_chats_aside()));
        } else if again {
            recovery.failed = None;
            recovery.look(ctx, &self.sessions, Some("Opening your chats…"));
        } else if close || restart || modal.should_close() {
            recovery.open = false;
            recovery.remind(ctx);
        }
        if restart && self.next.is_none() {
            self.next = Some(Navigation::Restart);
        }
    }
}

#[cfg(test)]
mod tests;
