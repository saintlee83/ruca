//! Inspect selected structured chats and directly launched CLI agents.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const READ: &str = "ruca.agents.read.v1";
pub const CHAT: &str = "ruca.agents.launch.chat.v1";
pub const TERMINAL: &str = "ruca.agents.launch.terminal.v1";
pub const DELIVERY: &str = "ruca.agents.delivery.v1";
pub const WAIT_MAX_MS: u64 = 600_000;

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

fn wait_ms() -> u64 {
    60_000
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
    /// Send once to a controlled native chat. A busy or paused queue can require manual delivery.
    Send=>"agent.send" {
        id:Uuid,
        #[arg(long)] request_id:Uuid,
        #[arg(long)] text:String,
        #[arg(skip)] #[serde(default,skip_serializing_if="std::ops::Not::not")] now:bool,
    }
    /// Wait for this send's own receipt. A timeout never cancels the provider turn.
    Wait=>"agent.wait" {
        request_id:Uuid,
        #[arg(long,default_value_t=wait_ms(),value_parser=clap::value_parser!(u64).range(1..=WAIT_MAX_MS))]
        #[serde(default="wait_ms")] timeout_ms:u64,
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
            Self::Send { .. } | Self::Wait { .. } => DELIVERY,
            Self::Launch { surface, .. } | Self::Replay { surface, .. } => match surface {
                Surface::Chat => CHAT,
                Surface::Terminal => TERMINAL,
            },
            _ => READ,
        }
    }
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

    #[test]
    fn send_requires_a_receipt_key_and_wait_can_only_select_that_key() {
        let chat = Uuid::new_v4().to_string();
        let key = Uuid::new_v4().to_string();
        let send = ["agent", "send", &chat, "--text", "one message"];
        assert!(Cli::try_parse_from(send).is_err());
        let request = Cli::try_parse_from(send.into_iter().chain(["--request-id", &key]))
            .unwrap()
            .command;
        assert_eq!(request.capability(), DELIVERY);
        assert_eq!(
            request.rpc(),
            (
                "agent.send",
                Some(json!({"id":chat,"text":"one message","requestId":key}))
            )
        );
        let wait = ["agent", "wait", &key];
        let request = Cli::try_parse_from(wait).unwrap().command;
        assert_eq!(request.capability(), DELIVERY);
        assert_eq!(
            request.rpc(),
            (
                "agent.wait",
                Some(json!({"requestId":key,"timeoutMs":60_000}))
            )
        );
        for invalid in ["0", "600001"] {
            assert!(
                Cli::try_parse_from(wait.into_iter().chain(["--timeout-ms", invalid])).is_err()
            );
        }
        assert!(Cli::try_parse_from(wait.into_iter().chain(["--timeout-ms", "600000"])).is_ok());
        assert!(
            serde_json::from_value::<Command>(json!({"agent.wait":{"requestId":key,"id":chat}}))
                .is_err()
        );
    }
}
