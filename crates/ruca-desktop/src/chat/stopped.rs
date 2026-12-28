//! Orca's offer at the start to resume the chats that stopped before finishing. Nothing is sent
//! until the user asks, and closing the offer keeps it for the next start.
use super::transcript::local_time;
use crate::{Desktop, controls, job::Job, theme, toast};
use eframe::egui::{self, RichText};
use ruca_sessions::chat::stopped::StoppedChat;

const OFFER: &str = "stopped-chats";
const RESUME: &str = "resume-stopped-chats";
const DETAILS: &str = "review-stopped-chats";

struct Row {
    stopped: StoppedChat,
    picked: bool,
    failed: bool,
}

struct Work {
    resuming: bool,
    /// How many chats go on, and the ones an action failed for.
    job: Job<(usize, Vec<StoppedChat>)>,
}

#[derive(Default)]
pub(crate) struct Stopped {
    looked: bool,
    scan: Option<Job<Vec<StoppedChat>>>,
    rows: Vec<Row>,
    open: bool,
    work: Option<Work>,
}

fn chats(count: usize) -> String {
    format!("{count} {}", if count == 1 { "chat" } else { "chats" })
}

impl Desktop {
    pub(crate) fn stopped_chats(&mut self, ctx: &egui::Context) {
        if !self.stopped.looked {
            self.stopped.looked = true;
            let (sessions, store) = (self.sessions.clone(), self.store.clone());
            self.stopped.scan = Some(Job::start(ctx, move || {
                sessions.stopped_chats(&store.archived_paths()?)
            }));
        }
        if let Some(found) = self.stopped.scan.as_ref().and_then(Job::poll) {
            self.stopped.scan = None;
            match found {
                Ok(found) => self.offer_stopped(ctx, found),
                Err(e) => {
                    self.error = Some(format!("Ruca couldn't look for chats that stopped: {e}"));
                }
            }
        }
        if toast::acted(ctx, RESUME) {
            self.answer_stopped(ctx, true);
        }
        self.stopped.open |= toast::acted(ctx, DETAILS);
        self.finish_stopped(ctx);
        if self.stopped.open {
            self.stopped_dialog(ctx);
        }
    }

    fn offer_stopped(&mut self, ctx: &egui::Context, found: Vec<StoppedChat>) {
        let count = found.len();
        if count == 0 {
            return;
        }
        let row = |stopped| Row {
            stopped,
            picked: true,
            failed: false,
        };
        self.stopped.rows = found.into_iter().map(row).collect();
        toast::card(
            ctx,
            OFFER,
            format!("{} stopped before finishing.", chats(count)),
            "Resuming won’t send your prompts again.",
            Some((
                if count == 1 { "Resume" } else { "Resume all" }.to_owned(),
                RESUME,
            )),
            toast::Card {
                quiet: Some(("Details".to_owned(), DETAILS)),
                ..Default::default()
            },
            f64::INFINITY,
        );
    }

    /// Resumes or dismisses the picked chats.
    fn answer_stopped(&mut self, ctx: &egui::Context, resume: bool) {
        let picked = self.stopped.rows.iter().filter(|row| row.picked);
        let picked: Vec<_> = picked.map(|row| row.stopped.clone()).collect();
        if self.stopped.work.is_some() || picked.is_empty() {
            return;
        }
        let sessions = self.sessions.clone();
        self.stopped.work = Some(Work {
            resuming: resume,
            job: Job::start(ctx, move || {
                let (chats, worker) = (
                    sessions.chats()?.attended(),
                    ruca_workspace::program::path()?,
                );
                let (mut resumed, mut failed) = (0, vec![]);
                for stopped in picked {
                    let done = if resume {
                        // None is a chat that went on without this: nothing is left to resume.
                        chats
                            .continue_interrupted(&stopped.cut, &worker)
                            .map(|turn| resumed += usize::from(turn.is_some()))
                    } else {
                        chats.dismiss_stopped(&stopped.cut)
                    };
                    if done.is_err() {
                        failed.push(stopped);
                    }
                }
                Ok((resumed, failed))
            }),
        });
    }

    fn finish_stopped(&mut self, ctx: &egui::Context) {
        let Some(result) = self.stopped.work.as_ref().and_then(|work| work.job.poll()) else {
            return;
        };
        self.stopped.work = None;
        let rows = &mut self.stopped.rows;
        match result {
            Ok((resumed, failed)) => {
                rows.retain_mut(|row| {
                    row.failed = failed.iter().any(|f| f.cut == row.stopped.cut);
                    row.failed || !row.picked
                });
                self.stopped.open &= !rows.is_empty();
                self.stopped.open |= !failed.is_empty();
                if resumed > 0 {
                    toast::info(ctx, format!("Resumed {}", chats(resumed)));
                }
            }
            Err(_) => {
                rows.iter_mut().for_each(|row| row.failed = row.picked);
                self.stopped.open = true;
            }
        }
    }

    fn stopped_dialog(&mut self, ctx: &egui::Context) {
        let p = theme::palette(ctx);
        let now = jiff::Zoned::now();
        let working = self.stopped.work.as_ref().map(|work| work.resuming);
        let rows = &mut self.stopped.rows;
        let mut answer = None;
        let modal = egui::Modal::new(egui::Id::new(DETAILS))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 440.0);
                let title = format!("{} stopped before finishing", chats(rows.len()));
                ui.label(RichText::new(title).size(16.0).strong());
                ui.weak(
                    "The computer restarted, you logged out, or the agent’s process ended. \
                    Resuming won’t send your prompts again.",
                );
                ui.add_space(8.0);
                ui.add_enabled_ui(working.is_none(), |ui| {
                    egui::ScrollArea::vertical()
                        .max_height((ctx.screen_rect().height() - 300.0).clamp(80.0, 330.0))
                        .show(ui, |ui| {
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                            for row in rows.iter_mut() {
                                let chat = &row.stopped.chat;
                                let title = chat.title.as_deref().unwrap_or("Untitled chat");
                                let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
                                ui.checkbox(&mut row.picked, title);
                                let place = chat.cwd.file_name().unwrap_or(chat.cwd.as_os_str());
                                let mut detail =
                                    format!("{:?} · {}", chat.provider, place.to_string_lossy());
                                if let Some((sent, _)) = local_time(row.stopped.sent_ms, &now) {
                                    detail = format!("{detail} · {sent}");
                                }
                                ui.weak(detail)
                                    .on_hover_text(chat.cwd.display().to_string());
                                if row.failed {
                                    ui.colored_label(
                                        p.destructive,
                                        "That didn’t work. Try again, or open the chat.",
                                    );
                                }
                            }
                        });
                });
                ui.add_space(8.0);
                let picked = rows.iter().filter(|row| row.picked).count();
                let all = if picked == rows.len() {
                    "all"
                } else {
                    "selected"
                };
                let ready = working.is_none() && picked > 0;
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let resume = match working {
                            Some(true) => "Resuming…".to_owned(),
                            _ => format!("Resume {all}"),
                        };
                        if controls::primary_button(ui, ready, &resume).clicked() {
                            answer = Some(true);
                        }
                        if controls::ghost_button(ui, ready, &format!("Dismiss {all}")).clicked() {
                            answer = Some(false);
                        }
                        if controls::ghost_button(ui, true, "Close").clicked() {
                            ui.close();
                        }
                    });
                });
            });
        if modal.should_close() {
            self.stopped.open = false;
        }
        if let Some(resume) = answer {
            self.answer_stopped(ctx, resume);
        }
    }
}

#[cfg(test)]
mod tests;
