//! Session-specific chat access on paired Ruca hosts.
use serde_json::Value;
use uuid::Uuid;
pub const SHARED: &str = "ruca.agentChat.shared.v1";
pub const HANDOFF: &str = "ruca.agentChat.handoffStatus.v1";
pub const MCP_STATUS: &str = "ruca.agentChat.mcpStatus.v1";
pub const CONTEXT: &str = "ruca.agentChat.commands.v1";
pub const CLOSE: &str = "ruca.agentChat.closeTurn.v1";
pub const TITLE: &str = "ruca.agentChat.title.v1";
pub const QUEUE_DELIVERY: &str = "ruca.agentChat.queueDelivery.v1";
pub const FILES: &str = "ruca.agentChat.fileCopies.v1";
pub const QUEUE_BATCH: &str = "ruca.agentChat.queueSendAll.v1";
pub const QUEUE_HOLD: &str = "ruca.agentChat.editHold.v1";
pub const CONTINUE: &str = "ruca.agentChat.continue.v1";
pub const CREATE: &str = "ruca.agentChat.create.v1";
pub const CAPABILITY: &str = "ruca.agentChat.v1";
pub const COMPLETIONS: &str = "ruca.agentChat.turnCompletions.v1";
pub const AVAILABILITY: &str = "ruca.agentChat.availability.v1";
pub const APPROVALS: &str = "ruca.agentChat.approvals.v1";
pub const QUESTIONS: &str = "ruca.agentChat.questions.v1";
pub const ASYNC_QUESTIONS: &str = "ruca.agentChat.asyncQuestions.v1";
pub const SKIP_ASYNC_QUESTIONS: &str = "agent-session.skip-async-questions.v1";
pub const CURRENT_REQUESTS: &str = "ruca.agentChat.currentRequests.v1";
pub const OPERATIONS: &str = "ruca.agentChat.operations.v1";
pub const EXCERPT: &str = "ruca.agentChat.continuationContext.v1";
pub const FIND: &str = "ruca.agentChat.find.v1";
pub const FIND_VARIANTS: &str = "agent-session.find-search-variants.v1";

/// Keep the wire request independent of the desktop session store. The
/// host converts these selectors into its local, fully validated queue rows.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchItem {
    pub id: Uuid,
    pub revision: u32,
}

impl std::str::FromStr for BatchItem {
    type Err = &'static str;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let invalid = "Specify a queued message as UUID:REVISION";
        let (id, revision) = value.split_once(':').ok_or(invalid)?;
        let id = id.parse::<Uuid>().map_err(|_| invalid)?;
        let revision = revision.parse::<u32>().map_err(|_| invalid)?;
        if id.is_nil() || revision == 0 {
            return Err(invalid);
        }
        Ok(Self { id, revision })
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextCursor {
    pub epoch: String,
    pub sequence: u64,
}

impl std::str::FromStr for ContextCursor {
    type Err = &'static str;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let error = "Use EPOCH:SEQUENCE from the conversation commands";
        let (epoch, sequence) = value.split_once(':').ok_or(error)?;
        if epoch.is_empty() || epoch.len() > 128 || epoch.chars().any(char::is_control) {
            return Err(error);
        }
        Ok(Self {
            epoch: epoch.to_owned(),
            sequence: sequence.parse().map_err(|_| error)?,
        })
    }
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FindRange {
    pub from: u64,
    pub to: u64,
}

impl std::str::FromStr for FindRange {
    type Err = &'static str;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = "Use an inclusive FROM:TO range of turn numbers";
        let (from, to) = text.split_once(':').ok_or(invalid)?;
        let (from, to) = (
            from.parse().map_err(|_| invalid)?,
            to.parse().map_err(|_| invalid)?,
        );
        if from > to {
            return Err(invalid);
        }
        Ok(Self { from, to })
    }
}

fn omit_false(value: &bool) -> bool {
    !*value
}

fn only_true<'de, D: serde::Deserializer<'de>>(input: D) -> Result<bool, D::Error> {
    if <bool as serde::Deserialize>::deserialize(input)? {
        Ok(true)
    } else {
        Err(serde::de::Error::custom("Omit a disabled Find flag"))
    }
}

#[derive(clap::Args)]
pub struct Request {
    /// Host conversation UUID.
    pub chat: Uuid,
    #[command(subcommand)]
    pub command: Command,
}

impl Request {
    pub(crate) fn into_rpc(self) -> (&'static str, Option<Value>) {
        let (method, mut params) = self.command.rpc();
        if let Some(p) = params.as_mut() {
            p["sessionId"] = Value::String(self.chat.to_string());
        }
        (method, params)
    }
}

#[derive(Clone, Copy, clap::ValueEnum, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Part {
    Prompt,
    Answer,
}

#[derive(Clone, Copy, clap::ValueEnum, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HoldAction {
    Acquire,
    Renew,
    Release,
}

/// The RPC accepts only the status action. There is no client-supplied
/// server, sign-in URL, command or credential in this operation.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpStatusOperation {
    action: McpAction,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum McpAction {
    #[default]
    Status,
}

fn page() -> u16 {
    10
}

fn message_version(input: &str) -> Result<String, &'static str> {
    if input.len() == 64
        && input
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
    {
        Ok(input.to_owned())
    } else {
        Err("Use the 64-character version from the previous response")
    }
}

/// The ID is a single opaque card key. An upstream message ID, turn
/// number, CLI option or provider session is never a substitute.
pub fn valid_async_item(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn async_item(id: &str) -> Result<String, &'static str> {
    valid_async_item(id)
        .then(|| id.to_owned())
        .ok_or("Use the itemId from the current async-questions card")
}

crate::rpc_commands::rpc_commands! {
    /// Read live questions or approvals for an individually authorized chat.
    CurrentRequests => "agentSession.currentRequests" {
        /// Use a previous marker to detect replaced or expired offers.
        #[arg(long)] #[serde(skip_serializing_if="Option::is_none")] version:Option<Uuid>,
        #[arg(long,requires="version")] #[serde(skip_serializing_if="Option::is_none")] cursor:Option<u32>,
    }
    /// List pending single-choice Claude questions on an opted-in turn.
    Questions => "ruca.agentSession.questions" {}
    /// Review the current asynchronous Codex question card on an approved personal chat.
    AsyncQuestions => "ruca.agentSession.asyncQuestions" {}
    /// Dismiss the exact reviewed card and earlier questions without sending an answer.
    SkipAsyncQuestions => "agentSession.skipAsyncQuestions" {
        #[arg(long, value_parser = async_item)] item_id:String,
    }
    /// Choose one displayed answer. Retry with the same UUID if confirmation is missing.
    RespondToQuestion => "agentSession.respondToQuestion" {
        #[arg(long)] turn_id:Uuid,
        #[arg(long)] item_id:Uuid,
        #[arg(long)] expected_revision:u32,
        #[arg(long)] option_id:String,
        #[arg(long)] request_id:Uuid,
    }
    /// List currently offered one-time decisions for this chat.
    Approvals => "ruca.agentSession.approvals" {}
    /// Record one displayed option for one interactive turn. Retry with the same request UUID.
    RespondToApproval => "agentSession.respondToApproval" {
        #[arg(long)] turn_id:Uuid,
        #[arg(long)] item_id:Uuid,
        #[arg(long)] expected_revision:u32,
        #[arg(long)] option_id:String,
        #[arg(long)] request_id:Uuid,
    }
    /// Inspect the original native owner and recent turn metadata without opening any messages.
    HandoffStatus => "agentSession.handoffStatus" {}
    /// Read only the approved, saved MCP status of this chat's latest turn.
    McpStatus => "agentSession.mcp" {
        #[arg(skip)] operation:McpStatusOperation,
    }
    /// Read one visible part of a settled turn using the version from handoff-status.
    ReadTurn => "ruca.agentSession.readTurn" {
        turn:u64,
        #[arg(value_enum)] part:Part,
        #[arg(long,value_parser=message_version)] version:String,
        /// Repeat the first page's contentVersion to continue or revisit this message.
        #[arg(long,value_parser=message_version)] #[serde(skip_serializing_if="Option::is_none")] content_version:Option<String>,
        /// Byte position in the masked text. Omit for the first page.
        #[arg(long,default_value_t=0,requires="content_version")] #[serde(default)] offset:usize,
    }
    /// Inspect context boundaries and any approved context command.
    Commands => "agentSession.commands" {}
    /// Read a bounded text excerpt of settled messages since the last clear.
    ContinuationContext => "agentSession.continuationContext" {
        #[arg(long)] workspace_id:String,
        #[arg(long="cursor",value_name="EPOCH:SEQUENCE")] expected_cursor:ContextCursor,
    }
    /// Apply the owner's exact context reset. The local journal is retained.
    ClearContext => "agentSession.conversationCommand" {
        #[arg(skip=String::from("clear"))] command:String,
        #[arg(long)] version:String,
        #[arg(long)] request_id:Uuid,
    }
    /// Close this exact structured turn without deleting history or stopping a bot.
    Close => "agentSession.close" { turn:u64 }
    /// Show provider, title, latest state and access permissions.
    Info => "agentSession.ensure" {}
    /// Rename the conversation or clear the stored label, using the revision from info.
    Rename=>"agentSession.rename"{
        #[arg(long)]revision:u64,
        #[arg(long,conflicts_with="clear",required_unless_present="clear")]title:Option<String>,
        #[arg(long)]#[serde(default)]clear:bool,
    }
    /// Name the conversation from its first visible prompt without contacting a provider.
    RegenerateName=>"agentSession.regenerateName"{#[arg(long)]revision:u64}
    /// Read recent turns, including text previews, in chronological order.
    History => "agentSession.history" {
        #[arg(long)] before:Option<u64>,
        #[arg(long,default_value_t=page())] #[serde(default="page")] limit:u16,
    }
    /// Check the original request UUID after losing a send, enqueue or send-all reply.
    SendRecorded => "agentSession.sendRecorded" {
        #[arg(long="request-id")] client_message_id:Uuid,
    }
    /// Locate the first matching turn before the oldest turn on screen.
    EarlierOperations => "agentSession.earlierOperations" {
        /// Repeat for up to 128 request or queue item UUIDs.
        #[arg(long="operation",required=true)] operation_ids:Vec<Uuid>,
        #[arg(long="before")] before_sequence:u64,
        /// Require the same epoch as the continuation cursor from commands.
        #[arg(long)] #[serde(skip_serializing_if="Option::is_none")] epoch:Option<String>,
    }
    /// Find text in settled native messages since the last context clear.
    Find => "agentSession.find" {
        query:String,
        /// Include counts for these visible turns, in transcript order.
        #[arg(long,value_name="FROM:TO")] #[serde(skip_serializing_if="Option::is_none")] range:Option<FindRange>,
        /// Start at or after this turn and wrap to the beginning.
        #[arg(long)] #[serde(skip_serializing_if="Option::is_none")] anchor:Option<u64>,
        /// Select a zero-based occurrence in the whole conversation.
        #[arg(long)] #[serde(skip_serializing_if="Option::is_none")] index:Option<u64>,
        /// Return the first hit immediately without counting the transcript.
        #[arg(long)] #[serde(default,skip_serializing_if="omit_false",deserialize_with="only_true")] first_only:bool,
        /// Match quote variants and both lowercase forms of Greek sigma.
        #[arg(long)] #[serde(default,skip_serializing_if="omit_false",deserialize_with="only_true")] fold_search_variants:bool,
        /// Page backwards through covered turns using nextBefore.
        #[arg(long)] #[serde(skip_serializing_if="Option::is_none")] before:Option<u64>,
        /// Return counts for up to 1–100 turns. The match count stays global.
        #[arg(long)] #[serde(skip_serializing_if="Option::is_none")] limit:Option<u16>,
    }
    /// Read a particular turn's prompt or answer by UTF-8 byte offset.
    Item => "agentSession.item" {
        turn:u64,
        part:Part,
        #[arg(long,default_value_t=0)] #[serde(default)] offset:usize,
    }
    /// Show each turn's first prompt line and state.
    Outline => "agentSession.conversationOutline" {
        #[arg(long)] before:Option<u64>,
        #[arg(long,default_value_t=page())] #[serde(default="page")] limit:u16,
    }
    /// Show the host's built-in model and reasoning effort choices.
    Models => "agentSession.modelCatalog" {}
    /// Inspect the saved model, goal and permission mode.
    Options => "agentSession.options" {}
    /// Save a model for subsequent turns, or clear the override.
    Model => "agentSession.setOption" {
        #[arg(required_unless_present="clear",conflicts_with="clear")] model:Option<String>,
        #[arg(long)] #[serde(default)] clear:bool,
    }
    /// Set an effort for the currently selected Codex model without changing desktop defaults.
    Effort=>"ruca.agentSession.setEffort" {
        #[arg(long)] model:String,
        #[arg(required_unless_present="clear",conflicts_with="clear")] effort:Option<String>,
        #[arg(long)] #[serde(default)] clear:bool,
    }
    /// Continue the exact interrupted turn offered by chat info.
    Continue=>"agentSession.continueInterrupted"{turn_item_id:Uuid}
    /// Continue a host startup offer from chat-recovery.
    Resume=>"agentSession.restartContinue"{turn_item_id:Uuid}
    /// Hide this startup offer without running the provider.
    Dismiss=>"agentSession.restartResumableDismiss"{turn_item_id:Uuid}
    /// Set or clear the thread goal.
    Goal => "agentSession.threadGoal" {
        #[arg(required_unless_present="clear",conflicts_with="clear")] goal:Option<String>,
        #[arg(long)] #[serde(default)] clear:bool,
    }
    /// List pending prompts. Omit --after for the first page.
    Queue => "ruca.agentSession.queue" {
        #[arg(long)] after:Option<Uuid>,
        #[arg(long,default_value_t=3)] #[serde(default="queue_page")] limit:u16,
    }
    /// Pause queued delivery for the reviewed version, allowing new additions and edits.
    PauseQueue => "ruca.agentSession.queuePause" { #[arg(long)] version:String }
    /// Resume the reviewed queue without changing individual edit holds.
    ResumeQueue => "agentSession.queuedMessagesResume" { #[arg(long)] version:String }
    /// Queue a message once. A desktop viewing the chat may send it automatically.
    Enqueue => "ruca.agentSession.enqueue" {
        #[arg(long)] request_id:Uuid,
        #[arg(long)] prompt:String,
        #[arg(long="image")] #[serde(default)] images:Vec<Uuid>,
        /// An attachment ID from chat-upload for this conversation. Repeat in display order.
        #[arg(long="file",visible_alias="attach-file")] #[serde(default,skip_serializing_if="Vec::is_empty")] files:Vec<Uuid>,
    }
    /// Queue once and request immediate delivery. Reuse the UUID on retry.
    Send => "agentSession.send" {
        #[arg(long)] request_id:Uuid,
        #[arg(long)] prompt:String,
        #[arg(long="image")] #[serde(default)] images:Vec<Uuid>,
        /// An attachment ID from chat-upload for this conversation. Repeat in display order.
        #[arg(long="file",visible_alias="attach-file")] #[serde(default,skip_serializing_if="Vec::is_empty")] files:Vec<Uuid>,
    }
    /// Acquire, renew or release a 45-second edit hold on this queued revision.
    Hold => "agentSession.queuedMessageEditHold" {
        message_id:Uuid,#[arg(value_enum)]action:HoldAction,
        #[arg(long)]revision:u32,#[arg(long)]edit_id:Uuid,
    }
    /// Edit a pending message at the reviewed revision.
    Edit => "agentSession.queuedMessageUpdate" {
        id:Uuid,
        #[arg(long)]#[serde(skip_serializing_if="Option::is_none")]edit_id:Option<Uuid>,
        #[arg(long)] revision:u32,
        #[arg(long)] prompt:String,
    }
    /// Move a queued prompt before a neighbor or to the end.
    Move => "agentSession.queuedMessageMove" {
        id:Uuid,
        #[arg(long)] revision:u32,
        #[arg(long,conflicts_with="end",required_unless_present="end")] before:Option<Uuid>,
        #[arg(long)] #[serde(default)] end:bool,
    }
    /// Delete one pending message at the reviewed revision.
    Remove => "agentSession.queuedMessageDelete" {
        id:Uuid,
        #[arg(long)]#[serde(skip_serializing_if="Option::is_none")]edit_id:Option<Uuid>,
        #[arg(long)] revision:u32,
    }
    /// Submit an existing queued prompt at its reviewed revision.
    Submit => "agentSession.queuedMessageSend" {
        id:Uuid,
        #[arg(long)] revision:u32,
    }
    /// Submit all reviewed text cards in order as a single turn. Retry with the same UUID.
    SendAll => "agentSession.queuedMessagesSendAll" {
        /// The batchVersion shared by every reviewed page of the queue.
        #[arg(long)] version:String,
        /// A new UUID for this batch, distinct from all message IDs.
        #[arg(long)] request_id:Uuid,
        /// Repeat for every message in display order, including the last page.
        #[arg(long="item",required=true,value_name="UUID:REVISION")]
        items:Vec<BatchItem>,
    }
    /// Stop this exact turn. Never cancels a newer one.
    Cancel => "agentSession.cancel" {turn:u64}
}
impl Command {
    pub fn has_files(&self) -> bool {
        matches!(self, Self::Enqueue{files,..}|Self::Send{files,..} if !files.is_empty())
    }
}

fn queue_page() -> u16 {
    3
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::json;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        chat: Request,
    }

    #[test]
    fn async_questions_cli_sends_only_the_chat_and_reviewed_item() {
        let chat = Uuid::new_v4().to_string();
        let item = "0a".repeat(32);
        let parse = |args: &[&str]| {
            Cli::try_parse_from(["chat", &chat].into_iter().chain(args.iter().copied()))
                .map(|cli| cli.chat.into_rpc())
        };
        assert_eq!(
            parse(&["async-questions"]).unwrap(),
            (
                "ruca.agentSession.asyncQuestions",
                Some(json!({"sessionId":chat}))
            )
        );
        assert_eq!(
            parse(&["skip-async-questions", "--item-id", &item]).unwrap(),
            (
                "agentSession.skipAsyncQuestions",
                Some(json!({"sessionId":chat,"itemId":item}))
            )
        );
        for args in [
            &["async-questions", "--item-id", &item][..],
            &["skip-async-questions"],
            &["skip-async-questions", "--item-id", "not-an-item"],
            &[
                "skip-async-questions",
                "--item-id",
                &item,
                "--answer",
                "yes",
            ],
            &["skip-async-questions", "--item-id", &item, "--all"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
        assert!(!valid_async_item(&item.to_uppercase()));
        assert!(!valid_async_item(&"a".repeat(65)));
    }

    #[test]
    fn shared_review_cli_only_reads_the_selected_chat_and_status() {
        let chat = Uuid::new_v4().to_string();
        let version = "1".repeat(64);
        let content = "2".repeat(64);
        let read = |args: &[&str]| {
            Cli::try_parse_from(
                ["chat", chat.as_str()]
                    .into_iter()
                    .chain(args.iter().copied()),
            )
            .map(|cli| cli.chat.into_rpc())
        };
        assert_eq!(
            read(&["handoff-status"]).unwrap(),
            (
                "agentSession.handoffStatus",
                Some(json!({"sessionId":chat}))
            )
        );
        assert_eq!(
            read(&["mcp-status"]).unwrap(),
            (
                "agentSession.mcp",
                Some(json!({"sessionId":chat,"operation":{"action":"status"}}))
            )
        );
        assert_eq!(
            read(&["read-turn", "8", "answer", "--version", &version])
                .unwrap()
                .1,
            Some(json!({"sessionId":chat,"turn":8,"part":"answer","version":version,"offset":0}))
        );
        assert_eq!(
            read(&[
                "read-turn",
                "8",
                "answer",
                "--version",
                &version,
                "--content-version",
                &content,
                "--offset",
                "22"
            ])
            .unwrap(),
            (
                "ruca.agentSession.readTurn",
                Some(
                    json!({"sessionId":chat,"turn":8,"part":"answer","version":version,"contentVersion":content,"offset":22})
                )
            )
        );
        for args in [
            &["mcp-status", "signIn"][..],
            &["mcp-status", "--operation", "reconnect"],
            &["handoff-status", "--launch"],
            &["read-turn", "8", "prompt"],
            &["read-turn", "8", "steps", "--version", &version],
            &[
                "read-turn",
                "8",
                "answer",
                "--version",
                &version,
                "--offset",
                "22",
            ],
            &[
                "read-turn",
                "8",
                "answer",
                "--version",
                &version,
                "--content-version",
                "invalid",
            ],
        ] {
            assert!(read(args).is_err());
        }
    }

    #[test]
    fn paired_chat_review_commands_keep_the_selected_scope_and_cursor() {
        let chat = Uuid::new_v4().to_string();
        let request = Uuid::new_v4().to_string();
        let item = Uuid::new_v4().to_string();
        for (args, method, extra) in [
            (
                vec!["send-recorded", "--request-id", &request],
                "agentSession.sendRecorded",
                json!({"clientMessageId":request}),
            ),
            (
                vec![
                    "earlier-operations",
                    "--operation",
                    &request,
                    "--operation",
                    &item,
                    "--before",
                    "28",
                ],
                "agentSession.earlierOperations",
                json!({"operationIds":[request,item],"beforeSequence":28}),
            ),
            (
                vec!["current-requests"],
                "agentSession.currentRequests",
                json!({}),
            ),
            (
                vec!["current-requests", "--version", &request, "--cursor", "12"],
                "agentSession.currentRequests",
                json!({"version":request,"cursor":12}),
            ),
            (
                vec![
                    "continuation-context",
                    "--workspace-id",
                    "worktree-shared",
                    "--cursor",
                    "5bb661:48",
                ],
                "agentSession.continuationContext",
                json!({"workspaceId":"worktree-shared","expectedCursor":{"epoch":"5bb661","sequence":48}}),
            ),
        ] {
            let command = Cli::try_parse_from(["chat", chat.as_str()].into_iter().chain(args))
                .unwrap()
                .chat;
            let mut params = extra;
            params["sessionId"] = json!(chat);
            assert_eq!(command.into_rpc(), (method, Some(params)));
        }
        assert!(Cli::try_parse_from(["chat", &chat, "current-requests", "--cursor", "1"]).is_err());
        assert!(
            Cli::try_parse_from(["chat", &chat, "earlier-operations", "--before", "1"]).is_err()
        );
        assert!(
            Cli::try_parse_from([
                "chat",
                &chat,
                "continuation-context",
                "--workspace-id",
                "foo",
                "--cursor",
                "other"
            ])
            .is_err()
        );
    }

    #[test]
    fn paired_file_choices_keep_their_order_and_omit_empty_fields() {
        let chat = Uuid::new_v4().to_string();
        let request = Uuid::new_v4().to_string();
        let one = Uuid::new_v4().to_string();
        let two = Uuid::new_v4().to_string();
        for action in ["send", "enqueue"] {
            let args = [
                "chat",
                &chat,
                action,
                "--request-id",
                &request,
                "--prompt",
                "review",
            ];
            let plain = Cli::try_parse_from(args).unwrap();
            assert!(!plain.chat.command.has_files());
            assert!(plain.chat.into_rpc().1.unwrap().get("files").is_none());
            let chosen =
                Cli::try_parse_from(args.into_iter().chain(["--file", &one, "--file", &two]))
                    .unwrap();
            assert!(chosen.chat.command.has_files());
            assert_eq!(
                chosen.chat.into_rpc().1.unwrap()["files"],
                json!([one, two])
            );
            assert!(Cli::try_parse_from(args.into_iter().chain(["--file", "file.txt"])).is_err());
        }
    }

    #[test]
    fn sending_the_reviewed_queue_preserves_order_and_versions() {
        let chat = Uuid::new_v4().to_string();
        let request = Uuid::new_v4().to_string();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let args = [
            "chat",
            &chat,
            "send-all",
            "--version",
            "snapshot",
            "--request-id",
            &request,
        ];
        assert!(Cli::try_parse_from(args).is_err());
        assert!(Cli::try_parse_from(args.into_iter().chain(["--item", "unknown:9"])).is_err());
        let cli = Cli::try_parse_from(args.into_iter().chain([
            "--item",
            &format!("{b}:5"),
            "--item",
            &format!("{a}:2"),
        ]))
        .unwrap();
        let (method, payload) = cli.chat.into_rpc();
        assert_eq!(method, "agentSession.queuedMessagesSendAll");
        assert_eq!(
            payload,
            Some(
                json!({"sessionId":chat,"version":"snapshot","requestId":request,
            "items":[{"id":b,"revision":5},{"id":a,"revision":2}]})
            )
        );
    }

    #[test]
    fn chat_find_wire_omits_unset_fields_and_requires_true_flags() {
        let id = Uuid::new_v4().to_string();
        let args = ["chat", &id, "find", "한글 🙂"];
        let request = Cli::try_parse_from(args).unwrap().chat;
        assert_eq!(
            request.into_rpc(),
            (
                "agentSession.find",
                Some(json!({"sessionId":id,"query":"한글 🙂"}))
            )
        );
        let request = Cli::try_parse_from(args.into_iter().chain([
            "--range",
            "2:16",
            "--before",
            "14",
            "--limit",
            "4",
            "--anchor",
            "7",
            "--index",
            "1",
            "--first-only",
            "--fold-search-variants",
        ]))
        .unwrap()
        .chat;
        let (method, params) = request.into_rpc();
        assert_eq!(method, "agentSession.find");
        assert_eq!(
            params,
            Some(
                json!({"sessionId":id,"query":"한글 🙂","range":{"from":2,"to":16},
            "before":14,"limit":4,"anchor":7,"index":1,"firstOnly":true,"foldSearchVariants":true})
            )
        );
        for bad in [
            json!({"query":"x","firstOnly":false}),
            json!({"query":"x","foldSearchVariants":false}),
            json!({"query":"x","range":{"from":1,"to":3,"chat":"foreign"}}),
            json!({"query":"x","account":"another"}),
        ] {
            assert!(serde_json::from_value::<Command>(json!({(method):bad})).is_err());
        }
        assert!(Cli::try_parse_from(args.into_iter().chain(["--range", "10:3"])).is_err());
    }
}
