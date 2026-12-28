//! Orca's usage-limit card over the composer: when the agent is back, and whether this chat
//! continues by itself then.
use super::{Job, Provider, Store, Uuid, appearance, transcript::local_time};
use crate::sidebar::now_ms;
use eframe::egui::{self, Frame, Margin, RichText};
use ruca_sessions::chat::limits::UsageLimit;
use std::{io, time::Duration};

const FAILED: &str = "Couldn't continue this chat. Try again, or send a message.";

#[derive(Default)]
pub(super) struct Limit {
    pub(super) shown: Option<UsageLimit>,
    work: Option<Job<()>>,
    /// The limit an action failed on, and what to say about it.
    failed: Option<(UsageLimit, &'static str)>,
    asked: Option<(UsageLimit, &'static str)>,
}

enum Action {
    Schedule(bool),
    Continue,
}

impl Limit {
    pub(super) fn waiting(&self) -> bool {
        self.work.is_some()
    }

    /// Whether an action just ended, so that the chat is read again.
    pub(super) fn poll(&mut self) -> bool {
        let Some(result) = self.work.as_ref().and_then(Job::poll) else {
            return false;
        };
        self.work = None;
        self.failed = self.asked.take().filter(|_| result.is_err());
        true
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        sessions: &Store,
        chat: Option<Uuid>,
        agent: Provider,
        enabled: bool,
        every: bool,
    ) {
        let Some(limit) = self.shown.clone().filter(|l| Some(l.chat) == chat) else {
            return;
        };
        let now = now_ms();
        let ready = limit.ready(now);
        let scheduled = limit.continues(every, now);
        let time = limit
            .resets_ms
            .and_then(|at| local_time(at, &jiff::Zoned::now()));
        let p = appearance::palette(ui);
        let mut action = None;
        Frame::new()
            .fill(p.card)
            .stroke(p.hairline())
            .corner_radius(8)
            .inner_margin(Margin::symmetric(12, 6))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let title = if ready { "is back" } else { "limit hit" };
                    ui.label(RichText::new(format!("{agent:?} {title}")).strong());
                    let faint = |text: String| RichText::new(text).color(p.muted_foreground);
                    match &time {
                        Some((short, full)) if !ready => {
                            let word = if scheduled { "Auto" } else { "Back" };
                            // A time of another day starts with its date.
                            let at = if short.contains(' ') { "" } else { "at " };
                            ui.label(faint(format!("{word} {at}{short}")))
                                .on_hover_text(if scheduled {
                                    format!("Ruca will continue this chat at {full}.")
                                } else {
                                    format!("You can continue at {full}.")
                                });
                        }
                        None => {
                            ui.label(faint("Reset time unknown.".to_owned()));
                        }
                        _ => {}
                    }
                    if !limit.resumable || !enabled {
                        return;
                    }
                    ui.add_enabled_ui(!self.waiting(), |ui| {
                        if ready {
                            let hint = "Asks the agent to continue where it left off.";
                            if ui.small_button("Continue").on_hover_text(hint).clicked() {
                                action = Some(Action::Continue);
                            }
                        }
                        if scheduled {
                            let hint = "Don't continue this chat automatically.";
                            if ui.small_button("Cancel").on_hover_text(hint).clicked() {
                                action = Some(Action::Schedule(false));
                            }
                        } else if !ready && time.is_some() {
                            let hint = "When the limit resets, Ruca asks the agent to resume with \
                                the same models, including for subagents. Ruca has to be open.";
                            if ui
                                .small_button("Auto-continue on reset")
                                .on_hover_text(hint)
                                .clicked()
                            {
                                action = Some(Action::Schedule(true));
                            }
                        }
                    });
                });
                let said = match &self.failed {
                    Some((of, said)) if *of == limit => Some(*said),
                    _ => limit.failed.then_some(FAILED),
                };
                if let Some(said) = said {
                    ui.colored_label(p.destructive, said);
                }
            });
        ui.add_space(6.0);
        if let Some(at) = limit.resets_ms.filter(|_| !ready) {
            // Looked at again each minute, for a clock that was changed or slept.
            let wait = Duration::from_millis(at - now).min(Duration::from_secs(60));
            ui.ctx().request_repaint_after(wait);
        }
        if let Some(action) = action {
            self.start(ui.ctx(), sessions, limit, action);
        }
    }

    fn start(&mut self, ctx: &egui::Context, sessions: &Store, limit: UsageLimit, action: Action) {
        self.failed = None;
        let said = match action {
            Action::Continue => FAILED,
            Action::Schedule(true) => "Couldn't turn on automatic continuation. Try again.",
            Action::Schedule(false) => "Couldn't cancel automatic continuation. Try again.",
        };
        self.asked = Some((limit.clone(), said));
        let sessions = sessions.clone();
        self.work = Some(Job::start(ctx, move || -> io::Result<()> {
            let chats = sessions.chats()?.attended();
            match action {
                Action::Schedule(on) => chats.schedule_after_limit(&limit, on),
                Action::Continue => chats
                    .continue_after_limit(&limit, &ruca_workspace::program::path()?)
                    .map(drop),
            }
        }));
    }
}

#[cfg(test)]
mod tests;
