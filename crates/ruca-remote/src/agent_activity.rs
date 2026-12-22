//! Native pane activity, scoped to one explicitly selected host worktree.
pub use ruca_sessions::chat::marks::{Command, Patch};
use serde_json::{Value, json};

pub const READ: &str = "ruca.agentActivity.read.v1";
pub const EDIT: &str = "ruca.agentActivity.edit.v1";
pub const CONTEXT: &str = "ruca.agentActivity.context.v1";

#[derive(clap::Args)]
pub struct Request {
    #[arg(long)]
    pub worktree: String,
    #[command(subcommand)]
    pub command: Command,
}

impl Request {
    pub(crate) fn into_rpc(self) -> (&'static str, Option<Value>) {
        let method = self.command.method();
        let mut params = json!(self.command)[method].take();
        params["worktree"] = self.worktree.into();
        (method, Some(params))
    }

    pub(crate) fn capability(&self) -> &'static str {
        match self.command {
            Command::Orchestration { .. } => CONTEXT,
            Command::Marks { .. } => READ,
            _ => EDIT,
        }
    }
}
