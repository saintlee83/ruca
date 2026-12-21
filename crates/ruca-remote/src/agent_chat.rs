//! Session-specific chat access on paired Ruca hosts.
use serde_json::Value;
use uuid::Uuid;
pub const CONTEXT: &str = "ruca.agentChat.commands.v1";
pub const CLOSE: &str = "ruca.agentChat.closeTurn.v1";
pub const TITLE: &str = "ruca.agentChat.title.v1";
pub const QUEUE_DELIVERY: &str = "ruca.agentChat.queueDelivery.v1";
pub const QUEUE_HOLD: &str = "ruca.agentChat.editHold.v1";
pub const CONTINUE: &str = "ruca.agentChat.continue.v1";
pub const CREATE: &str = "ruca.agentChat.create.v1";
pub const CAPABILITY: &str = "ruca.agentChat.v1";
pub const APPROVALS: &str = "ruca.agentChat.approvals.v1";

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

fn page() -> u16 {
    10
}

crate::rpc_commands::rpc_commands! {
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
    /// Inspect context boundaries and any approved context command.
    Commands => "agentSession.commands" {}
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
    }
    /// Queue once and request immediate delivery. Reuse the UUID on retry.
    Send => "agentSession.send" {
        #[arg(long)] request_id:Uuid,
        #[arg(long)] prompt:String,
        #[arg(long="image")] #[serde(default)] images:Vec<Uuid>,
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
    /// Stop this exact turn. Never cancels a newer one.
    Cancel => "agentSession.cancel" {turn:u64}
}
fn queue_page() -> u16 {
    3
}
