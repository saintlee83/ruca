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

impl Chat {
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
