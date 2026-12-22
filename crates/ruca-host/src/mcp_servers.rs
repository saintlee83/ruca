//! An explicit, read-only view of reviewed MCP definitions. Configuration
//! diagnostics do not stand in for the agents' live connection checks.
mod document;
mod inventory;
mod preview;
mod source;
#[cfg(test)]
mod tests;

use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Result, ensure};
use inventory::Inventory;
use ruca_remote::mcp_servers::PASTE_LIMIT;
use ruca_workspace::Store;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

const LIST: &str = "mcpServers.list";
const DETAILS: &str = "mcpServers.details";
const PREVIEW: &str = "mcpServers.previewPaste";
const PROBLEMS: &str = "ruca.mcpServers.configProblems";
const BAD_PASTE: Fault = (
    "mcp_preview_invalid",
    "Use a supported MCP configuration, a direct HTTP URL or a simple command",
);
const LIMIT: Fault = (
    "mcp_metadata_limit",
    "Reduce the number or size of the selected server definitions",
);

#[derive(clap::Args, Default)]
#[group(skip)]
pub(super) struct Options {
    /// Share read-only metadata from .mcp.json at this registered workspace root.
    /// Restart with a renewed grant after a configuration change.
    #[arg(long, value_name = "WORKTREE")]
    share_mcp_servers: Vec<PathBuf>,
    /// Share only metadata in the profile's mcp-servers/.orca/bot-tools.json.
    /// No agent settings, credential storage or home-directory discovery.
    #[arg(long)]
    share_user_mcp_servers: bool,
    /// Allow pasted definitions to be previewed against the approved MCP names.
    /// Nothing is written, executed or connected.
    #[arg(long)]
    allow_mcp_paste_preview: bool,
}

pub(super) fn handles(method: &str) -> bool {
    matches!(method, LIST | DETAILS | PREVIEW | PROBLEMS)
}

pub(super) struct Grants {
    sources: Vec<source::Pin>,
    inventory: Inventory,
    preview: bool,
    slot: Mutex<()>,
}

impl Grants {
    pub(super) fn open(store: &Store, o: Options, credentials: &[Option<&Path>]) -> Result<Self> {
        ensure!(
            o.share_mcp_servers.len() <= 16,
            "Select at most 16 workspaces for MCP inventory"
        );
        ensure!(
            !o.allow_mcp_paste_preview
                || o.share_user_mcp_servers
                || !o.share_mcp_servers.is_empty(),
            "Choose a user or workspace MCP scope to preview names against"
        );
        let mut inventory = Inventory::default();
        let sources = source::capture(store, &o, credentials, &mut inventory).map_err(|_| {
            anyhow::anyhow!(
                "Choose active, unlinked MCP sources outside private or nested locations"
            )
        })?;
        Ok(Self {
            sources,
            inventory,
            preview: o.allow_mcp_paste_preview,
            slot: Mutex::new(()),
        })
    }
    pub(super) fn enabled(&self) -> bool {
        !self.sources.is_empty()
    }
    pub(super) fn preview_enabled(&self) -> bool {
        self.preview
    }
    pub(super) fn query(&self, store: &Store, method: &str, p: &Value) -> Result<Value, Fault> {
        if !self.enabled() || method == PREVIEW && !self.preview {
            return Err(DENIED);
        }
        let fields = p.as_object().ok_or(INVALID)?;
        let _slot = self
            .slot
            .try_lock()
            .map_err(|_| ("mcp_metadata_busy", "Another inventory read is in progress"))?;
        let _guard = self
            .sources
            .iter()
            .find_map(|s| s.hold(store))
            .transpose()?;
        let verify = || self.sources.iter().try_for_each(|s| s.verify(store));
        verify()?;
        let answer = match method {
            LIST if fields.is_empty() => self.inventory.list(),
            PROBLEMS if fields.is_empty() => self.inventory.problems(),
            DETAILS if fields.len() == 1 => {
                let id = p["id"]
                    .as_str()
                    .filter(|id| inventory::identifier(id))
                    .ok_or(INVALID)?;
                self.inventory.details(id)?
            }
            PREVIEW if fields.len() == 1 => {
                let source = p["source"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty() && s.len() <= PASTE_LIMIT && !s.contains('\0'))
                    .ok_or(INVALID)?;
                let servers = preview::parse(source, self.inventory.names()?)?;
                json!({"servers":servers})
            }
            _ => return Err(INVALID),
        };
        if serde_json::to_vec(&answer).map_err(|_| LIMIT)?.len() > 512 * 1024 {
            return Err(LIMIT);
        }
        verify()?;
        Ok(answer)
    }
}
