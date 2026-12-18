use super::read_prompt;
use clap::Subcommand;
use ruca_sessions::{Uuid, chat::Chats};
use serde_json::json;
use std::io;

#[derive(Subcommand)]
pub enum Action {
    Add {
        chat: Uuid,
        /// Include a completed PNG or JPEG attachment from this chat.
        #[arg(long = "attach-image")]
        images: Vec<Uuid>,
        #[arg(long)]
        prompt: Option<String>,
    },
    List {
        chat: Uuid,
    },
    /// Show the messages, edit holds and current delivery version in one snapshot.
    Review {
        chat: Uuid,
    },
    /// Pause queued delivery without stopping an active turn.
    Pause {
        chat: Uuid,
        #[arg(long)]
        version: String,
    },
    /// Resume the reviewed queue, preserving each individual edit hold.
    Resume {
        chat: Uuid,
        #[arg(long)]
        version: String,
    },
    /// Show edit holds and deadlines without revealing editor IDs.
    Holds {
        chat: Uuid,
    },
    /// Temporarily reserve one pending message against edits and dispatch.
    Hold {
        chat: Uuid,
        id: Uuid,
        #[arg(value_enum)]
        action: ruca_sessions::chat::queued::EditAction,
        #[arg(long)]
        revision: u32,
        #[arg(long)]
        edit_id: Uuid,
    },
    /// Move a queued prompt before another message, or to the end.
    Move {
        chat: Uuid,
        id: Uuid,
        #[arg(long)]
        revision: u32,
        #[arg(long, conflicts_with = "end", required_unless_present = "end")]
        before: Option<Uuid>,
        #[arg(long)]
        end: bool,
    },
    Edit {
        #[arg(long)]
        edit_id: Option<Uuid>,
        chat: Uuid,
        id: Uuid,
        #[arg(long)]
        revision: u32,
        #[arg(long)]
        prompt: Option<String>,
    },
    Remove {
        #[arg(long)]
        edit_id: Option<Uuid>,
        chat: Uuid,
        id: Uuid,
        #[arg(long)]
        revision: u32,
    },
    Send {
        chat: Uuid,
        id: Uuid,
        #[arg(long)]
        revision: u32,
    },
}
pub fn run(chats: &Chats, a: Action) -> io::Result<()> {
    let result = match a {
        Action::Add {
            chat,
            prompt,
            images,
        } => json!(chats.queue_add_with_images(chat, read_prompt(prompt)?, &images)?),
        Action::List { chat } => json!(chats.queue_list(chat)?),
        Action::Review { chat } => json!(chats.queue_review(chat)?),
        Action::Pause { chat, version } => json!(chats.set_queue_paused(chat, true, &version)?),
        Action::Resume { chat, version } => json!(chats.set_queue_paused(chat, false, &version)?),
        Action::Holds { chat } => json!(chats.queue_holds(chat)?),
        Action::Hold {
            chat,
            id,
            action,
            revision,
            edit_id,
        } => json!({"hold":chats.queue_hold(chat,id,revision,edit_id,action)?}),
        Action::Move {
            chat,
            id,
            revision,
            before,
            ..
        } => json!({"moved":id,"revision":chats.queue_move(chat,id,revision,before)?}),
        Action::Edit {
            edit_id,
            chat,
            id,
            revision,
            prompt,
        } => {
            let text = Some(read_prompt(prompt)?);
            if let Some(key) = edit_id {
                chats.queue_edit_held(chat, id, revision, key, text)?;
            } else {
                chats.queue_edit(chat, id, revision, text)?;
            }
            json!({"edited":id})
        }
        Action::Remove {
            chat,
            id,
            revision,
            edit_id,
        } => {
            if let Some(key) = edit_id {
                chats.queue_edit_held(chat, id, revision, key, None)?;
            } else {
                chats.queue_edit(chat, id, revision, None)?;
            }
            json!({"removed":id})
        }
        Action::Send { chat, id, revision } => {
            json!({"turn":chats.queue_send(chat,id,revision,&std::env::current_exe()?)?})
        }
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
