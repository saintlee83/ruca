//! Aggregate-only reports over owner-selected workspaces. Never forward
//! arbitrary usage calls or accept paths inside a provider's private home.
use crate::{
    chat_store::Pinned,
    shares::{DENIED, Fault, INVALID},
    worktree_ps::Grant,
};
use ruca_workspace::Store;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const UNAVAILABLE: Fault = (
    "usage_unavailable",
    "Could not load this workspace's usage totals",
);
pub(super) struct Grants {
    db: Pinned,
    grants: Vec<Grant>,
}
impl Grants {
    pub(super) fn open(
        store: &Store,
        worktrees: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> anyhow::Result<Option<Self>> {
        if worktrees.is_empty() {
            return Ok(None);
        }
        let grants = Grant::capture(store, worktrees, credentials, true)?;
        ruca_sessions::Store::at(store.profile_dir())?.chats()?;
        Ok(Some(Self {
            db: Pinned::open(store.profile_dir())?,
            grants,
        }))
    }
    pub(super) fn query(&self, store: &Store, params: Value) -> Result<Value, Fault> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            method: String,
            params: ruca_remote::usage::Query,
        }
        let request: Request = serde_json::from_value(params).map_err(|_| INVALID)?;
        if request.method != ruca_remote::usage::METHOD {
            return Err(DENIED);
        }
        let p = request.params;
        if p.worktree.is_empty()
            || p.worktree.len() > 4096
            || !(1..=366).contains(&p.days)
            || p.through_ms.is_some_and(|v| v > 9_007_199_254_740_991)
        {
            return Err(INVALID);
        }
        let grant = self
            .grants
            .iter()
            .find(|g| g.share.matches(&p.worktree))
            .ok_or(DENIED)?;
        let chats = self.db.lock(UNAVAILABLE)?;
        let _guard = grant.hold_registration(store).map_err(|_| DENIED)?;
        grant.active(store)?;
        let report = chats
            .workspace_usage(&grant.share.session_cwd, p.days, p.through_ms, p.daily)
            .map_err(|_| UNAVAILABLE)?;
        grant.active(store)?;
        Ok(json!(report))
    }
}
