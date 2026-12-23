use clap::{Args, Subcommand};
use ruca_sessions::{
    Uuid,
    chat::{
        Chats,
        items::{Assignee, Change, LinkKind, Status},
    },
};
use std::io;

fn parse_marks(raw: &str) -> Result<serde_json::Value, String> {
    let marks: serde_json::Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    if !marks.is_object() {
        return Err("Supply a JSON object mapping item numbers to marks.".into());
    }
    Ok(marks)
}

#[derive(Subcommand)]
pub enum ThreadCommand {
    /// Open a fresh blank conversation, reusing an unused blank one when possible.
    New {
        #[arg(long)]
        request_id: Option<Uuid>,
    },
    /// Open a named thread, creating it on the first call.
    Open {
        #[arg(default_value = "home")]
        name: String,
    },
    /// Page through this bot's named threads in name order.
    List {
        #[arg(long)]
        after: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: u16,
    },
}
pub fn thread(chats: &Chats, bot: Uuid, cmd: ThreadCommand) -> io::Result<()> {
    match cmd {
        ThreadCommand::New { request_id } => println!(
            "{}",
            serde_json::to_string_pretty(
                &chats.start_bot_session(bot, request_id.unwrap_or_else(Uuid::new_v4))?
            )?
        ),
        ThreadCommand::Open { name } => println!("{}", chats.open_bot_thread(bot, &name)?),
        ThreadCommand::List { after, limit } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.bot_threads(bot, after.as_deref(), limit)?)?
        ),
    }
    Ok(())
}

#[derive(Args)]
pub struct Retry {
    /// Keep the same UUID and arguments to retry a write.
    #[arg(long)]
    request_id: Option<Uuid>,
    /// Apply only if the owner is still viewing this revision.
    #[arg(long)]
    expected_revision: Option<u64>,
}

#[derive(Subcommand)]
pub enum ItemCommand {
    /// Read owner summaries, counts and a revision for the full board.
    Board {
        #[arg(long = "chat")]
        chats: Vec<Uuid>,
        #[arg(long)]
        closed: bool,
        #[arg(long)]
        before: Option<u64>,
        #[arg(long, default_value_t = 20)]
        limit: u16,
    },
    /// Read one item with the most recent events first.
    Recent {
        number: u64,
        #[arg(long)]
        before: Option<u64>,
        #[arg(long, default_value_t = 20)]
        limit: u16,
    },
    /// Acknowledge the current board revision.
    Opened {
        #[arg(long)]
        board_revision: u64,
    },
    /// Set Needs you read, clear or unread marks by item number and event number.
    Mark {
        /// JSON object mapping each item number to a mark or null to reset.
        #[arg(long, value_name = "JSON", default_value = "{}", value_parser = parse_marks)]
        marks: serde_json::Value,
        /// Remove obsolete marks for these items without removing the items.
        #[arg(long, value_name = "ITEM")]
        prune: Vec<String>,
        /// Hide earlier Activity entries through the selected event, e.g. e41.
        #[arg(long)]
        cleared_through: Option<String>,
    },
    /// Transfer responsibility to the owner or a bot. Another bot takes the item onto its board.
    Reassign {
        number: u64,
        #[arg(long, value_name = "owner|bot:UUID")]
        to: Assignee,
        #[arg(long)]
        expected_revision: u64,
        #[arg(long)]
        request_id: Uuid,
        #[arg(long)]
        note: Option<String>,
    },
    /// Change one or more reviewed item statuses in a single transaction.
    BatchStatus {
        #[arg(long = "item", required = true, value_name = "NUMBER:REVISION")]
        items: Vec<String>,
        #[arg(long, value_enum)]
        status: Status,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        request_id: Uuid,
    },
    /// Hide an open item from the default board until a future Unix time, or clear a snooze.
    Snooze {
        number: u64,
        #[arg(long, required_unless_present = "clear", conflicts_with = "clear")]
        until_ms: Option<u64>,
        #[arg(long)]
        clear: bool,
        #[arg(long)]
        expected_revision: u64,
        #[arg(long)]
        request_id: Option<Uuid>,
    },
    /// Bookmark a bot-owned task, schedule, workspace file, or HTTP(S) URL.
    Link {
        number: u64,
        #[arg(value_enum)]
        kind: LinkKind,
        reference: String,
        #[command(flatten)]
        retry: Retry,
    },
    /// Create an item in the bot's home or a selected bot-owned chat.
    Add {
        #[arg(long)]
        chat: Option<Uuid>,
        #[arg(long)]
        title: String,
        #[arg(long, default_value = "")]
        description: String,
        #[arg(long, default_value = "")]
        done_means: String,
        #[arg(long, value_enum, default_value = "planned")]
        status: Status,
        #[arg(long)]
        request_id: Option<Uuid>,
    },
    /// Page through a bot's open items, newest number first.
    List {
        #[arg(long)]
        chat: Option<Uuid>,
        #[arg(long, value_enum)]
        status: Option<Status>,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        before: Option<u64>,
        #[arg(long, default_value_t = 50)]
        limit: u16,
    },
    /// Read one item and its change history, oldest revision first.
    Show {
        number: u64,
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 50)]
        limit: u16,
    },
    /// Change fields or move between states. Waiting needs a note and cancellation needs a reason.
    Set {
        number: u64,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        done_means: Option<String>,
        #[arg(long, value_enum)]
        status: Option<Status>,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        reason: Option<String>,
        #[command(flatten)]
        retry: Retry,
    },
    /// Post a comment on an open or closed item. By default reads stdin.
    Comment {
        number: u64,
        #[arg(long)]
        text: Option<String>,
        #[command(flatten)]
        retry: Retry,
    },
    /// Close a completed item.
    Done {
        number: u64,
        #[arg(long)]
        note: Option<String>,
        #[command(flatten)]
        retry: Retry,
    },
    /// Close a canceled item and record a reason.
    Cancel {
        number: u64,
        #[arg(long)]
        reason: String,
        #[command(flatten)]
        retry: Retry,
    },
}

pub fn item(chats: &Chats, bot: Uuid, cmd: ItemCommand) -> io::Result<()> {
    let show = |value: serde_json::Value| -> io::Result<()> {
        println!("{}", serde_json::to_string_pretty(&value)?);
        Ok(())
    };
    let (retry, change) = match cmd {
        ItemCommand::Board {
            chats: scope,
            closed,
            before,
            limit,
        } => return show(chats.owner_board(bot, &scope, closed, before, limit)?),
        ItemCommand::Recent {
            number,
            before,
            limit,
        } => return show(chats.owner_item(bot, number, before, limit)?),
        ItemCommand::Opened { board_revision } => {
            return show(chats.board_opened(bot, board_revision)?);
        }
        ItemCommand::Mark {
            marks,
            prune,
            cleared_through,
        } => {
            return show(chats.mark_owner_items(bot, marks, &prune, cleared_through.as_deref())?);
        }
        ItemCommand::Reassign {
            number,
            to,
            expected_revision,
            request_id,
            note,
        } => {
            return show(chats.reassign_owner_item(
                bot,
                number,
                expected_revision,
                request_id,
                to,
                note,
            )?);
        }
        ItemCommand::BatchStatus {
            items,
            status,
            note,
            reason,
            request_id,
        } => {
            return show(
                chats.change_item_statuses(bot, request_id, &items, status, note, reason)?,
            );
        }
        ItemCommand::Link {
            number,
            kind,
            reference,
            retry,
        } => (
            retry,
            Change::Link {
                number,
                kind,
                reference,
            },
        ),
        ItemCommand::Snooze {
            number,
            until_ms,
            clear: _,
            expected_revision,
            request_id,
        } => (
            Retry {
                expected_revision: Some(expected_revision),
                request_id,
            },
            Change::Snooze {
                number,
                until: until_ms,
            },
        ),
        ItemCommand::List {
            chat,
            status,
            all,
            before,
            limit,
        } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&chats.items(bot, chat, status, all, before, limit)?)?
            );
            return Ok(());
        }
        ItemCommand::Show {
            number,
            after,
            limit,
        } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&chats.item_detail(bot, number, after, limit)?)?
            );
            return Ok(());
        }
        ItemCommand::Add {
            chat,
            title,
            description,
            done_means,
            status,
            request_id,
        } => (
            Retry {
                request_id,
                expected_revision: None,
            },
            Change::Add {
                chat,
                title,
                description,
                done_means,
                status,
            },
        ),
        ItemCommand::Set {
            number,
            title,
            description,
            done_means,
            status,
            note,
            reason,
            retry,
        } => (
            retry,
            Change::Set {
                number,
                title,
                description,
                done_means,
                status,
                note,
                reason,
            },
        ),
        ItemCommand::Comment {
            number,
            text,
            retry,
        } => (
            retry,
            Change::Comment {
                number,
                text: super::read_prompt(text)?,
            },
        ),
        ItemCommand::Done {
            number,
            note,
            retry,
        } => (
            retry,
            Change::Set {
                number,
                title: None,
                description: None,
                done_means: None,
                status: Some(Status::Done),
                note,
                reason: None,
            },
        ),
        ItemCommand::Cancel {
            number,
            reason,
            retry,
        } => (
            retry,
            Change::Set {
                number,
                title: None,
                description: None,
                done_means: None,
                status: Some(Status::Canceled),
                note: None,
                reason: Some(reason),
            },
        ),
    };
    let receipt = chats.change_item(
        bot,
        retry.request_id.unwrap_or_else(Uuid::new_v4),
        retry.expected_revision,
        change,
    )?;
    println!("{}", serde_json::to_string_pretty(&receipt)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::json;

    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        command: ItemCommand,
    }

    #[test]
    fn marks_parse_as_an_object_including_the_default_and_null_reset() {
        let args = [
            "item",
            "mark",
            "--marks",
            r#"{"3":{"seen":18},"7":null}"#,
            "--prune",
            "5",
            "--cleared-through",
            "e12",
        ];
        let ItemCommand::Mark {
            marks,
            prune,
            cleared_through,
        } = Cli::try_parse_from(args).unwrap().command
        else {
            unreachable!()
        };
        assert_eq!(marks, json!({"3":{"seen":18},"7":null}));
        assert_eq!(prune, ["5"]);
        assert_eq!(cleared_through.as_deref(), Some("e12"));
        let ItemCommand::Mark { marks, .. } =
            Cli::try_parse_from(["item", "mark"]).unwrap().command
        else {
            unreachable!()
        };
        assert_eq!(marks, json!({}));
    }

    #[test]
    fn marks_reject_malformed_json_and_non_objects() {
        for raw in ["{broken", "[bad", "[]", "null", "42", r#""{}""#] {
            assert!(
                Cli::try_parse_from(["item", "mark", "--marks", raw]).is_err(),
                "{raw}"
            );
        }
    }

    #[test]
    fn reassignment_keeps_its_typed_owner_or_exact_bot() {
        let id = Uuid::new_v4();
        let request = Uuid::new_v4().to_string();
        let args = [
            "item",
            "reassign",
            "2",
            "--expected-revision",
            "4",
            "--request-id",
            &request,
            "--to",
        ];
        for (raw, expected) in [
            ("owner".to_owned(), Assignee::Owner {}),
            (format!("bot:{id}"), Assignee::Bot { bot_id: id }),
        ] {
            let ItemCommand::Reassign { to, .. } =
                Cli::try_parse_from(args.into_iter().chain([raw.as_str()]))
                    .unwrap()
                    .command
            else {
                unreachable!()
            };
            assert_eq!(to, expected);
        }
        assert!(Cli::try_parse_from(args.into_iter().chain(["{broken"])).is_err());
    }
}
