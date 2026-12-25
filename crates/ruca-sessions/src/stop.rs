//! Stop a pinned PTY or a reviewed group of interactive sessions.
pub mod set;
use super::*;
use std::fs::File;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExactStop {
    pub stopped: usize,
    pub stopped_pty_ids: [Uuid; 1],
    pub live_pty_ids: Vec<Uuid>,
    pub post_stop_verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub post_stop_failure: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub remaining_live_pty_ids: Vec<Uuid>,
}

impl Store {
    fn interactive_ids(
        &self,
        cwd: &Path,
        directory: &File,
        target_only: bool,
    ) -> io::Result<Vec<Uuid>> {
        let unavailable =
            || io::Error::new(io::ErrorKind::WouldBlock, "terminal_liveness_unavailable");
        let rows = if target_only {
            // One whose record cannot be read must not keep another from being stopped.
            let mut rows = self.list()?;
            rows.retain(|i| !i.unread());
            rows
        } else {
            self.placed().map_err(|_| unavailable())?
        };
        let mut ids = Vec::new();
        for info in rows.into_iter().filter(|i| i.cwd == cwd) {
            let binding = match info.state {
                State::Starting => None,
                State::Running => self.open(info.id)?.launch_directory_matches(directory)?,
                _ => continue,
            };
            match binding {
                Some(true) => ids.push(info.id),
                // Older workers did not record a directory identity. An exact singleton cannot be certified.
                None if !target_only => return Err(unavailable()),
                _ => {}
            }
        }
        ids.sort_unstable();
        Ok(ids)
    }

    pub fn stop_exact(
        &self,
        cwd: &Path,
        directory: &File,
        id: Uuid,
        target_only: bool,
    ) -> io::Result<ExactStop> {
        // Session starts use this same reservation when publishing a new PTY.
        let mut policy = self.capacity_db()?;
        let reservation = policy
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let live = self.interactive_ids(cwd, directory, target_only)?;
        if !live.contains(&id) || (!target_only && live.len() != 1) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "terminal_stop_pty_set_mismatch",
            ));
        }
        let session = self.open(id)?;
        let changed = session
            .db
            .execute(
                "UPDATE session SET stop=1 WHERE state='running' AND stop=0",
                [],
            )
            .map_err(db_err)?;
        if changed != 1 {
            return Err(io::Error::other("terminal_exact_stop_failed"));
        }
        drop(reservation);
        session.wait_stopped(Instant::now() + Duration::from_secs(6))?;
        if session.info()?.state != State::Stopped {
            return Err(io::Error::other("terminal_exact_stop_failed"));
        }
        let (remaining, failure) = match self.interactive_ids(cwd, directory, target_only) {
            Ok(ids) => {
                let unexpected = if target_only {
                    ids.contains(&id)
                } else {
                    !ids.is_empty()
                };
                (ids, unexpected.then_some("terminal_exact_stop_still_live"))
            }
            Err(_) => (Vec::new(), Some("terminal_liveness_unavailable")),
        };
        Ok(ExactStop {
            stopped: 1,
            stopped_pty_ids: [id],
            live_pty_ids: live,
            post_stop_verified: failure.is_none(),
            post_stop_failure: failure,
            remaining_live_pty_ids: remaining,
        })
    }
}
