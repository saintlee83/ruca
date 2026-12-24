//! What becomes of a message on its way to the agent when it cannot go.
use super::Uuid;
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

#[cfg(test)]
mod tests;
