use crate::{
    files,
    shares::{DENIED, Fault, INVALID, Share, Shares, guard_wsl},
};
use anyhow::{Result, ensure};
use ruca_workspace::{
    Store,
    worktree_order::{MAX_ROWS, Target},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

pub(super) struct Grants(BTreeMap<String, (Share, Target)>);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    ordered_ids: Vec<String>,
    #[serde(default)]
    host_ids: Option<Vec<String>>,
}

impl Grants {
    pub fn enabled(&self) -> bool {
        !self.0.is_empty()
    }
    pub fn open(store: &Store, paths: &[PathBuf], credentials: &[Option<&Path>]) -> Result<Self> {
        ensure!(
            paths.len() <= MAX_ROWS,
            "Choose at most 256 worktree grants"
        );
        let shares = Shares::open(store, paths)?.0;
        files::validate_edits(&shares, store, credentials)?;
        let mut grants = BTreeMap::new();
        for share in shares {
            let target = Target::capture(store, &store.get(&share.project)?, &share.path)?;
            grants.insert(share.id.clone(), (share, target));
        }
        Ok(Self(grants))
    }
    pub fn edit(&self, store: &Store, params: Value) -> Result<Value, Fault> {
        if self.0.is_empty() {
            return Err(DENIED);
        }
        let input: ruca_remote::WorktreeSet =
            serde_json::from_value(params).map_err(|_| INVALID)?;
        if input.worktree.is_empty() {
            return Err(INVALID);
        }
        let (share, target) = self
            .0
            .values()
            .find(|(s, _)| s.matches(&input.worktree))
            .ok_or(DENIED)?;
        guard_wsl(&share.project)?;
        guard_wsl(&share.path)?;
        files::check_root(share)?;
        let patch = ruca_workspace::workspace_meta::Patch {
            name: input.display_name,
            comment: input.comment,
            pinned: input.is_pinned,
            unread: input.is_unread,
            ..Default::default()
        };
        let (project, row, meta) = target
            .update(store, patch)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::InvalidInput {
                    INVALID
                } else {
                    ("internal_error", "Could not update the selected checkout")
                }
            })?
            .ok_or(DENIED)?;
        Ok(json!({"worktree":crate::catalog::selected_worktree_row(&project,(row,meta))}))
    }
    pub fn persist(&self, store: &Store, params: Value) -> Result<Value, Fault> {
        if self.0.is_empty() {
            return Err(DENIED);
        }
        if params.get("hostIds").is_some_and(Value::is_null) {
            return Err(INVALID);
        }
        let request: Request = serde_json::from_value(params).map_err(|_| INVALID)?;
        if request.ordered_ids.len() > MAX_ROWS
            || request
                .host_ids
                .as_ref()
                .is_some_and(|h| h.len() > MAX_ROWS)
        {
            return Err(INVALID);
        }
        let hosts = request
            .host_ids
            .filter(|h| h.len() == request.ordered_ids.len());
        let mut seen = BTreeSet::new();
        let selected = request
            .ordered_ids
            .iter()
            .enumerate()
            .filter_map(|(i, id)| {
                if !seen.insert(id) || hosts.as_ref().is_some_and(|h| h[i] != "local") {
                    return None;
                }
                let (share, target) = self.0.get(id)?;
                guard_wsl(&share.project).ok()?;
                guard_wsl(&share.path).ok()?;
                files::check_root(share).ok()?;
                Some(target)
            })
            .collect::<Vec<_>>();
        let updated = store
            .persist_worktree_order(&selected)
            .map_err(|_| ("internal_error", "Could not save worktree order"))?;
        Ok(json!({"updated":updated}))
    }
}
