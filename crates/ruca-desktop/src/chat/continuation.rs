//! Continue submits a verified interruption, never the contents of the
//! composer. Its error and retry are owned by the cut, not by a draft.

use super::{Conversation, Job, Store, Turn, Uuid, egui};
use ruca_sessions::chat::InterruptedTurn;

#[cfg(test)]
type Dispatch =
    std::sync::Arc<dyn Fn(&InterruptedTurn) -> std::io::Result<Option<u64>> + Send + Sync>;

#[derive(Default)]
pub(super) struct Continuation {
    pending: Option<(InterruptedTurn, Job<Option<u64>>)>,
    accepted: Option<InterruptedTurn>,
    failed: Option<InterruptedTurn>,
    #[cfg(test)]
    dispatch: Option<Dispatch>,
}

impl Continuation {
    pub fn waiting(&self) -> bool {
        self.pending.is_some()
    }

    /// A received answer refreshes the transcript, even when another client
    /// took the turn first. Do not touch a newly selected conversation.
    pub fn poll(&mut self, current: Option<Uuid>) -> Option<bool> {
        let result = self.pending.as_ref()?.1.poll()?;
        let (cut, _) = self.pending.take().unwrap();
        if current != Some(cut.chat()) {
            return None;
        }
        let accepted = matches!(result, Ok(Some(_)));
        if accepted {
            self.accepted = Some(cut);
        } else if result.is_err() {
            self.failed = Some(cut);
        }
        Some(accepted)
    }

    pub fn offer(
        &mut self,
        owner: Option<&Conversation>,
        turn: Option<&Turn>,
        thread: Option<&str>,
    ) -> Option<InterruptedTurn> {
        let cut = owner
            .zip(turn)
            .zip(thread)
            .and_then(|((chat, turn), thread)| InterruptedTurn::new(chat, turn, thread));
        if cut != self.failed {
            self.failed = None;
        }
        if cut != self.accepted {
            self.accepted = None;
        }
        cut.filter(|_| !self.waiting() && self.accepted.is_none())
    }

    pub fn dismiss(&mut self) {
        self.failed = None;
    }

    pub fn row(
        &self,
        ui: &mut egui::Ui,
        turn: &Turn,
        last: Option<u64>,
        offer: Option<&InterruptedTurn>,
    ) -> bool {
        let hint = "Continue after checking whether the last step finished. Your draft stays here.";
        ui.push_id(("continue", turn.session), |ui| {
            ui.horizontal(|ui| {
                let status = ui.label(egui::RichText::new("Interrupted").size(12.).weak());
                if let Some(reason) = &turn.error {
                    status.on_hover_text(reason);
                }
                if last != Some(turn.number) {
                    return false;
                }
                if self
                    .pending
                    .as_ref()
                    .is_some_and(|(cut, _)| cut.number() == turn.number)
                {
                    ui.label(egui::RichText::new("Continuing…").weak());
                }
                offer.is_some_and(|cut| cut.number() == turn.number)
                    && ui.small_button("Continue").on_hover_text(hint).clicked()
            })
            .inner
        })
        .inner
    }

    pub fn notice(&mut self, ui: &mut egui::Ui, cut: &InterruptedTurn) -> bool {
        if self.failed.as_ref() != Some(cut) {
            return false;
        }
        ui.push_id(("continue-error", cut.number()), |ui| {
            ui.colored_label(
                ui.visuals().error_fg_color,
                "Couldn't continue this chat. Try again, or send a message.",
            );
            ui.horizontal(|ui| {
                let retry = ui
                    .small_button("Retry")
                    .on_hover_text("Retry Continue and keep this draft.")
                    .clicked();
                if ui.small_button("Dismiss").clicked() {
                    self.dismiss();
                }
                retry
            })
            .inner
        })
        .inner
    }

    pub fn start(&mut self, ctx: &egui::Context, sessions: &Store, cut: InterruptedTurn) {
        if self.waiting() || self.accepted.as_ref() == Some(&cut) {
            return;
        }
        self.dismiss();
        let store = sessions.clone();
        let target = cut.clone();
        #[cfg(test)]
        let dispatch = self.dispatch.clone();
        let request = Job::start(ctx, move || {
            #[cfg(test)]
            if let Some(dispatch) = dispatch {
                return dispatch(&target);
            }
            store
                .chats()?
                .attended()
                .continue_interrupted(&target, &std::env::current_exe()?)
        });
        self.pending = Some((cut, request));
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests;
