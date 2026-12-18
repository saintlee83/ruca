//! Typed requests shared by the remote CLI and the pairing host.
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const CAPABILITY: &str = "ruca.bots.v1";

#[derive(Clone, Copy, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Planned,
    Working,
    Waiting,
    NeedsYou,
    Done,
    Canceled,
}

#[derive(Clone, Copy, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Link {
    Task,
    Schedule,
    Url,
}

fn page() -> u16 {
    20
}

crate::rpc_commands::rpc_commands! {
    /// List only bots selected by the host. Does not include prompts or local paths.
    List => "bots.list" {}
    /// List named conversations without their messages.
    Chats => "bots.chats" {
        #[arg(long="bot")] bot_id: Uuid,
        #[arg(long)] after: Option<String>,
        #[arg(long, default_value_t=page())] #[serde(default="page")] limit: u16,
    }
    /// Browse bot threads and tasks, with versioned reading state.
    Activity => "bots.activity" {
        #[arg(long="bot")] bot_id:Uuid,
        #[arg(long)] after:Option<Uuid>,
        #[arg(long,default_value_t=page())] #[serde(default="page")] limit:u16,
    }
    /// List this bot's named threads, excluding worker tasks.
    OwnChats => "bots.chats.own" {
        #[arg(long="bot")] bot_id:Uuid,
        #[arg(long)] after:Option<Uuid>,
        #[arg(long,default_value_t=page())] #[serde(default="page")] limit:u16,
    }
    /// Search conversation and task titles without reading their messages.
    Search => "bots.chats.search" {
        #[arg(long="bot")] bot_id:Uuid, query:String,
        #[arg(long)] after:Option<Uuid>,
        #[arg(long,default_value_t=page())] #[serde(default="page")] limit:u16,
    }
    /// List activity which has not been acknowledged by its owner.
    Unseen => "bots.chats.unseen" {
        #[arg(long="bot")] bot_id:Uuid,
        #[arg(long)] after:Option<Uuid>,
        #[arg(long,default_value_t=page())] #[serde(default="page")] limit:u16,
    }
    /// Mark just the displayed revision of a conversation or task as seen.
    Seen => "bots.chats.seen" {
        #[arg(long="bot")] bot_id:Uuid, session_id:Uuid, #[arg(long)] version:String,
    }
    /// Generate up to 20 review suggestions from this bot's active board.
    LookNow => "bots.lookAround.lookNow" { #[arg(long="bot")] bot_id:Uuid }
    /// List active suggestions including those already seen.
    UpNext => "ruca.bots.upNext.list" { #[arg(long="bot")] bot_id:Uuid }
    /// Count active suggestions the owner has not yet acknowledged.
    NewSuggestions => "bots.upNext.unseen" { #[arg(long="bot")] bot_id:Uuid }
    /// Acknowledge visible suggestions up to and including the last displayed ID.
    SeenThrough => "bots.upNext.seen" { #[arg(long="bot")] bot_id:Uuid, through:u64 }
    /// Resolve a suggestion and return the unsent draft. No worker runs.
    Draft => "bots.suggestions.start" { #[arg(long="bot")] bot_id:Uuid, suggestion_id:u64 }
    /// Dismiss a suggestion at its current board item revision.
    Dismiss => "bots.suggestions.dismiss" { #[arg(long="bot")] bot_id:Uuid, suggestion_id:u64 }
    /// Open or find a named conversation without starting an agent.
    Open => "bots.chat.open" {
        #[arg(long="bot")] bot_id: Uuid,
        #[arg(long)] name: String,
    }
    /// Show recent task titles and execution states without event bodies.
    Work => "bots.work.list" {
        #[arg(long="bot")] bot_id: Uuid,
        #[arg(long, default_value_t=page())] #[serde(default="page")] limit: u16,
    }
    /// List open board items. Use --all to include closed and snoozed items.
    Items => "bots.items.list" {
        #[arg(long="bot")] bot_id: Uuid,
        #[arg(long)] chat: Option<Uuid>,
        #[arg(long)] status: Option<Status>,
        #[arg(long)] #[serde(default)] all: bool,
        #[arg(long)] before: Option<u64>,
        #[arg(long, default_value_t=page())] #[serde(default="page")] limit: u16,
    }
    /// Read an item and its changes after a revision.
    Show => "bots.items.show" {
        #[arg(long="bot")] bot_id: Uuid,
        #[arg(long)] item: u64,
        #[arg(long, default_value_t=0)] #[serde(default)] after: u64,
        #[arg(long, default_value_t=page())] #[serde(default="page")] limit: u16,
    }
    /// Add an item. Reuse the request UUID on retry.
    Add => "bots.items.add" {
        #[arg(long="bot")] bot_id: Uuid,
        #[arg(long)] request_id: Uuid,
        #[arg(long)] chat: Option<Uuid>,
        #[arg(long)] title: String,
        #[arg(long, default_value="")] #[serde(default)] description: String,
        #[arg(long, default_value="")] #[serde(default)] done_means: String,
        #[arg(long)] status: Option<Status>,
    }
    /// Edit fields, close an item, or reopen it at a known revision.
    Set => "bots.items.set" {
        #[arg(long="bot")] bot_id: Uuid,
        #[arg(long)] request_id: Uuid,
        #[arg(long)] item: u64,
        #[arg(long)] revision: u64,
        #[arg(long)] title: Option<String>,
        #[arg(long)] description: Option<String>,
        #[arg(long)] done_means: Option<String>,
        #[arg(long)] status: Option<Status>,
        #[arg(long)] note: Option<String>,
        #[arg(long)] reason: Option<String>,
    }
    /// Append a comment at a known item revision.
    Comment => "bots.items.comment" {
        #[arg(long="bot")] bot_id: Uuid,
        #[arg(long)] request_id: Uuid,
        #[arg(long)] item: u64,
        #[arg(long)] revision: u64,
        #[arg(long)] text: String,
    }
    /// Link a task, schedule or HTTP(S) URL to an item.
    Link => "bots.items.link" {
        #[arg(long="bot")] bot_id: Uuid,
        #[arg(long)] request_id: Uuid,
        #[arg(long)] item: u64,
        #[arg(long)] revision: u64,
        #[arg(long)] kind: Link,
        #[arg(long)] reference: String,
    }
    /// Set a future Unix millisecond deadline, or explicitly clear it.
    Snooze => "bots.items.owner.snooze" {
        #[arg(long="bot")] bot_id: Uuid,
        #[arg(long)] request_id: Uuid,
        #[arg(long)] item: u64,
        #[arg(long)] revision: u64,
        #[arg(long, required_unless_present="clear", conflicts_with="clear")] until: Option<u64>,
        #[arg(long)] #[serde(default)] clear: bool,
    }
    /// List active memory facts and their versions.
    Memory => "ruca.bots.memory.list" {
        #[arg(long="bot")] bot_id: Uuid,
        #[arg(long)] before: Option<u64>,
        #[arg(long, default_value_t=page())] #[serde(default="page")] limit: u16,
    }
    /// Read retained memory changes newest first.
    History => "bots.memory.history" {
        #[arg(long="bot")] bot_id: Uuid,
        #[arg(long)] before: Option<u64>,
        #[arg(long, default_value_t=page())] #[serde(default="page")] limit: u16,
    }
    /// Add a fact or reword the exact fact at its current version.
    Remember => "bots.memory.edit" {
        #[arg(long="bot")] bot_id: Uuid,
        #[arg(long, requires="version")] fact: Option<String>,
        #[arg(long, requires="fact")] version: Option<u64>,
        #[arg(long)] text: String,
    }
    /// Remove the exact fact at its current version.
    Forget => "bots.memory.forget" {
        #[arg(long="bot")] bot_id: Uuid,
        #[arg(long)] fact: String,
        #[arg(long)] version: u64,
    }
    /// Undo one eligible change by its history sequence.
    Undo => "bots.memory.undo" {
        #[arg(long="bot")] bot_id: Uuid,
        #[arg(long)] sequence: u64,
    }
    /// List explicitly shared groups.
    Groups => "bots.groups.list" {}
    /// List a group's discussion threads.
    Threads => "ruca.bots.groups.threads" {
        #[arg(long="group")] group_id: Uuid,
        #[arg(long)] after: Option<Uuid>,
        #[arg(long, default_value_t=page())] #[serde(default="page")] limit: u16,
    }
    /// Read posts and replies in the main room or a named thread.
    Read => "bots.groups.read" {
        #[arg(long="group")] group_id: Uuid,
        #[arg(long)] thread: Option<Uuid>,
        #[arg(long)] before: Option<u64>,
        #[arg(long, default_value_t=5)] #[serde(default="posts")] limit: u16,
    }
    /// Create a discussion thread within an approved group.
    NewThread => "bots.groups.newThread" {
        #[arg(long="group")] group_id: Uuid,
        #[arg(long)] title: String,
    }
    /// Append an owner note. This never dispatches a bot.
    Note => "bots.groups.send" {
        #[arg(long="group")] group_id: Uuid,
        #[arg(long)] thread: Option<Uuid>,
        #[arg(long)] request_id: Uuid,
        #[arg(long)] revision: u64,
        #[arg(long)] text: String,
        #[arg(long)] reply_to: Option<u64>,
    }
}
fn posts() -> u16 {
    5
}
