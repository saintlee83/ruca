//! The first message to a bot chosen in the composer, with the files and pictures it has.
use super::pictures::{self, File, Note};
use ruca_sessions::{Uuid, chat::Chats};
use std::{io, path::Path};

/// Gives the chat of the bot's new task. A message that is not sent leaves none, and no file.
pub(super) fn send(
    chats: &Chats,
    bot: Uuid,
    prompt: String,
    (mentions, copies): (&str, Vec<File>),
    picks: Vec<(File, Vec<Note>)>,
    worker: &Path,
) -> io::Result<Uuid> {
    let mut title = prompt.clone();
    if title.trim().is_empty() {
        let files = copies.iter().chain(picks.iter().map(|(file, _)| file));
        let names: Vec<_> = files.map(|file| file.name.as_str()).collect();
        title = names.join(", ");
    }
    let task = chats.run_task_with(bot, &title, |chat| {
        pictures::deliver(
            chats,
            chat,
            prompt,
            (mentions, copies),
            picks,
            false,
            worker,
        )
    });
    task.map(|(chat, _)| chat)
}

#[cfg(all(test, unix))]
mod tests;
