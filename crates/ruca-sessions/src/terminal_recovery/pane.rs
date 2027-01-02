//! A read-only route back to one interactive worker. Its owner lock, the
//! original session database and the two kernel process identities must agree.
use super::{Session, State, Store, Target, Value, denied, history, io};
use crate::resources;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Worker PID and birth, then PTY program PID and birth, recorded at launch.
/// These values stay on the host.
type Owner = (u32, u64, u32, u64);

pub struct Pane {
    target: Target,
    owner: Option<Owner>,
    finished: AtomicBool,
    draining: OnceLock<Instant>,
}

impl Target {
    /// Pin the original worker for a separate, explicitly approved recovery.
    /// A history-only selection can never acquire a replacement worker.
    pub fn into_pane(self, store: &Store) -> io::Result<Pane> {
        let owner = {
            let session = self.session.lock().map_err(|_| denied())?;
            resources::identity(&session)?
        };
        let pane = Pane {
            target: self,
            owner,
            finished: AtomicBool::new(false),
            draining: OnceLock::new(),
        };
        let session = pane.target.session.lock().map_err(|_| denied())?;
        // Approval requires either a verified live owner or settled history.
        pane.state(store, &session)?.ok_or_else(denied)?;
        drop(session);
        Ok(pane)
    }
}

/// A missing child can mean the original worker is draining its PTY.
/// A different PID incarnation cannot be used for that decision.
fn live((worker, started, pid, born): Owner) -> io::Result<bool> {
    if worker == 0 || pid == 0 || worker == pid || resources::birth(worker) != Some(started) {
        return Err(denied());
    }
    match resources::birth(pid) {
        Some(actual) if actual != born => return Err(denied()),
        None => return Ok(false),
        _ => (),
    }
    // These kernels also report the parent chain. Never adopt a different
    // process just because its PID appears in a session record.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if resources::ancestry((worker, started), pid).is_none() {
        // The program can exit between reading its birth and its parent.
        if resources::birth(pid).is_none() {
            return Ok(false);
        }
        return Err(denied());
    }
    Ok(true)
}

impl Pane {
    fn state(&self, store: &Store, session: &Session) -> io::Result<Option<State>> {
        if self.target.changed(store, session)?.is_some() {
            return Err(denied());
        }
        // info() also probes the worker lock. A dead worker can leave a
        // journal marked running. Never treat that as a connected pane.
        let mut state = session.info()?.state;
        if state == State::Running {
            let owner = self.owner.ok_or_else(denied)?;
            if self.finished.load(Ordering::Relaxed) {
                return Err(denied());
            }
            let process = match resources::identity(session)? {
                Some(current) if current == owner => live(owner),
                _ => Err(denied()),
            };
            if matches!(process, Ok(true)) && !session.stop_requested()? {
                return Ok(Some(State::Running));
            }
            // The record may have settled between the lock and PID reads.
            state = session.info()?.state;
            if state == State::Running {
                process?;
                // The original worker drains output for up to two seconds
                // and can wait three on stop. Keep the cursor until its
                // final commit. No registration lock is held across polls.
                if self.draining.get_or_init(Instant::now).elapsed() >= Duration::from_secs(5) {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                return Ok(None);
            }
        }
        if state == State::Starting {
            return Err(denied());
        }
        self.finished.store(true, Ordering::Relaxed);
        Ok(Some(state))
    }

    /// Read a snapshot or a page through the same pinned read-only connection.
    /// A pending final commit or an exit during the read returns None.
    /// Retry from the same cursor after releasing the registration lock.
    pub fn read<T>(
        &self,
        store: &Store,
        view: impl FnOnce(&Session, State) -> T,
    ) -> io::Result<Option<(State, T)>> {
        let session = self.target.session.lock().map_err(|_| denied())?;
        let Some(state) = self.state(store, &session)? else {
            return Ok(None);
        };
        let page = view(&session, state);
        Ok((self.state(store, &session)? == Some(state)).then_some((state, page)))
    }

    /// Return only the worker state and the range available for resumption.
    pub fn describe(&self, store: &Store) -> io::Result<Option<(State, Value)>> {
        self.read(store, |session, _| history(session))?
            .map(|(state, range)| range.map(|value| (state, value)))
            .transpose()
    }
}
