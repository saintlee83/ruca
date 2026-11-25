//! Desktop grants for one managed checkout, its published identity and one exact local revision.
use super::{Answer, DENIED, INVALID};
use crate::{
    catalog, files,
    shares::{Share, Shares, guard_wsl},
};
use anyhow::{Result, ensure};
use orca_workspace::{
    Store,
    lineage::archive::{Action, Approval},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(crate) struct Grant {
    approval: Approval,
    kind: Action,
    supplied: PathBuf,
    key: String,
    project: Share,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Params {
    worktree: String,
    #[serde(default)]
    host_id: Option<String>,
    #[serde(default)]
    setup_decision: Option<String>,
}
impl Grant {
    pub fn open(
        store: &Store,
        fields: &[String],
        kind: Action,
        credentials: &[Option<&Path>],
    ) -> Result<Option<Self>> {
        if fields.is_empty() {
            return Ok(None);
        }
        let [repo, path, head, instance] = fields else {
            anyhow::bail!(
                "Select a registered primary project, managed checkout, full approved commit and original published UUID"
            )
        };
        let supplied = std::path::absolute(path)?;
        guard_wsl(&supplied).map_err(|(_, reason)| anyhow::anyhow!(reason))?;
        let project = Share::primary(store, Path::new(repo))?;
        files::validate_edits(std::slice::from_ref(&project), store, credentials)?;
        let p = store.get(&project.path)?;
        let approval = Approval::open(store, &p, &supplied, head, instance, kind)?;
        if approval.has_original_checkout() {
            let target = Shares::open(store, std::slice::from_ref(&supplied))?;
            files::validate_scopes(&target.0, store, credentials, true)?;
        }
        // The original directory can be absent when the owner restarts a host to restore.
        // A credential path under that destination always makes the grant ineligible.
        for f in credentials.iter().flatten() {
            let abs = std::path::absolute(f)?;
            for file in std::iter::once(abs.clone()).chain(
                abs.try_exists()?
                    .then(|| orca_workspace::canonical_path(&abs))
                    .transpose()?,
            ) {
                let parent = file
                    .parent()
                    .ok_or_else(|| anyhow::anyhow!("Missing credential directory"))?;
                ensure!(
                    !orca_workspace::canonical_path(parent)?.starts_with(&approval.path),
                    "Keep host credentials outside the managed checkout"
                );
            }
        }
        let key = format!("{}::{}", p.runtime_id(), approval.path.display());
        Ok(Some(Self {
            approval,
            kind,
            supplied,
            key,
            project,
        }))
    }
    pub fn call(&self, store: &Store, params: Value) -> Answer {
        if ["hostId", "setupDecision"]
            .iter()
            .any(|key| params.get(key).is_some_and(Value::is_null))
        {
            return Err(INVALID);
        }
        let req: Params = serde_json::from_value(params).map_err(|_| INVALID)?;
        if req.host_id.as_deref().is_some_and(|id| id != "local") {
            return Err(DENIED);
        }
        let path = Path::new(req.worktree.strip_prefix("path:").unwrap_or(&req.worktree));
        if req.worktree.strip_prefix("id:").unwrap_or(&req.worktree) != self.key
            && path != self.approval.path
            && path != self.supplied
        {
            return Err(DENIED);
        }
        if req
            .setup_decision
            .as_deref()
            .is_some_and(|v| self.kind != Action::Restore || v != "skip")
        {
            return Err(INVALID);
        }
        files::check_root(&self.project)?;
        let g = &self.approval;
        let execute = || g.execute(store);
        let result = match self.kind {
            Action::Restore => execute(),
            Action::Archive => orca_sessions::Store::at(store.profile_dir()).and_then(|sessions| {
                sessions.with_starts_paused(|| {
                    if orca_sessions::activity::checkout_busy(store.profile_dir(), &g.path)? {
                        return Err(io::Error::other("Checkout has an active terminal"));
                    }
                    execute()
                })
            }),
        }.map_err(|error| match error.kind() {
            io::ErrorKind::PermissionDenied => DENIED,
            _ => ("worktree_archive_conflict", "The checkout, branch or archive operation is unavailable. The owner can inspect archive-status."),
        })?;
        match self.kind {
            Action::Archive => {
                Ok(json!({"worktreeId":self.key,"path":result.path,"branch":result.branch}))
            }
            Action::Restore => {
                let row = catalog::selected_restored_worktree(store, &g.project, &result)?;
                g.verify_restored(store, &result).map_err(|_| DENIED)?;
                Ok(json!({"worktree": row}))
            }
        }
    }
}
