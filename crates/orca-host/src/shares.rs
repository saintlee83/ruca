use crate::catalog::repo_id;
use anyhow::{Context, Result};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use orca_workspace::{Project, Store, Workspace, canonical_path};
use same_file::Handle;
use std::path::{Path, PathBuf};

pub(super) type Fault = (&'static str, &'static str);
pub(super) const DENIED: Fault = (
    "permission_denied",
    "This resource is not shared with this credential",
);
pub(super) const INVALID: Fault = ("invalid_params", "Invalid parameters for this method");

/// Check Windows' running list before any lookup on a registered WSL UNC path.
pub(super) fn guard_wsl(path: &Path) -> Result<(), Fault> {
    if let Some(blocked) = orca_remote::wsl::distro_block(path) {
        return Err((blocked.reason, "The selected WSL filesystem is unavailable"));
    }
    Ok(())
}

pub(super) struct Share {
    pub(super) supplied_path: PathBuf,
    pub project: PathBuf,
    pub path: PathBuf,
    pub session_cwd: PathBuf,
    pub id: String,
    pub root: Dir,
    identity: Handle,
}
pub(super) struct Shares(pub Vec<Share>);

impl Shares {
    pub fn installed_agents(
        &self,
        store: &Store,
        params: &serde_json::Value,
    ) -> Result<serde_json::Value, Fault> {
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
            if tree.is_none() {
                return Err(INVALID);
            }
            if host != "local" {
                return Err((
                    "worktree_execution_host_unresolved",
                    "Select the runtime that owns this workspace",
                ));
            }
        }
        let grant = if tree.is_some() || repo.is_some() {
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
            #[cfg(windows)]
            if orca_workspace::wsl_unc_distro(&share.path).is_some() {
                return Err((
                    "worktree_execution_host_unresolved",
                    "Query the runtime inside the workspace's WSL distribution",
                ));
            }
            share.active(store)?;
            Some(share)
        } else {
            None
        };
        let agents: Vec<_> = orca_terminal::agents::installed()
            .into_iter()
            .map(|agent| agent.id)
            .collect();
        let settings = store.agent_preferences().map_err(|_| {
            (
                "internal_error",
                "Could not read terminal agent preferences",
            )
        })?;
        if let Some(share) = grant {
            share.active(store)?;
        }
        Ok(serde_json::json!({"agents":agents,"settings":settings}))
    }

    pub fn diagnose(
        &self,
        store: &Store,
        params: &serde_json::Value,
    ) -> Result<serde_json::Value, Fault> {
        let path = params["path"]
            .as_str()
            .filter(|path| !path.trim().is_empty())
            .ok_or(INVALID)?;
        if params.as_object().is_none_or(|obj| obj.len() != 1) {
            return Err(INVALID);
        }
        let share = self
            .0
            .iter()
            .find(|s| Path::new(path) == s.path || Path::new(path) == s.supplied_path)
            .ok_or(DENIED)?;
        share.active(store)?;
        let unreadable = ("workspace_unavailable", "Could not inspect this workspace");
        let search = orca_workspace::diagnostics::search_path().map_err(|_| unreadable)?;
        let report = orca_workspace::diagnostics::inspect(&share.root, &share.path, |tool| {
            orca_workspace::diagnostics::locate(tool, &search).is_some()
        })
        .map_err(|_| unreadable)?;
        share.active(store)?;
        Ok(
            serde_json::json!({ "worktreePath":share.path, "checks":report.checks, "ok":report.ok() }),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn open(store: &Store, paths: &[PathBuf]) -> Result<Self> {
        let mut shares = Vec::new();
        for supplied_path in paths {
            let supplied_path = std::path::absolute(supplied_path)?;
            guard_wsl(&supplied_path)
                .map_err(|(code, message)| anyhow::anyhow!("{code}: {message}"))?;
            let path = canonical_path(&supplied_path)?;
            let project = store
                .list()?
                .into_iter()
                .find(|project| {
                    guard_wsl(&project.path).is_ok()
                        && store
                            .workspaces(project, false)
                            .is_ok_and(|rows| rows.iter().any(|w| w.path == path))
                })
                .with_context(|| {
                    format!(
                        "Choose an active, registered worktree to share: {}",
                        path.display()
                    )
                })?;
            shares.push(Share::open(supplied_path, path, project)?);
        }
        Ok(Self(shares))
    }
}

impl Share {
    pub fn primary(store: &Store, input: &Path) -> Result<Self> {
        let supplied_path = std::path::absolute(input)?;
        let project = store.get(&supplied_path)?;
        let path = canonical_path(&supplied_path)?;
        anyhow::ensure!(path == project.path, "Choose the registered project root");
        Self::open(supplied_path, path, project)
    }

    fn open(supplied_path: PathBuf, path: PathBuf, project: Project) -> Result<Self> {
        // The capability is fixed at startup, even if a parent directory is replaced later.
        let volume = path.ancestors().last().context("Missing filesystem root")?;
        let mut root = Dir::open_ambient_dir(volume, cap_std::ambient_authority())?;
        for part in path.strip_prefix(volume)?.iter() {
            root = root.open_dir_nofollow(part)?;
        }
        let identity = Handle::from_file(root.try_clone()?.into_std_file())?;
        Ok(Self {
            session_cwd: std::fs::canonicalize(&path)?,
            supplied_path,
            id: format!("{}::{}", repo_id(&project), path.display()),
            project: project.path,
            path,
            root,
            identity,
        })
    }
    pub fn directory(&self) -> &std::fs::File {
        self.identity.as_file()
    }
    pub fn matches(&self, selector: &str) -> bool {
        match selector.split_once(':') {
            Some(("id", id)) => self.id == id,
            Some(("path", p)) => self.path == Path::new(p) || self.supplied_path == Path::new(p),
            _ => {
                self.id == selector
                    || self.path == Path::new(selector)
                    || self.supplied_path == Path::new(selector)
            }
        }
    }
    pub fn active(&self, store: &Store) -> Result<(Workspace, Vec<PathBuf>), Fault> {
        let projects = store.list().map_err(|_| DENIED)?;
        let project = projects
            .iter()
            .find(|p| p.path == self.project)
            .ok_or(DENIED)?;
        guard_wsl(&self.path)?;
        if project.path != self.path {
            guard_wsl(&project.path)?;
        }
        let (active, archived) = store.partition_workspaces(project).map_err(|_| DENIED)?;
        let row = active
            .iter()
            .find(|w| w.path == self.path)
            .ok_or(DENIED)?
            .clone();
        if Handle::from_path(&self.path).map_err(|_| DENIED)? != self.identity {
            return Err(DENIED);
        }
        let nested = active
            .into_iter()
            .chain(archived)
            .map(|w| w.path)
            .chain(projects.into_iter().map(|p| p.path))
            .filter(|path| {
                path != &self.path
                    && (path.starts_with(&self.path)
                        || guard_wsl(path).is_ok()
                            && path.ancestors().skip(1).any(|ancestor| {
                                Handle::from_path(ancestor).is_ok_and(|h| h == self.identity)
                            }))
            })
            .collect();
        Ok((row, nested))
    }
}
