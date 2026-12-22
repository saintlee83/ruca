use clap::{Args, Subcommand};
use ruca_sessions::{
    Uuid,
    chat::{
        Chats,
        groups::{Audience, Message},
    },
};
use std::{collections::BTreeSet, env, io};

#[derive(Args)]
pub struct Room {
    pub group: Uuid,
    /// Defaults to the group's original room.
    #[arg(long)]
    thread: Option<Uuid>,
}

#[derive(Subcommand)]
pub enum GroupCommand {
    /// Create a group with 1–32 local member bots (repeat --bot).
    Create {
        #[arg(long)]
        name: String,
        #[arg(long, required = true)]
        bot: Vec<Uuid>,
    },
    /// Assign a sidebar order to this group at its reviewed revision.
    Reorder {
        group: Uuid,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        sidebar_order: u32,
    },
    /// Remove a reviewed group only if it has no discussions, threads or worker chats.
    DeleteEmpty {
        group: Uuid,
        #[arg(long)]
        revision: u64,
    },
    /// List groups by sidebar order, using the UUID to break ties.
    List {
        #[arg(long)]
        after: Option<Uuid>,
        #[arg(long, default_value_t = 25)]
        limit: u16,
    },
    /// Inspect the current membership and revision.
    Show { group: Uuid },
    /// Rename or replace the complete local roster at the selected revision.
    Update {
        group: Uuid,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        bot: Vec<Uuid>,
    },
    /// Create a separate room with fresh conversations for its members.
    NewThread {
        group: Uuid,
        #[arg(long)]
        title: String,
    },
    /// Change only the selected thread's title at the displayed thread revision.
    RenameThread {
        group: Uuid,
        #[arg(long)]
        thread: Uuid,
        #[arg(long)]
        expected_revision: u64,
        #[arg(long)]
        title: String,
    },
    /// Read a single member's full reply and turn status by the operation ID from read.
    TurnRows {
        #[command(flatten)]
        room: Room,
        #[arg(long)]
        operation_id: Uuid,
        #[arg(long)]
        after: Option<u32>,
        #[arg(long, default_value_t = 20)]
        limit: u16,
    },
    /// List rooms by UUID.
    Threads {
        group: Uuid,
        #[arg(long)]
        after: Option<Uuid>,
        #[arg(long, default_value_t = 25)]
        limit: u16,
    },
    /// Read owner posts and real member turn states and answers.
    Read {
        #[command(flatten)]
        room: Room,
        #[arg(long)]
        before: Option<u64>,
        #[arg(long, default_value_t = 10)]
        limit: u16,
    },
    /// Post as the owner and run only the selected local recipients.
    Send {
        #[command(flatten)]
        room: Room,
        #[arg(long)]
        revision: u64,
        #[arg(long)]
        request_id: Uuid,
        #[arg(long,required_unless_present_any=["all","note"],conflicts_with_all=["all","note"])]
        to: Vec<Uuid>,
        #[arg(long, conflicts_with = "note")]
        all: bool,
        #[arg(long)]
        note: bool,
        /// Include the selected same-room post and excerpts of its completed replies as quoted context.
        #[arg(long)]
        reply_to: Option<u64>,
        #[arg(long)]
        text: Option<String>,
        #[arg(long)]
        wait: bool,
    },
    /// Stop the selected post's still-active turns, optionally for just one recipient.
    Stop {
        #[command(flatten)]
        room: Room,
        #[arg(long)]
        post: u64,
        #[arg(long)]
        bot: Option<Uuid>,
    },
}
pub fn run(chats: &Chats, cmd: GroupCommand) -> io::Result<()> {
    match cmd {
        GroupCommand::Create { name, bot } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.create_group(&name, &bot)?)?
        ),
        GroupCommand::Reorder {
            group,
            revision,
            sidebar_order,
        } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.reorder_group(group, revision, sidebar_order)?)?
        ),
        GroupCommand::DeleteEmpty { group, revision } => {
            chats.delete_empty_group(group, revision)?;
            println!("{}", serde_json::json!({"deleted":group}));
        }
        GroupCommand::List { after, limit } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.groups(after, limit)?)?
        ),
        GroupCommand::Show { group } => {
            println!("{}", serde_json::to_string_pretty(&chats.group(group)?)?)
        }
        GroupCommand::Update {
            group,
            revision,
            name,
            bot,
        } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.update_group(
                group,
                revision,
                name.as_deref(),
                &bot
            )?)?
        ),
        GroupCommand::NewThread { group, title } => {
            println!("{}", chats.new_group_room(group, &title)?)
        }
        GroupCommand::RenameThread {
            group,
            thread,
            expected_revision,
            title,
        } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.rename_group_thread(
                group,
                thread,
                expected_revision,
                &title
            )?)?
        ),
        GroupCommand::TurnRows {
            room,
            operation_id,
            after,
            limit,
        } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.group_turn_rows(
                room.group,
                room.thread,
                operation_id,
                after,
                limit
            )?)?
        ),
        GroupCommand::Threads {
            group,
            after,
            limit,
        } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.group_rooms(group, after, limit)?)?
        ),
        GroupCommand::Read {
            room,
            before,
            limit,
        } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.group_history(
                room.group,
                room.thread,
                before,
                limit
            )?)?
        ),
        GroupCommand::Stop { room, post, bot } => println!(
            "{}",
            chats.stop_group_post(room.group, room.thread, post, bot)?
        ),
        GroupCommand::Send {
            room,
            revision,
            request_id,
            to,
            all,
            note,
            reply_to,
            text,
            wait,
        } => {
            let audience = if all {
                Audience::All
            } else if note {
                Audience::OwnerNote
            } else {
                let n = to.len();
                let ids: BTreeSet<_> = to.into_iter().collect();
                if ids.len() != n {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Specify each recipient once",
                    ));
                }
                Audience::Bots(ids)
            };
            let msg = Message {
                group: room.group,
                room: room.thread,
                revision,
                request: request_id,
                text: super::read_prompt(text)?,
                reply_to,
                audience,
            };
            let mut post = chats.post_group(msg, &env::current_exe()?)?;
            if wait {
                for r in &post.replies {
                    if matches!(r.state.as_str(), "running" | "queued") {
                        super::wait_turn(chats, r.chat.parse().map_err(io::Error::other)?, r.turn)?;
                    }
                }
                post = chats
                    .group_history(room.group, room.thread, Some(post.sequence + 1), 1)?
                    .pop()
                    .ok_or_else(|| io::Error::other("Group post is missing"))?;
            }
            println!("{}", serde_json::to_string_pretty(&post)?);
            if wait && post.replies.iter().any(|r| r.state != "completed") {
                return Err(io::Error::other("A selected group turn did not complete"));
            }
        }
    }
    Ok(())
}
