//! The card over the composer when the agent of the chat is not signed in: its own sign-in in a
//! terminal, and the message once more after that. It looks like the one of a usage limit.
use super::{Job, Provider, Store, Uuid, appearance, usage_limit::card};
use eframe::egui::{self, RichText};
use ruca_sessions::chat::signed_out::{SignIn, SignedOut};
use std::io;

#[derive(Default)]
pub(super) struct Lost {
    pub(super) shown: Option<SignedOut>,
    /// Gives the sign-in to open, if that was asked for.
    work: Option<Job<Option<SignIn>>>,
    asked: Option<SignedOut>,
    /// The turn an action failed on, and why.
    failed: Option<(SignedOut, String)>,
}

impl Lost {
    pub(super) fn waiting(&self) -> bool {
        self.work.is_some()
    }

    /// Whether the card tells of this turn, for a chat that is shown up to its end.
    pub(super) fn ended(&self, turn: Uuid) -> bool {
        self.shown.as_ref().is_some_and(|lost| lost.ended(turn))
    }

    /// What an action that just ended came to: the chat is read again then.
    pub(super) fn poll(&mut self) -> Option<Option<SignIn>> {
        let result = self.work.as_ref().and_then(Job::poll)?;
        self.work = None;
        let asked = self.asked.take();
        Some(result.unwrap_or_else(|error| {
            self.failed = asked.map(|lost| (lost, error.to_string()));
            None
        }))
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        sessions: &Store,
        chat: Option<Uuid>,
        agent: Provider,
        enabled: bool,
    ) {
        let Some(lost) = self.shown.clone().filter(|l| Some(l.chat) == chat) else {
            return;
        };
        let p = appearance::palette(ui);
        let mut again = None;
        card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("{agent:?} is not signed in")).strong());
                let hint = "Sign in, then send your message again.";
                ui.label(RichText::new(hint).color(p.muted_foreground));
                ui.add_enabled_ui(!self.waiting(), |ui| {
                    let hint = format!("Opens {agent:?}'s own sign-in in a new terminal.");
                    let sign_in = ui.small_button("Sign in in a terminal…");
                    if sign_in.on_hover_text(hint).clicked() {
                        again = Some(false);
                    }
                    if lost.resendable && enabled {
                        let hint = "Sends your message once more. If the agent had begun with it, \
                            Ruca asks it to go on.";
                        if ui.small_button("Try again").on_hover_text(hint).clicked() {
                            again = Some(true);
                        }
                    }
                });
            });
            if !lost.said.is_empty() {
                ui.label(RichText::new(&lost.said).color(p.muted_foreground));
            }
            if let Some((_, why)) = self.failed.as_ref().filter(|(of, _)| *of == lost) {
                ui.colored_label(p.destructive, why);
            }
        });
        ui.add_space(6.0);
        if let Some(again) = again {
            self.failed = None;
            self.asked = Some(lost.clone());
            let sessions = sessions.clone();
            self.work = Some(Job::start(ui.ctx(), move || -> io::Result<_> {
                let chats = sessions.chats()?.attended();
                if !again {
                    return chats.sign_in(lost.chat).map(Some);
                }
                chats.send_after_sign_in(&lost, &ruca_workspace::program::path()?)?;
                Ok(None)
            }));
        }
    }
}

#[cfg(test)]
mod tests;
