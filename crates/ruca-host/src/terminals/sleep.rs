//! One owner-selected worktree, its exact startup PTYs and optional, separately
//! selected native chats. A consumed approval never discovers new targets.
use super::{DENIED, Fault, INVALID, Sessions, Store, UNAVAILABLE, Uuid, stop_set};
use crate::chat_store::Pinned;
use anyhow::{Result, ensure};
use ruca_sessions::{
    chat::{Chats, sleep},
    stop::set,
};
use serde_json::{Value, json};
use std::{
    io,
    path::PathBuf,
    sync::{Mutex, MutexGuard},
};

const BUSY: Fault = (
    "worktree_sleep_in_progress",
    "The workspace sleep is in progress. Retry the same approval.",
);
const CHAT_CHANGED: Fault = (
    "worktree_sleep_chat_changed",
    "A selected chat changed or has work pending. Review a new approval.",
);
const CANCELED: Fault = (
    "worktree_sleep_canceled",
    "This approval has been canceled.",
);
const COMMITTED: Fault = (
    "worktree_sleep_committed",
    "The sleep was already admitted. Read its receipt.",
);

enum Phase {
    Ready,
    Canceled,
    Applied(Value),
}

struct ChatGrant {
    db: Pinned,
    selection: sleep::Selection,
}

impl ChatGrant {
    fn lock(&self) -> io::Result<MutexGuard<'_, Chats>> {
        self.db.lock(UNAVAILABLE).map_err(|fault| {
            if fault == DENIED {
                io::ErrorKind::PermissionDenied.into()
            } else {
                io::ErrorKind::WouldBlock.into()
            }
        })
    }
}

pub(crate) struct Grant {
    terminals: stop_set::Selection,
    chats: Option<ChatGrant>,
    approval: Uuid,
    phase: Mutex<Phase>,
}

fn chat_error(error: io::Error) -> io::Error {
    match error.kind() {
        io::ErrorKind::InvalidInput | io::ErrorKind::NotFound => io::ErrorKind::InvalidData.into(),
        _ => error,
    }
}

fn fault(error: io::Error) -> Fault {
    if error.kind() == io::ErrorKind::InvalidData {
        CHAT_CHANGED
    } else {
        stop_set::fault(error)
    }
}

impl Grant {
    pub(crate) fn open(
        store: &Store,
        worktree: Option<PathBuf>,
        ids: Vec<Uuid>,
    ) -> Result<Option<Self>> {
        let Some(worktree) = worktree else {
            ensure!(
                ids.is_empty(),
                "Select a registered workspace before approving chats for sleep"
            );
            return Ok(None);
        };
        let terminals = stop_set::Selection::capture(store, worktree, !ids.is_empty())?;
        let chats = if ids.is_empty() {
            None
        } else {
            let mut db = Pinned::open(store.profile_dir())?;
            let sessions = Sessions::at(store.profile_dir())?;
            let selection = sessions.with_starts_paused(|| {
                let _hold = terminals.hold(store)?;
                terminals.reviewed(store, &sessions)?;
                db.initial()
                    .select_sleep_chats(&terminals.share.session_cwd, &ids)
            })?;
            Some(ChatGrant { db, selection })
        };
        Ok(Some(Self {
            terminals,
            chats,
            approval: Uuid::new_v4(),
            phase: Mutex::new(Phase::Ready),
        }))
    }

    fn check(&self, method: &str, params: &Value) -> Result<(), Fault> {
        let fields = params.as_object().ok_or(INVALID)?;
        let preview = method == "ruca.worktree.sleepPreview";
        if !matches!(
            method,
            "worktree.sleep" | "ruca.worktree.sleepPreview" | "ruca.worktree.sleepCancel"
        ) || fields
            .keys()
            .any(|key| !matches!(key.as_str(), "worktree" | "approval" | "markChatsAsleep"))
            || preview == fields.contains_key("approval")
        {
            return Err(INVALID);
        }
        let selector = params["worktree"].as_str().ok_or(INVALID)?;
        let mark = fields
            .get("markChatsAsleep")
            .map(|v| v.as_bool().ok_or(INVALID))
            .transpose()?
            .unwrap_or(false);
        if !self.terminals.share.matches(selector) || (mark && self.chats.is_none()) {
            return Err(DENIED);
        }
        if !mark && self.chats.is_some() {
            return Err((
                "worktree_sleep_chat_selection_mismatch",
                "This approval includes selected chats. Explicitly request chat sleep.",
            ));
        }
        if !preview {
            let approval: Uuid =
                serde_json::from_value(params["approval"].clone()).map_err(|_| INVALID)?;
            if approval != self.approval {
                return Err(DENIED);
            }
        }
        Ok(())
    }

    fn plan(&self) -> Value {
        let chats = self
            .chats
            .as_ref()
            .map(|g| g.selection.ids())
            .unwrap_or_default();
        json!({"worktreeId":self.terminals.share.id,"approval":self.approval,
            "livePtyIds":self.terminals.ids(),"chatIds":chats,"markChatsAsleep":self.chats.is_some(),
            "keepHistory":true,"phase":"ready","applied":false,"replayed":false})
    }

    pub(crate) fn call(&self, store: &Store, method: &str, params: Value) -> Result<Value, Fault> {
        self.check(method, &params)?;
        let mut phase = self.phase.try_lock().map_err(|_| BUSY)?;
        let cancel = method == "ruca.worktree.sleepCancel";
        let apply = method == "worktree.sleep";
        if cancel || !matches!(*phase, Phase::Ready) {
            // Replays and cancellations require the same registration and
            // database, but never rerun a stop or put a newer chat to sleep.
            let _hold = self.terminals.hold(store).map_err(fault)?;
            let _chats = self
                .chats
                .as_ref()
                .map(ChatGrant::lock)
                .transpose()
                .map_err(fault)?;
            if let Phase::Applied(value) = &*phase {
                if cancel {
                    return Err(COMMITTED);
                }
                let mut result = value.clone();
                result["replayed"] = true.into();
                return Ok(result);
            }
            if apply {
                return Err(CANCELED);
            }
            let mut result = self.plan();
            result["phase"] = "canceled".into();
            result["replayed"] = matches!(*phase, Phase::Canceled).into();
            *phase = Phase::Canceled;
            return Ok(result);
        }

        let sessions = Sessions::at(store.profile_dir()).map_err(|_| UNAVAILABLE)?;
        // Reservation -> registration -> chat writer -> reviewed terminal
        // writers. Only the approval guard is held while awaiting PTY exits.
        let admitted = sessions
            .with_starts_paused(|| {
                let _hold = self.terminals.hold(store)?;
                let handles = self.terminals.reviewed(store, &sessions)?;
                let db = self.chats.as_ref().map(ChatGrant::lock).transpose()?;
                let selected = db.as_deref().zip(self.chats.as_ref());
                if !apply {
                    if let Some((db, grant)) = selected {
                        db.check_sleep_chats(&grant.selection).map_err(chat_error)?;
                    }
                    return Ok(None);
                }
                let staged = selected
                    .map(|(db, grant)| db.stage_sleep_chats(&grant.selection, self.approval))
                    .transpose()
                    .map_err(chat_error)?;
                self.terminals.check_path(store)?;
                let pending = if handles.is_empty() {
                    None
                } else {
                    Some(set::request(handles)?)
                };
                // PTYs use independent WALs. A failed chat commit after admission
                // must consume this approval and produce a partial receipt.
                let committed = staged.is_none_or(|stage| stage.commit().is_ok());
                Ok(Some((pending, committed)))
            })
            .map_err(fault)?;
        let Some((pending, committed)) = admitted else {
            return Ok(self.plan());
        };
        let result = self.finish(store, &sessions, pending, committed);
        *phase = Phase::Applied(result.clone());
        Ok(result)
    }

    fn finish(
        &self,
        store: &Store,
        sessions: &Sessions,
        pending: Option<set::Pending>,
        committed: bool,
    ) -> Value {
        let mut result = self.plan();
        let stopped = match pending {
            Some(pending) => pending.wait(),
            None => set::Receipt {
                stopped: 0,
                stopped_pty_ids: vec![],
                requested_pty_ids: vec![],
                unconfirmed_pty_ids: vec![],
                post_stop_verified: true,
            },
        };
        result["applied"] = true.into();
        result["stopped"] = stopped.stopped.into();
        result["requestedPtyIds"] = json!(stopped.requested_pty_ids);
        result["stoppedPtyIds"] = json!(stopped.stopped_pty_ids);
        result["unconfirmedPtyIds"] = json!(stopped.unconfirmed_pty_ids);

        // Re-list after waiting. A later arrival is neither touched nor
        // disclosed, and prevents reporting a fully sleeping workspace.
        let verification = sessions.with_starts_paused(|| {
            let _hold = self.terminals.hold(store)?;
            let empty = self
                .terminals
                .live(store, sessions)
                .map(|(rows, _)| rows.is_empty());
            let marks = self.chats.as_ref().map(|grant| {
                grant
                    .lock()?
                    .confirmed_sleep_chats(&grant.selection, self.approval)
            });
            Ok((empty, marks))
        });
        let (failure, marks) = match verification {
            Ok((Ok(false), marks)) => (Some("terminal_worktree_sleep_still_live"), marks),
            Ok((Ok(true), marks)) if !stopped.post_stop_verified => {
                (Some("terminal_worktree_sleep_failed"), marks)
            }
            Ok((Ok(true), marks)) => (None, marks),
            Ok((Err(_), marks)) => (Some("terminal_liveness_unavailable"), marks),
            Err(_) => (Some("terminal_liveness_unavailable"), None),
        };
        let confirmed = marks.and_then(Result::ok).unwrap_or_default();
        let chat_failed = self
            .chats
            .as_ref()
            .is_some_and(|grant| !committed || confirmed.len() != grant.selection.ids().len());
        let receipts = if self.chats.is_some() {
            json!([{"executionHostId":"local","stoppedSessionIds":confirmed}])
        } else {
            json!([])
        };
        if let Some(reason) = failure {
            result["failure"] = reason.into();
            result["postStopFailure"] = reason.into();
        }
        result["postStopVerified"] = failure.is_none().into();
        result["chatFailed"] = chat_failed.into();
        result["receipts"] = receipts;
        let complete = failure.is_none() && !chat_failed;
        result["phase"] = if complete { "sleeping" } else { "partial" }.into();
        result["slept"] = complete.into();
        result
    }
}
