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
        chat: Uuid,
        id: Uuid,
        #[arg(long)]
        revision: u32,
        #[arg(long)]
        prompt: Option<String>,
    },
    Remove {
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
        Action::Move {
            chat,
            id,
            revision,
            before,
            ..
        } => json!({"moved":id,"revision":chats.queue_move(chat,id,revision,before)?}),
        Action::Edit {
            chat,
            id,
            revision,
            prompt,
        } => {
            chats.queue_edit(chat, id, revision, Some(read_prompt(prompt)?))?;
            json!({"edited":id})
        }
        Action::Remove { chat, id, revision } => {
            chats.queue_edit(chat, id, revision, None)?;
            json!({"removed":id})
        }
        Action::Send { chat, id, revision } => {
            json!({"turn":chats.queue_send(chat,id,revision,&std::env::current_exe()?)?})
        }
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
