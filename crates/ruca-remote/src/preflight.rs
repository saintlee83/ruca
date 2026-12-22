//! Workspace-qualified reads of the native launcher's model choices.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const CAPABILITY: &str = "ruca.preflight.agentModels.v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Codex,
    Claude,
    Gemini,
    #[value(name = "opencode")]
    OpenCode,
    #[value(name = "opencode2")]
    OpenCode2,
}

impl Agent {
    pub fn id(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Gemini => "gemini",
            Self::OpenCode => "opencode",
            Self::OpenCode2 => "opencode2",
        }
    }
}

#[derive(clap::Args, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentModels {
    /// Installed native chat agent.
    pub agent: Agent,
    /// Exact shared worktree ID or a folder ID starting with `folder:`.
    #[arg(long, allow_hyphen_values = true)]
    pub worktree_id: String,
    /// The selected runtime must own this workspace locally.
    #[arg(long, default_value = "local")]
    pub worktree_host_id: String,
}

impl AgentModels {
    pub(crate) fn into_rpc(self) -> (&'static str, Option<Value>) {
        ("preflight.agentModels", Some(json!(self)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        models: AgentModels,
    }

    #[test]
    fn agent_models_requires_an_explicit_workspace_and_native_agent() {
        for name in ["claude", "codex", "gemini", "opencode", "opencode2"] {
            let cmd = Cli::try_parse_from(["agent-models", name, "--worktree-id", "folder:demo"])
                .unwrap();
            assert_eq!(cmd.models.agent.id(), name);
            assert_eq!(
                cmd.models.into_rpc(),
                (
                    "preflight.agentModels",
                    Some(json!({"worktreeId":"folder:demo","worktreeHostId":"local","agent":name}))
                )
            );
        }
        assert!(Cli::try_parse_from(["agent-models", "codex"]).is_err());
        assert!(
            Cli::try_parse_from(["agent-models", "other", "--worktree-id", "folder:demo"]).is_err()
        );
        for bad in [
            json!({"agent":"codex","worktreeId":"folder:demo"}),
            json!({"agent":"codex","worktreeHostId":"local"}),
            json!({"agent":"codex","worktreeId":"folder:demo","worktreeHostId":"local","accountId":"override"}),
        ] {
            assert!(serde_json::from_value::<AgentModels>(bad).is_err());
        }
    }
}
