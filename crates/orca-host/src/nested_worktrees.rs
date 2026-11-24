use crate::shares::{DENIED, Fault, INVALID, Share, Shares};
use anyhow::{Result, ensure};
use orca_workspace::{Project, ProjectKind, Store};
use serde_json::{Value, json};
use std::path::PathBuf;

pub(super) struct Previews(Vec<(Share, Project, String)>);

impl Previews {
    pub fn open(store: &Store, paths: &[PathBuf]) -> Result<Self> {
        let mut grants = Vec::new();
        for share in Shares::open(store, paths)?.0 {
            let project = store.get(&share.project)?;
            ensure!(
                project.kind == ProjectKind::Git && project.path != share.path,
                "Choose a registered linked Git worktree for its removal preview"
            );
            let id = store.grant_repo_settings(&project)?;
            grants.push((share, project, id));
        }
        Ok(Self(grants))
    }

    pub fn query(&self, store: &Store, p: &Value) -> Result<Value, Fault> {
        if self.0.is_empty() {
            return Err(DENIED);
        }
        let selector = p["worktree"].as_str().ok_or(INVALID)?;
        if p.as_object()
            .is_none_or(|map| map.keys().any(|k| k != "hostId" && k != "worktree"))
            || p.get("hostId").is_some_and(|v| v != "local")
        {
            return Err(INVALID);
        }
        let (share, project, generation) = self
            .0
            .iter()
            .find(|(s, _, _)| s.matches(selector))
            .ok_or(DENIED)?;
        let active = || {
            crate::files::check_root(share)?;
            share.active(store)?;
            store
                .repo_settings_grant_active(project, generation)
                .map_err(|_| DENIED)?
                .then_some(())
                .ok_or(DENIED)
        };
        active()?;
        let plan = store
            .preview_nested_removal(project, &share.path)
            .map_err(|_| {
                (
                    "preview_unavailable",
                    "Could not preview nested linked checkouts",
                )
            })?;
        active()?;
        Ok(json!(plan))
    }
}
