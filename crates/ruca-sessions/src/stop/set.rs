//! Request stops for one reviewed set. Session records have separate WALs.
//! Prepare every update before committing any, then report partial commits
//! explicitly instead of retrying against a newer workspace inventory.
use super::{Duration, Instant, Session, State, Uuid, db_err, io};
use rusqlite::TransactionBehavior;
use serde::Serialize;

/// Stops admitted under the launch reservation. Release the reservation
/// before waiting for workers or returning the receipt to a remote caller.
pub struct Pending {
    sessions: Vec<Session>,
    committed: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub stopped: usize,
    pub stopped_pty_ids: Vec<Uuid>,
    pub requested_pty_ids: Vec<Uuid>,
    pub unconfirmed_pty_ids: Vec<Uuid>,
    pub post_stop_verified: bool,
}

pub const LIMIT: usize = 64;

/// The caller holds the registration and the same reservation as PTY
/// creation, and has compared all live identities to the reviewed set.
pub fn request(mut sessions: Vec<Session>) -> io::Result<Pending> {
    sessions.sort_unstable_by_key(Session::id);
    if !(1..=LIMIT).contains(&sessions.len())
        || sessions.windows(2).any(|pair| pair[0].id() == pair[1].id())
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut prepared = Vec::with_capacity(sessions.len());
    let until = Instant::now() + Duration::from_millis(300);
    for session in &sessions {
        // Do not let lock contention multiply the normal timeout per PTY.
        session
            .db
            .busy_timeout(until.saturating_duration_since(Instant::now()))
            .map_err(db_err)?;
        let tx = rusqlite::Transaction::new_unchecked(&session.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if session.info()?.state != State::Running
            || tx
                .execute(
                    "UPDATE session SET stop=1 WHERE state='running' AND stop=0",
                    [],
                )
                .map_err(db_err)?
                != 1
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        prepared.push(tx);
    }
    let mut committed = 0;
    for tx in prepared {
        if tx.commit().is_err() {
            // A failed commit can have an ambiguous outcome. Do not issue
            // any further stops or let a caller reapply the same approval.
            break;
        }
        committed += 1;
    }
    Ok(Pending {
        sessions,
        committed,
    })
}

impl Pending {
    pub fn wait(self) -> Receipt {
        let until = Instant::now() + Duration::from_secs(6);
        let mut stopped = Vec::new();
        let mut unconfirmed = Vec::new();
        let requested = self
            .sessions
            .iter()
            .take(self.committed)
            .map(Session::id)
            .collect();
        for (index, session) in self.sessions.iter().enumerate() {
            if index < self.committed
                && session.wait_stopped(until).is_ok()
                && session
                    .info()
                    .is_ok_and(|info| info.state == State::Stopped)
            {
                stopped.push(session.id());
            } else {
                unconfirmed.push(session.id());
            }
        }
        Receipt {
            stopped: stopped.len(),
            stopped_pty_ids: stopped,
            requested_pty_ids: requested,
            post_stop_verified: unconfirmed.is_empty(),
            unconfirmed_pty_ids: unconfirmed,
        }
    }
}
