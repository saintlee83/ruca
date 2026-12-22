//! Mark grants are separate from worktree.ps metadata, chat history, and
//! run control. Read marks only for rows bound to this exact directory.
use super::{DENIED, Fault, Grant, INVALID, Store, UNAVAILABLE};
use crate::chat_store::Pinned;
use anyhow::{Result, ensure};
use ruca_remote::agent_activity::{self, Command, Patch};
use ruca_sessions::activity::{self, Agent};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

#[derive(clap::Args)]
#[group(skip)]
pub(crate) struct Options {
    /// Share the read and clear cutoffs of native activity rows in this workspace.
    #[arg(long, value_name = "WORKTREE")]
    share_activity_marks: Vec<PathBuf>,
    /// Also allow marking these rows read, unread or cleared.
    #[arg(long, value_name = "WORKTREE")]
    edit_activity_marks: Vec<PathBuf>,
    /// Share run/dispatch membership of native activity rows, without task text.
    #[arg(long, value_name = "WORKTREE")]
    share_activity_context: Vec<PathBuf>,
}

struct Scope {
    grant: Grant,
    read: bool,
    edit: bool,
    context: bool,
}

pub(crate) struct Grants {
    scopes: Vec<Scope>,
    store: Pinned,
}

pub(crate) fn handles(method: &str) -> bool {
    matches!(
        method,
        "agentActivity.mark"
            | "agentActivity.marks"
            | "agentActivity.setRead"
            | "agentActivity.clear"
            | "agentActivity.orchestration"
    )
}

fn failure(error: io::Error) -> Fault {
    match error.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound => DENIED,
        io::ErrorKind::InvalidInput => INVALID,
        _ => UNAVAILABLE,
    }
}

impl Grants {
    pub(crate) fn open(
        store: &Store,
        options: Options,
        credentials: &[Option<&Path>],
    ) -> Result<Option<Self>> {
        let entries = options.share_activity_marks.len()
            + options.edit_activity_marks.len()
            + options.share_activity_context.len();
        if entries == 0 {
            return Ok(None);
        }
        ensure!(entries <= 256, "Select up to 256 activity grants");
        let paths = |p: &[PathBuf]| {
            p.iter()
                .map(|dir| ruca_workspace::canonical_path(dir))
                .collect::<io::Result<BTreeSet<_>>>()
        };
        let read = paths(&options.share_activity_marks)?;
        let edit = paths(&options.edit_activity_marks)?;
        let context = paths(&options.share_activity_context)?;
        let mut all = options.share_activity_marks;
        all.extend(options.edit_activity_marks);
        all.extend(options.share_activity_context);
        let scopes = Grant::capture(store, &all, credentials, true)?
            .into_iter()
            .map(|grant| {
                let p = &grant.share.path;
                Scope {
                    read: read.contains(p) || edit.contains(p),
                    edit: edit.contains(p),
                    context: context.contains(p),
                    grant,
                }
            })
            .collect();
        Ok(Some(Self {
            scopes,
            store: Pinned::open(store.profile_dir())?,
        }))
    }

    pub(crate) fn capabilities(&self) -> Vec<Value> {
        [
            (self.scopes.iter().any(|s| s.read), agent_activity::READ),
            (self.scopes.iter().any(|s| s.edit), agent_activity::EDIT),
            (
                self.scopes.iter().any(|s| s.context),
                agent_activity::CONTEXT,
            ),
        ]
        .into_iter()
        .filter(|(enabled, _)| *enabled)
        .map(|(_, name)| json!(name))
        .collect()
    }

    pub(crate) fn query(
        &self,
        store: &Store,
        method: &str,
        mut params: Value,
    ) -> Result<Value, Fault> {
        let selector = params.as_object_mut().ok_or(INVALID)?.remove("worktree");
        let scope = match selector.as_ref() {
            Some(Value::String(key)) => self
                .scopes
                .iter()
                .find(|s| s.grant.share.matches(key))
                .ok_or(DENIED)?,
            None if self.scopes.len() == 1 => &self.scopes[0],
            _ => return Err(INVALID),
        };
        let command: Command =
            serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?;
        let allowed = match command {
            Command::Orchestration { .. } => scope.context,
            Command::Marks { .. } => scope.read,
            _ => scope.edit,
        };
        if !allowed {
            return Err(DENIED);
        }
        let grant = &scope.grant;
        grant.active(store)?;
        let cwd = &grant.share.session_cwd;
        let dir = grant.share.directory();
        let rows = activity::workspaces(store.profile_dir(), &[(cwd, dir)])
            .map_err(failure)?
            .pop()
            .ok_or(UNAVAILABLE)?;
        let chats = self.store.lock(UNAVAILABLE)?;
        let _hold = grant.hold_registration(store).map_err(failure)?;
        grant.active(store)?;
        let generation = grant.generation.as_deref().ok_or(DENIED)?;
        chats
            .agent_marks(cwd, dir, generation, &rows.agents, &command)
            .map_err(failure)
    }

    pub(super) fn for_row(
        &self,
        store: &Store,
        workspace: &Grant,
        agents: &[Agent],
    ) -> Result<Option<Patch>, Fault> {
        let Some(scope) = self.scopes.iter().find(|s| {
            s.read
                && s.grant.share.id == workspace.share.id
                && s.grant.generation == workspace.generation
        }) else {
            return Ok(None);
        };
        let chats = self.store.lock(UNAVAILABLE)?;
        let grant = &scope.grant;
        let _hold = grant.hold_registration(store).map_err(failure)?;
        grant.active(store)?;
        let generation = grant.generation.as_deref().ok_or(DENIED)?;
        chats
            .worktree_marks(
                &grant.share.session_cwd,
                grant.share.directory(),
                generation,
                agents,
            )
            .map(Some)
            .map_err(failure)
    }
}
