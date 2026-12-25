//! What becomes of a message on its way to the agent when it cannot go.
use super::{Chat, Job, Uuid, egui};
use ruca_sessions::{Store, chat::Chats};
use std::io;

/// Two agents that write to one session would lose each other's turns.
pub(super) fn not_in_cli(chats: &Chats, chat: Uuid) -> io::Result<()> {
    if chats.linked_cli(chat, &chats.info(chat)?.cwd)? {
        return Err(io::Error::other(
            "This chat is open in its CLI. Exit the CLI there, then choose Retry to send the queued messages.",
        ));
    }
    Ok(())
}

pub(super) const INTERRUPT: &str = "Interrupt & send";
pub(super) const INTERRUPT_HINT: &str = "Stop the agent's current turn and send this message now";

/// Stops the turn `turn` for a message that was just queued. If that fails, the message waits in
/// the queue like any other.
pub(super) fn interrupt(
    ctx: &egui::Context,
    sessions: &Store,
    chat: Uuid,
    message: Uuid,
    turn: Uuid,
) -> io::Result<()> {
    let stopped = sessions
        .chats()
        .and_then(|chats| chats.queue_interrupt(chat, message, turn))
        .map_err(|e| io::Error::other(format!("The agent was not stopped: {e}")))?;
    if !stopped {
        crate::toast::info(
            ctx,
            "The agent had already begun another turn. Your message goes after it.",
        );
    }
    Ok(())
}

/// Whether the key of Cmd/Ctrl+Enter is held alone for the composer `field`, or for a pane that
/// is `active` while nothing has the keyboard. It takes a moment, so that Cmd+C does not show it.
pub(super) fn chord_held(ui: &egui::Ui, field: egui::Id, active: bool) -> bool {
    let held = ui.input(|i| i.focused && i.modifiers.command_only() && i.keys_down.is_empty())
        && ui
            .memory(|m| m.focused())
            .map_or(active, |focused| focused == field);
    let id = field.with("chord-held");
    ui.ctx().animate_bool_with_time(id, held, 0.15) >= 1.
}

impl Chat {
    /// Whether Cmd/Ctrl+Enter stops the running turn for what is written. A turn that takes
    /// messages is steered instead.
    pub(super) fn interrupts(&self) -> bool {
        self.queue_state.interruptible.is_some()
            && self.steerable().is_none()
            && self.editing.is_none()
            && !self.goal_mode
    }

    /// Has `message` sent next in place of the turn `turn`. The composer stays open meanwhile.
    pub(super) fn interrupt(
        &mut self,
        ctx: &egui::Context,
        sessions: &Store,
        message: Uuid,
        turn: Uuid,
    ) {
        if let Some(chat) = self.current {
            let (ui, sessions) = (ctx.clone(), sessions.clone());
            let job = Job::start(ctx, move || interrupt(&ui, &sessions, chat, message, turn));
            self.stopping = Some((chat, job));
            self.held = false;
        }
    }

    pub(super) fn send_failed(
        &mut self,
        ctx: &egui::Context,
        conversation: Option<Uuid>,
        error: String,
    ) {
        if conversation != self.current {
            let name = self.named(conversation);
            crate::toast::info(
                ctx,
                format!("Your message in {name} was not sent. Open that chat to see why."),
            );
        }
        self.failed.insert(conversation, error);
    }

    /// A chat that is not on screen, as a notice names it.
    fn named(&self, conversation: Option<Uuid>) -> String {
        let row = self.list.iter().find(|c| Some(c.id) == conversation);
        match row.and_then(|c| c.title.as_deref()) {
            Some(title) => format!("“{title}”"),
            None if conversation.is_none() => "the new chat".to_owned(),
            None => "another chat".to_owned(),
        }
    }

    /// A turn that just started may take a moment until it can be told to stop.
    pub(super) fn stop_turn(&mut self, ctx: &egui::Context, sessions: &Store) {
        if let Some(id) = self.current {
            let sessions = sessions.clone();
            let job = Job::start(ctx, move || sessions.chats()?.cancel(id));
            self.stopping = Some((id, job));
        }
    }

    pub(super) fn poll_stop(&mut self, ctx: &egui::Context) {
        if let Some((id, job)) = &self.stopping
            && let Some(result) = job.poll()
        {
            match result {
                Err(e) if self.current == Some(*id) => self.error = Some(e.to_string()),
                Err(_) => crate::toast::info(
                    ctx,
                    format!(
                        "The agent in {} was not stopped. Open that chat to try again.",
                        self.named(Some(*id))
                    ),
                ),
                Ok(()) => {}
            }
            self.stopping = None;
            self.updated = None;
        }
    }
}

#[cfg(test)]
mod tests;
