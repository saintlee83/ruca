//! Typed requests shared by the remote CLI and the pairing host.
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const START_SESSION: &str = "ruca.bots.newSession.v1";
pub const SEND_RUN_AGAIN: &str = "ruca.bots.sendRunAgain.v1";
pub const RENAME_THREAD: &str = "ruca.bots.groups.renameThread.v1";
pub const TURN_ROWS: &str = "ruca.bots.groups.turnRows.v1";
pub const CHAT_TREE: &str = "ruca.bots.chatTree.v1";
pub const OPEN_CHAT: &str = "ruca.bots.chats.open.v1";
pub const TIDY_UP: &str = "ruca.bots.tidyUp.read.v1";
pub const OWNER_MARK: &str = "ruca.bots.items.ownerMark.v1";
pub const OWNER_REASSIGN: &str = "ruca.bots.items.ownerReassign.v1";
pub const CAPABILITY: &str = "ruca.bots.v1";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerCursor {
    pub at: u64,
    pub key: Uuid,
}

impl std::str::FromStr for WorkerCursor {
    type Err = &'static str;
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let error = "Use the worker cursor as AT_MS:KEY_UUID";
        let (at, key) = raw.split_once(':').ok_or(error)?;
        Ok(Self {
            at: at.parse().map_err(|_| error)?,
            key: key.parse().map_err(|_| error)?,
        })
    }
}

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

fn parse_marks(raw: &str) -> Result<serde_json::Value, String> {
    let marks: serde_json::Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    if !marks.is_object() {
        return Err("Supply a JSON object mapping item numbers to marks.".into());
    }
    Ok(marks)
}

fn assignee_value(raw: &str) -> Result<serde_json::Value, String> {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let to = raw
            .parse::<ruca_sessions::chat::items::Assignee>()
            .map_err(str::to_owned)?;
        serde_json::to_value(to).map_err(|e| e.to_string())
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = raw;
        Err("Use a desktop runtime connection".into())
    }
}

fn read_avatar(path: &str) -> Result<String, String> {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        ruca_sessions::chat::bots::avatar::load_file(std::path::Path::new(path))
            .map_err(|e| e.to_string())
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = path;
        Err("Use a desktop runtime connection".into())
    }
}

crate::rpc_commands::rpc_commands! {
    /// List only bots selected by the host. Does not include prompts or local paths.
    List => "bots.list" {}
    /// Read the current avatar and version. Optionally save the PNG to a new local file.
    Avatar => "bots.avatar.read" {
        #[arg(long="bot")] bot_id:Uuid,
        #[arg(long)] #[serde(skip)] output:Option<std::path::PathBuf>,
    }
    /// Upload a square PNG, 512 to 2000 pixels and at most 2 MiB.
    SetAvatar => "bots.avatar.upload" {
        #[arg(long="bot")] bot_id:Uuid,
        #[arg(long)] version:u64,
        #[arg(long="input",value_parser=read_avatar,value_name="PNG")] png:String,
    }
    /// Clear the selected avatar at the displayed version.
    ClearAvatar => "ruca.bots.avatar.clear" { #[arg(long="bot")] bot_id:Uuid, #[arg(long)] version:u64 }
    /// Open or reuse a dedicated blank bot chat without sending a message.
    NewSession => "bots.session.start" {
        #[arg(long="bot")] bot_id:Uuid,
        #[arg(long)] request_id:Uuid,
    }
    /// List named conversations without their messages.
    Chats => "bots.chats" {
        #[arg(long="bot")] bot_id: Uuid,
        #[arg(long)] after: Option<String>,
        #[arg(long, default_value_t=page())] #[serde(default="page")] limit: u16,
    }
    /// Resolve an existing thread or task by ID without creating one or marking it seen.
    OpenChat => "bots.chats.open" {
        #[arg(long="bot")] bot_id:Uuid,
        #[arg(long)] chat_id:Uuid,
    }
    /// Read chat metadata and scoped handoff workers, without message text.
    ChatTree => "bots.chatTree" {
        #[arg(long="bot")] bot_id:Uuid,
        #[arg(long,conflicts_with="after")] chat_id:Option<Uuid>,
        #[arg(long)] after:Option<Uuid>,
        #[arg(long,default_value_t=page())] #[serde(default="page")] limit:u16,
        #[arg(long,requires="chat_id",value_name="AT_MS:KEY_UUID")] finished_after:Option<WorkerCursor>,
        #[arg(long,requires="chat_id")] running_after:Option<Uuid>,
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
    /// Review the bot's nightly memory tidy-up status and last change counts.
    TidyUp => "bots.tidyUp.get" { #[arg(long="bot")] bot_id:Uuid }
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
    /// Send a host-approved unstarted time slot once, in the original task chat.
    SendRunAgain => "bots.sendRunAgain" {
        #[arg(long="bot")] bot_id: Uuid,
        #[arg(long)] session_id: Uuid,
        #[arg(long)] run_id: Uuid,
    }
    /// Page through open or closed item summaries with counts and the board revision.
    Board=>"bots.items.owner.list"{
        #[arg(long="bot")]bot_id:Uuid,
        #[arg(long="chat")]#[serde(default)]chat_ids:Vec<Uuid>,
        #[arg(long="closed")]#[serde(default)]closed_only:bool,
        #[arg(long)]before:Option<u64>,
        #[arg(long,default_value_t=page())]#[serde(default="page")]limit:u16,
    }
    /// Read the newest events first, including the item's current fields.
    Recent=>"bots.items.owner.show"{
        #[arg(long="bot")]bot_id:Uuid,#[arg(long)]item:u64,#[arg(long)]before:Option<u64>,
        #[arg(long,default_value_t=page())]#[serde(default="page")]limit:u16,
    }
    /// Acknowledge the latest board revision without hiding later changes.
    BoardOpened=>"bots.items.owner.opened"{
        #[arg(long="bot")]bot_id:Uuid,#[arg(long)]board_revision:u64,
    }
    /// Update the owner's per-item Needs you read, clear and unread marks.
    OwnerMark=>"bots.items.owner.mark"{
        #[arg(long="bot")] bot_id:Uuid,
        /// Map item numbers to marks in JSON. Null deletes an item's mark.
        #[arg(long,default_value="{}",value_name="JSON",value_parser=parse_marks)] marks:serde_json::Value,
        #[arg(long,value_name="ITEM")] #[serde(default)] prune:Vec<String>,
        #[arg(long,value_name="EVENT")] cleared_through:Option<String>,
    }
    /// Transfer an open item to its owner or a bot without starting work.
    OwnerReassign=>"bots.items.owner.reassign"{
        #[arg(long="bot")] bot_id:Uuid,
        #[arg(long)] item:u64,
        #[arg(long)] revision:u64,
        #[arg(long)] request_id:Uuid,
        #[arg(long="to",value_name="owner|bot:UUID",value_parser=assignee_value)] assignee:serde_json::Value,
        #[arg(long)] note:Option<String>,
    }
    /// Atomically change up to 200 items at reviewed revisions. Repeat --item NUMBER:REVISION.
    BatchStatus=>"bots.items.owner.status"{
        #[arg(long="bot")]bot_id:Uuid,#[arg(long)]request_id:Uuid,
        #[arg(long="item",required=true,value_name="NUMBER:REVISION")]items:Vec<String>,
        #[arg(long)]status:Status,#[arg(long)]note:Option<String>,#[arg(long)]reason:Option<String>,
    }
    /// Append a plain owner comment. No bot or agent runs.
    OwnerComment=>"bots.items.owner.comment"{
        #[arg(long="bot")]bot_id:Uuid,#[arg(long)]request_id:Uuid,
        #[arg(long)]item:u64,#[arg(long)]revision:u64,#[arg(long)]text:String,
    }
    /// Mark a reviewed item complete.
    Done=>"bots.items.done"{
        #[arg(long="bot")]bot_id:Uuid,#[arg(long)]request_id:Uuid,
        #[arg(long)]item:u64,#[arg(long)]revision:u64,#[arg(long)]note:Option<String>,
    }
    /// Cancel a reviewed item with a required reason.
    Cancel=>"bots.items.cancel"{
        #[arg(long="bot")]bot_id:Uuid,#[arg(long)]request_id:Uuid,
        #[arg(long)]item:u64,#[arg(long)]revision:u64,#[arg(long)]reason:String,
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
    /// Rename an approved non-main thread. Without a revision, use the host's initial review.
    RenameThread => "bots.groups.renameThread" {
        #[arg(long="group")] group_id:Uuid,
        #[arg(long="thread")] thread_id:Uuid,
        #[arg(long)] title:String,
        #[arg(long)] expected_revision:Option<u64>,
    }
    /// Read the selected member's operation rows in their original group room.
    TurnRows => "bots.groups.turnRows" {
        #[arg(long="group")] group_id:Uuid,
        #[arg(long="thread")] thread_id:Option<Uuid>,
        #[arg(long)] operation_id:Uuid,
        #[arg(long)] after:Option<u32>,
        #[arg(long, default_value_t=page())] #[serde(default="page")] limit:u16,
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

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::json;

    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        command: Command,
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn owner_reassignment_names_an_exact_bot_or_the_owner() {
        let id = Uuid::new_v4().to_string();
        let key = Uuid::new_v4().to_string();
        let args = [
            "bot",
            "owner-reassign",
            "--bot",
            &id,
            "--item",
            "2",
            "--revision",
            "4",
            "--request-id",
            &key,
            "--to",
        ];
        for (to, wire) in [
            ("owner".to_owned(), json!({"kind":"owner"})),
            (format!("bot:{id}"), json!({"kind":"bot","botId":id})),
        ] {
            let cmd = Cli::try_parse_from(args.into_iter().chain([to.as_str()]))
                .unwrap()
                .command;
            let (method, params) = cmd.rpc();
            assert_eq!(method, "bots.items.owner.reassign");
            let params = params.unwrap();
            assert_eq!(params["requestId"], key);
            assert_eq!(params["assignee"], wire);
        }
        assert!(Cli::try_parse_from(args.into_iter().chain(["dispatch:worker"])).is_err());
    }

    #[test]
    fn owner_marks_send_the_exact_item_event_and_clear_cursor() {
        let id = Uuid::new_v4().to_string();
        let args = [
            "bot",
            "owner-mark",
            "--bot",
            &id,
            "--marks",
            r#"{"3":{"seen":18},"7":null}"#,
            "--prune",
            "5",
            "--cleared-through",
            "e12",
        ];
        let command = Cli::try_parse_from(args).unwrap().command;
        assert_eq!(
            command.rpc(),
            (
                "bots.items.owner.mark",
                Some(json!({
                    "botId":id,"marks":{"3":{"seen":18},"7":null},"prune":["5"],"clearedThrough":"e12"
                }))
            )
        );
        let default = Cli::try_parse_from(["bot", "owner-mark", "--bot", &id])
            .unwrap()
            .command;
        assert_eq!(default.rpc().1.unwrap()["marks"], json!({}));
    }

    #[test]
    fn owner_marks_reject_malformed_json_and_non_objects() {
        let id = Uuid::new_v4().to_string();
        for raw in ["{broken", "[bad", "[]", "null", "42", r#""{}""#] {
            assert!(
                Cli::try_parse_from(["bot", "owner-mark", "--bot", &id, "--marks", raw]).is_err(),
                "{raw}"
            );
        }
    }

    #[test]
    fn bot_read_commands_require_only_the_selected_ids() {
        let bot = Uuid::new_v4().to_string();
        let chat = Uuid::new_v4().to_string();
        let args = ["bot", "open-chat", "--bot", &bot, "--chat-id", &chat];
        assert_eq!(
            Cli::try_parse_from(args).unwrap().command.rpc(),
            ("bots.chats.open", Some(json!({"botId":bot,"chatId":chat})))
        );
        assert!(Cli::try_parse_from(args.into_iter().chain(["--focus"])).is_err());
        let args = ["bot", "tidy-up", "--bot", &bot];
        assert_eq!(
            Cli::try_parse_from(args).unwrap().command.rpc(),
            ("bots.tidyUp.get", Some(json!({"botId":bot})))
        );
        assert!(Cli::try_parse_from(args.into_iter().chain(["--now"])).is_err());
    }

    #[test]
    fn send_run_again_accepts_only_the_three_reviewed_identifiers() {
        let bot = Uuid::new_v4().to_string();
        let chat = Uuid::new_v4().to_string();
        let run = Uuid::new_v4().to_string();
        let args = [
            "bot",
            "send-run-again",
            "--bot",
            &bot,
            "--session-id",
            &chat,
            "--run-id",
            &run,
        ];
        assert!(Cli::try_parse_from(&args[..6]).is_err());
        assert!(Cli::try_parse_from(args.into_iter().chain(["--prompt", "other"])).is_err());
        let command = Cli::try_parse_from(args).unwrap().command;
        let request = crate::RuntimeRequest::Bot(Box::new(command));
        assert_eq!(
            request.rpc(),
            (
                "bots.sendRunAgain",
                Some(json!({"botId":bot,"sessionId":chat,"runId":run}))
            ),
        );
    }

    #[test]
    fn chat_tree_and_group_commands_keep_their_exact_scope_and_cursor() {
        let group = Uuid::new_v4().to_string();
        let thread = Uuid::new_v4().to_string();
        let operation = Uuid::new_v4().to_string();
        let cursor = format!("231:{operation}");
        let args = [
            "bot",
            "chat-tree",
            "--bot",
            &group,
            "--finished-after",
            &cursor,
        ];
        assert!(Cli::try_parse_from(args).is_err());
        let tree = Cli::try_parse_from(args.into_iter().chain(["--chat-id", thread.as_str()]))
            .unwrap()
            .command;
        let (method, params) = tree.rpc();
        assert_eq!(method, "bots.chatTree");
        let params = params.unwrap();
        assert_eq!(params["finishedAfter"], json!({"at":231,"key":operation}));
        assert_eq!(params["chatId"], thread);
        let read = Cli::try_parse_from([
            "bot",
            "turn-rows",
            "--group",
            &group,
            "--thread",
            &thread,
            "--operation-id",
            &operation,
        ])
        .unwrap()
        .command;
        let (method, params) = read.rpc();
        assert_eq!(method, "bots.groups.turnRows");
        let params = params.unwrap();
        assert_eq!(params["threadId"], thread);
        assert_eq!(params["operationId"], operation);
        let rename = Cli::try_parse_from([
            "bot",
            "rename-thread",
            "--group",
            &group,
            "--thread",
            &thread,
            "--expected-revision",
            "7",
            "--title",
            "Notes",
        ])
        .unwrap()
        .command;
        assert_eq!(
            rename.rpc(),
            (
                "bots.groups.renameThread",
                Some(json!({
                    "groupId":group,"threadId":thread,"expectedRevision":7,"title":"Notes"
                }))
            )
        );
    }
}
