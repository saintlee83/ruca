//! Inputs accepted by both the local owner and paired cleanup review commands.
use anyhow::{Result, ensure};
use clap::Args;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod stream;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use stream::stream;
pub const SCANS: &str = "ruca.cleanup.scans.v1";
pub const CHAT_HISTORY_USAGE: &str = "ruca.cleanup.chatHistoryUsage.v1";
pub const OLD_CHATS: &str = "ruca.cleanup.oldChats";
pub const OLD_CHAT_INVENTORY: &str = "ruca.cleanup.old-chat-inventory.v1";
pub const ARCHIVE: &str = "ruca.cleanup.archive.v1";
use serde_json::{Value, json};
use std::{fs::File, io::Read, path::PathBuf};
#[derive(Args)]
pub struct Scan {
    #[arg(long = "worktree-id", allow_hyphen_values = true)]
    pub ids: Vec<String>,
    #[arg(long = "skip-git", allow_hyphen_values = true)]
    pub skip_git: Vec<String>,
    #[arg(long)]
    pub all: bool,
    #[arg(long)]
    pub refresh_activity: bool,
}
impl Scan {
    pub fn params(&self) -> Value {
        let mut params = json!({"includeAllWorkspaces":self.all,"refreshActivity":self.refresh_activity,"skipGitWorktreeIds":self.skip_git});
        if !self.ids.is_empty() {
            params["worktreeIds"] = json!(self.ids);
        }
        params
    }
}
#[derive(Args)]
pub struct Preview {
    /// Include unsaved editors in this connection's preview; reports disappear at disconnect.
    #[arg(long = "unsaved-worktree", allow_hyphen_values = true)]
    pub unsaved: Vec<String>,
    #[arg(long)]
    pub rules: Option<PathBuf>,
}
impl Preview {
    pub fn params(&self) -> Result<Value> {
        Ok(if let Some(path) = &self.rules {
            let mut raw = Vec::new();
            File::open(path)?.take(16385).read_to_end(&mut raw)?;
            ensure!(
                raw.len() <= 16384,
                "Choose a rules document no larger than 16 KiB"
            );
            json!({"rules":serde_json::from_slice::<Value>(&raw)?})
        } else {
            json!({})
        })
    }
}
