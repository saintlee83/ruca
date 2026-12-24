//! One startup snapshot, a non-mutating preview, and one stop receipt.
//! New terminals never join an outstanding approval or its replay.
use super::{
    DENIED, Fault, INVALID, Session, Sessions, Share, Shares, State, Store, UNAVAILABLE, Uuid,
};
use anyhow::{Context, Result, ensure};
use ruca_sessions::stop::set;
use ruca_workspace::Project;
use serde_json::{Value, json};
use std::{io, path::PathBuf, sync::Mutex};

const CHANGED: Fault = (
    "terminal_stop_pty_set_mismatch",
    "The startup terminal selection changed. Review a new host approval.",
);
const BUSY: Fault = (
    "terminal_liveness_unavailable",
    "The selected terminals could not be verified. Retry the same approval.",
);

/// The immutable PTY selection shared by terminal stop and workspace sleep.
/// Each operation has a separate approval and receipt.
pub(super) struct Selection {
    pub(super) share: Share,
    project: Project,
    epoch: String,
    approved: Vec<(Uuid, u64)>,
}

pub(crate) struct Grant {
    selection: Selection,
    approval: Uuid,
    receipt: Mutex<Option<Value>>,
}

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

pub(super) fn fault(error: io::Error) -> Fault {
    match error.kind() {
        io::ErrorKind::PermissionDenied => DENIED,
        io::ErrorKind::InvalidInput => CHANGED,
        _ => BUSY,
    }
}

impl Selection {
    pub(super) fn capture(store: &Store, worktree: PathBuf, allow_empty: bool) -> Result<Self> {
        let share = Shares::open(store, &[worktree])?
            .0
            .pop()
            .context("Select a registered worktree")?;
        let project = store.get(&share.project)?;
        let epoch = match store.repo_settings_registration(&project)? {
            Some(value) => value,
            None if allow_empty => store.grant_repo_settings(&project)?,
            None => {
                anyhow::bail!("Start an interactive terminal in this registered worktree first")
            }
        };
        let mut grant = Self {
            share,
            project,
            epoch,
            approved: Vec::new(),
        };
        let sessions = Sessions::at(store.profile_dir())?;
        grant.approved = sessions.with_starts_paused(|| {
            let _guard = grant.hold(store)?;
            grant.live(store, &sessions).map(|(rows, _)| rows)
        })?;
        ensure!(
            allow_empty || !grant.approved.is_empty(),
            "Start an interactive terminal in this registered worktree first"
        );
        Ok(grant)
    }

    pub(super) fn hold(&self, store: &Store) -> io::Result<std::fs::File> {
        let guard = store
            .hold_repo_settings_grant(&self.project, &self.epoch)?
            .ok_or_else(denied)?;
        self.check_path(store)?;
        Ok(guard)
    }

    pub(super) fn check_path(&self, store: &Store) -> io::Result<()> {
        self.share.active(store).map_err(|_| denied())?;
        if ruca_workspace::canonical_path(&self.share.supplied_path).map_err(|_| denied())?
            != self.share.path
        {
            return Err(denied());
        }
        Ok(())
    }

    pub(super) fn ids(&self) -> Vec<Uuid> {
        self.approved.iter().map(|(id, _)| *id).collect()
    }

    pub(super) fn reviewed(&self, store: &Store, sessions: &Sessions) -> io::Result<Vec<Session>> {
        let (current, handles) = self.live(store, sessions)?;
        if current != self.approved {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(handles)
    }

    pub(super) fn live(&self, store: &Store, sessions: &Sessions) -> io::Result<Inventory> {
        let mut members = Vec::new();
        for info in sessions
            .placed()?
            .into_iter()
            .filter(|i| i.cwd == self.share.session_cwd)
        {
            match info.state {
                State::Starting => return Err(io::ErrorKind::WouldBlock.into()),
                State::Running => {}
                _ => continue,
            }
            let session = sessions.open(info.id)?;
            match session.active_terminal_matches(
                store,
                &self.share.path,
                self.share.directory(),
                &self.epoch,
            )? {
                Some(true) => {}
                Some(false) => continue,
                None => return Err(io::ErrorKind::WouldBlock.into()),
            }
            if members.len() == set::LIMIT {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Select at most 64 interactive PTYs",
                ));
            }
            members.push(((info.id, info.created_ms), session));
        }
        members.sort_unstable_by_key(|(key, _)| *key);
        Ok(members.into_iter().unzip())
    }
}

impl Grant {
    pub(crate) fn open(store: &Store, worktree: Option<PathBuf>) -> Result<Option<Self>> {
        let Some(worktree) = worktree else {
            return Ok(None);
        };
        Ok(Some(Self {
            selection: Selection::capture(store, worktree, false)?,
            approval: Uuid::new_v4(),
            receipt: Mutex::new(None),
        }))
    }

    pub(crate) fn call(&self, store: &Store, method: &str, params: Value) -> Result<Value, Fault> {
        let stop = method == "terminal.stop";
        let p = params.as_object().ok_or(INVALID)?;
        let selector = params["worktree"].as_str().ok_or(INVALID)?;
        if p.len() != if stop { 2 } else { 1 } {
            return Err(INVALID);
        }
        if !self.selection.share.matches(selector)
            || (stop && params["approval"].as_str() != Some(&self.approval.to_string()))
        {
            return Err(DENIED);
        }
        let mut receipt = self.receipt.try_lock().map_err(|_| BUSY)?;
        if let Some(answer) = receipt.as_ref() {
            let _guard = self.selection.hold(store).map_err(fault)?;
            let mut answer = answer.clone();
            answer["replayed"] = true.into();
            return Ok(answer);
        }
        let sessions = Sessions::at(store.profile_dir()).map_err(|_| UNAVAILABLE)?;
        // Take the launch reservation before the catalog lock, just as
        // checkout retirement does. Release both before waiting for exits.
        let pending = sessions
            .with_starts_paused(|| {
                let _guard = self.selection.hold(store)?;
                let handles = self.selection.reviewed(store, &sessions)?;
                if stop {
                    set::request(handles).map(Some)
                } else {
                    Ok(None)
                }
            })
            .map_err(fault)?;
        let Some(pending) = pending else {
            let ids = self.selection.ids();
            return Ok(
                json!({"approval":self.approval, "livePtyIds":ids,"keepHistory":true,"applied":false}),
            );
        };
        let mut answer = serde_json::to_value(pending.wait()).map_err(|_| UNAVAILABLE)?;
        answer["applied"] = true.into();
        answer["replayed"] = false.into();
        *receipt = Some(answer.clone());
        Ok(answer)
    }
}

type Inventory = (Vec<(Uuid, u64)>, Vec<Session>);
