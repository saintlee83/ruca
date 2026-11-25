//! Resolve agent inventory against the execution host chosen by the owner.
use super::{DENIED, Fault, INVALID, Share, Shares};
use crate::catalog;
use ruca_workspace::{Project, ProjectKind, Store};
use serde_json::{Value, json};

fn native(share: &Share, store: &Store) -> Result<(), Fault> {
    #[cfg(windows)]
    if ruca_workspace::wsl_unc_distro(&share.path).is_some() {
        return Err((
            "worktree_execution_host_unresolved",
            "Query the runtime inside the workspace's WSL distribution",
        ));
    }
    share.active(store).map(|_| ())
}

impl Shares {
    pub fn project_launch_context(
        &self,
        store: &Store,
        params: &Value,
        inventory: &crate::agent_path::Inventory,
    ) -> Result<Value, Fault> {
        let project = params
            .get("project")
            .and_then(Value::as_object)
            .ok_or(INVALID)?;
        let selector = project
            .get("repo")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && id.len() <= 4096)
            .ok_or(INVALID)?;
        if params.as_object().is_none_or(|p| p.len() != 1) || project.len() != 1 {
            return Err(INVALID);
        }
        let select = || -> Result<(Project, &Share), Fault> {
            let mut selected = None;
            for project in store.list().map_err(|_| DENIED)? {
                if !catalog::repo_matches(&project, selector) {
                    continue;
                }
                let Some(share) = self
                    .0
                    .iter()
                    .find(|s| s.path == project.path && s.path == s.project)
                else {
                    continue;
                };
                if selected.replace((project, share)).is_some() {
                    return Err((
                        "selector_ambiguous",
                        "Multiple shared projects match this selector",
                    ));
                }
            }
            selected.ok_or(DENIED)
        };
        let (project, share) = select()?;
        native(share, store)?;
        let agents = inventory.ids();
        let (current, share) = select()?;
        if current != project {
            return Err(DENIED);
        }
        native(share, store)?;
        let id = format!("repo:{}", project.runtime_id());
        let platform = catalog::platform();
        let (kind, reason, key) = if cfg!(windows) {
            (
                "windows-host",
                "global-default",
                format!("{id}:windows-host"),
            )
        } else {
            (
                "local-host",
                "non-windows",
                format!("{id}:local-host:{platform}"),
            )
        };
        let workspace = match project.kind {
            ProjectKind::Git => "git-worktree",
            ProjectKind::Folder => "folder",
        };
        Ok(
            json!({"agents":agents,"workspaceKind":workspace,"executionContext":{"kind":"host","projectRuntime":{
            "status":"resolved","runtime":{"kind":kind,"hostPlatform":platform,"projectId":id,"reason":reason,"cacheKey":key}}}}),
        )
    }

    pub fn agent_scope(&self, store: &Store, params: &Value) -> Result<Option<&Share>, Fault> {
        let fields = params.as_object().ok_or(INVALID)?;
        for (key, value) in fields {
            if !matches!(key.as_str(), "worktreeId" | "repoId" | "worktreeHostId")
                || value
                    .as_str()
                    .is_none_or(|s| s.is_empty() || s.len() > 4096)
            {
                return Err(INVALID);
            }
        }
        let tree = params["worktreeId"].as_str();
        let repo = params["repoId"].as_str();
        if let Some(host) = params["worktreeHostId"].as_str() {
            if tree.is_none() || tree == Some("global-floating-terminal") {
                return Err(INVALID);
            }
            if host != "local" {
                return Err((
                    "worktree_execution_host_unresolved",
                    "Select the runtime that owns this workspace",
                ));
            }
        }
        if tree.is_some() || repo.is_some() {
            let share = self
                .0
                .iter()
                .find(|s| {
                    let repo_id = s.id.split_once("::").map(|(repo, _)| repo);
                    if repo.is_some() && repo_id != repo {
                        return false;
                    }
                    match tree {
                        None => true,
                        Some(id) if id.starts_with("folder:") => {
                            s.path == s.project
                                && store.folder_registration(&s.path).is_ok_and(|r| {
                                    Some(r.folder_workspace_id.as_str())
                                        == id.strip_prefix("folder:")
                                })
                        }
                        Some(id) => id.strip_prefix("worktree:").unwrap_or(id) == s.id,
                    }
                })
                .ok_or(DENIED)?;
            native(share, store)?;
            Ok(Some(share))
        } else {
            Ok(None)
        }
    }
    pub fn installed_agents(
        &self,
        store: &Store,
        params: &Value,
        with_settings: bool,
        inventory: &crate::agent_path::Inventory,
    ) -> Result<Value, Fault> {
        let grant = self.agent_scope(store, params)?;
        let agents = inventory.ids();
        let result = if with_settings {
            let settings = store.agent_preferences().map_err(|_| {
                (
                    "internal_error",
                    "Could not read terminal agent preferences",
                )
            })?;
            json!({"agents":agents,"settings":settings})
        } else {
            json!(agents)
        };
        if let Some(share) = grant
            && !self
                .agent_scope(store, params)?
                .is_some_and(|current| std::ptr::eq(current, share))
        {
            return Err(DENIED);
        }
        Ok(result)
    }
}
