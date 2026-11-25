//! Resolve a selected local reference without contacting a Linear account.
use crate::{
    files,
    shares::{DENIED, Fault, INVALID},
    worktree_ps::Grant,
};
use orca_workspace::{Store, references::CurrentLinearIssue};
use same_file::Handle;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use uuid::Uuid;

const REQUIRED: Fault = (
    "linear_issue_required",
    "Could not verify a current Linear-linked worktree",
);
const MISMATCH: Fault = (
    "linear_permission_denied",
    "Worktree context does not match the caller terminal or directory",
);
const NO_LINK: Fault = (
    "linear_no_linked_issue",
    "Select exactly one Linear issue in the current worktree",
);

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Context {
    cwd: Option<String>,
    worktree_id: Option<String>,
    terminal_handle: Option<String>,
    remote: bool,
}

pub(super) struct Selection<'a> {
    pub issue: CurrentLinearIssue,
    grant: &'a Grant,
    worktree_id: String,
}

pub(super) struct Grants {
    grants: Vec<Grant>,
    protected: Vec<Handle>,
}

impl Grants {
    pub fn open(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> anyhow::Result<Self> {
        let (grants, protected) = Grant::capture_protected(store, paths, credentials, true)?;
        Ok(Self { grants, protected })
    }

    pub fn enabled(&self) -> bool {
        !self.grants.is_empty()
    }

    fn terminal(&self, store: &Store, handle: &str) -> Result<Option<&Grant>, Fault> {
        let Ok(id) = Uuid::parse_str(handle) else {
            return Ok(None);
        };
        if !store
            .profile_dir()
            .join("sessions")
            .try_exists()
            .map_err(|_| REQUIRED)?
        {
            return Ok(None);
        }
        let sessions = orca_sessions::Store::at(store.profile_dir()).map_err(|_| REQUIRED)?;
        let session = match sessions.open(id) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(REQUIRED),
        };
        let info = session.info().map_err(|_| REQUIRED)?;
        if info.state != orca_sessions::State::Running {
            return Err(REQUIRED);
        }
        let grant = self
            .grants
            .iter()
            .find(|g| g.share.session_cwd == info.cwd)
            .ok_or(REQUIRED)?;
        grant.active(store).map_err(|_| REQUIRED)?;
        if session
            .launch_directory_matches(grant.share.directory())
            .map_err(|_| REQUIRED)?
            != Some(true)
        {
            return Err(REQUIRED);
        }
        Ok(Some(grant))
    }

    fn select(&self, store: &Store, context: &Context) -> Result<(&Grant, String), Fault> {
        let mut found = None;
        if let Some(handle) = &context.terminal_handle {
            found = self.terminal(store, handle)?;
            if found.is_none() && (context.remote || context.worktree_id.is_some()) {
                return Err(REQUIRED);
            }
        }
        if found.is_none() && !context.remote {
            let cwd = Path::new(context.cwd.as_deref().ok_or(REQUIRED)?);
            if !cwd.is_absolute() {
                return Err(REQUIRED);
            }
            for grant in &self.grants {
                let share = &grant.share;
                let Some(suffix) = cwd
                    .strip_prefix(&share.path)
                    .ok()
                    .or_else(|| cwd.strip_prefix(&share.supplied_path).ok())
                else {
                    continue;
                };
                if grant.active(store).is_ok()
                    && files::observed_cwd_filter(store, share, &self.protected)?(
                        &share.path.join(suffix),
                    )
                {
                    if found.is_some() {
                        return Err(REQUIRED);
                    }
                    found = Some(grant);
                }
            }
        }
        let grant = found.ok_or(REQUIRED)?;
        let worktree_id = if grant.project.kind == orca_workspace::ProjectKind::Folder {
            let folder = store
                .folder_registration(&grant.share.path)
                .map_err(|_| REQUIRED)?;
            format!("folder:{}", folder.folder_workspace_id)
        } else {
            grant.share.id.clone()
        };
        // ruca terminal.show reports the raw runtime ID even for a registered folder.
        if context
            .worktree_id
            .as_ref()
            .is_some_and(|id| id != &grant.share.id && id != &worktree_id)
        {
            return Err(MISMATCH);
        }
        Ok((grant, worktree_id))
    }

    pub fn write_selection(&self, store: &Store, params: &Value) -> Result<Selection<'_>, Fault> {
        self.selection(store, params, true)
    }

    fn selection(
        &self,
        store: &Store,
        params: &Value,
        writing: bool,
    ) -> Result<Selection<'_>, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let context: Context = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
        for hint in [&context.cwd, &context.worktree_id, &context.terminal_handle]
            .into_iter()
            .flatten()
        {
            if hint.is_empty() || hint.len() > 4096 || hint.chars().any(char::is_control) {
                return Err(INVALID);
            }
        }
        let (grant, worktree_id) = self.select(store, &context)?;
        let selected = if writing {
            store.current_linear_write_issue(&grant.share.project, &grant.share.path)
        } else {
            store.current_linear_issue(&grant.share.project, &grant.share.path)
        };
        // Recheck the registration and supplied terminal/directory before disclosing even an empty selection.
        let (current, id) = self.select(store, &context)?;
        if !std::ptr::eq(grant, current) || id != worktree_id {
            return Err(REQUIRED);
        }
        Ok(Selection {
            issue: selected
                .map_err(|e| {
                    if e.kind() == std::io::ErrorKind::PermissionDenied {
                        DENIED
                    } else {
                        REQUIRED
                    }
                })?
                .ok_or(NO_LINK)?,
            grant,
            worktree_id,
        })
    }

    pub fn resolve(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        let selected = self.selection(store, params, false)?;
        let mut result = json!(selected.issue);
        result["worktreeId"] = json!(selected.worktree_id);
        result["worktreePath"] = json!(selected.grant.share.path);
        Ok(result)
    }

    /// Hold the owner's catalog selection through an already-authorized provider write.
    pub fn hold_selection(
        &self,
        store: &Store,
        params: &Value,
        selected: &Selection<'_>,
    ) -> std::io::Result<std::fs::File> {
        let guard = selected.grant.hold_registration(store)?;
        let denied = || std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let current = self.write_selection(store, params).map_err(|_| denied())?;
        if !std::ptr::eq(selected.grant, current.grant)
            || current.worktree_id != selected.worktree_id
            || current.issue != selected.issue
        {
            return Err(denied());
        }
        Ok(guard)
    }
}
