//! What becomes of a message on its way to the agent when it cannot go.
use super::{Chat, Uuid, egui};
use ruca_sessions::chat::Chats;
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
            let row = self.list.iter().find(|c| Some(c.id) == conversation);
            let name = match row.and_then(|c| c.title.as_deref()) {
                Some(title) => format!("“{title}”"),
                None if conversation.is_none() => "the new chat".to_owned(),
                None => "another chat".to_owned(),
            };
            crate::toast::info(
                ctx,
                format!("Your message in {name} was not sent. Open that chat to see why."),
            );
        }
        self.failed.insert(conversation, error);
    }
}

#[cfg(test)]
mod tests;
