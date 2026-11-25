use crate::{
    files,
    shares::{DENIED, Fault, INVALID, Share, Shares, guard_wsl},
};
use anyhow::{Result, ensure};
use orca_workspace::{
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
    pub fn open(store: &Store, paths: &[PathBuf], credentials: &[Option<&Path>]) -> Result<Self> {
        ensure!(
            paths.len() <= MAX_ROWS,
            "Choose at most 256 worktree order grants"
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
