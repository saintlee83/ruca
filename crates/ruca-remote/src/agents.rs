//! Inspect selected structured chats and directly launched CLI agents.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const READ: &str = "ruca.agents.read.v1";
pub const CHAT: &str = "ruca.agents.launch.chat.v1";
pub const TERMINAL: &str = "ruca.agents.launch.terminal.v1";

#[derive(clap::ValueEnum, Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Surface {
    Chat,
    Terminal,
}
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetKind {
    #[default]
    Existing,
}
#[derive(clap::Args, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    #[arg(skip)]
    pub kind: TargetKind,
    #[arg(long, allow_hyphen_values = true)]
    pub worktree: String,
}
#[derive(clap::ValueEnum, Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Working,
    Waiting,
    Done,
    Blocked,
    Unknown,
}
fn limit() -> u16 {
    20
}
crate::rpc_commands::rpc_commands! {
    /// List only approved chats and verified, directly started terminal agents.
    List=>"agent.list" {
        #[arg(long="worktree",allow_hyphen_values=true)] worktree_id:Option<String>,
        #[arg(long)] state:Option<State>,
    }
    /// Inspect one shared agent using the session ID returned by list.
    Show=>"agent.show"{id:Uuid}
    /// Read recent chat messages or visible terminal lines.
    Read=>"agent.read"{
        id:Uuid, #[arg(long,default_value_t=limit())] #[serde(default="limit")] limit:u16,
    }
    /// Resolve a live headless tab and leaf on this exact workspace.
    Pane=>"terminal.resolvePane"{pane_key:String,#[arg(long="worktree")]worktree_id:String}
    /// Return the verified agent session ID for a live terminal pane.
    TerminalId=>"terminal.agentId"{pane_key:String,#[arg(long="worktree")]worktree_id:String}
    /// Start the selected agent. Use the host's slot UUID for a chat.
    Launch=>"agent.launch"{
        agent:String, #[arg(long)] operation_id:Uuid, #[arg(long)] surface:Surface,
        #[command(flatten)]target:Target,
    }
    /// Recover a verified launch without starting a new process or chat.
    Replay=>"agent.launchReplay"{
        agent:String, #[arg(long)] operation_id:Uuid, #[arg(long)] surface:Surface,
        #[command(flatten)]target:Target,
    }
}
impl Command {
    pub(crate) fn capability(&self) -> &'static str {
        match self {
            Self::Launch { surface, .. } | Self::Replay { surface, .. } => match surface {
                Surface::Chat => CHAT,
                Surface::Terminal => TERMINAL,
            },
            _ => READ,
        }
    }
}
