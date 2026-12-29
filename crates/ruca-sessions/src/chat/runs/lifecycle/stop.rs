use super::*;
use crate::chat::{OWNER_STOPPED, WORKER_DIED};

#[derive(Debug)]
struct KeptOpen;

impl std::fmt::Display for KeptOpen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The user kept this worker open. Allow auto-close before stopping it.")
    }
}

impl std::error::Error for KeptOpen {}

pub fn is_worker_kept_open(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|e| e.is::<KeptOpen>())
}

impl Runs<'_> {
    // Caller holds BEGIN IMMEDIATE. Claim before committing the stop so a
    // concurrent Keep open, Abandon, or queued provider cannot win afterwards.
    pub(in super::super) fn claim_stop(
        &self,
        run: Uuid,
        task: Uuid,
        single: bool,
    ) -> io::Result<Option<(Uuid, crate::Session)>> {
        let b = self.binding(Target::Dispatch(run, task))?;
        if b.state == "abandoned" {
            return if single {
                Err(invalid(
                    "The dispatch was abandoned and no longer controls its provider",
                ))
            } else {
                Ok(None)
            };
        }
        if b.kept && (single || b.live()) {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, KeptOpen));
        }
        if !b.live() {
            return Ok(None);
        }
        if !matches!(b.state.as_str(), "active" | "user_requested" | "stopping") {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.db()
            .execute(
                "UPDATE run_worker_lifecycle SET state='stopping',deadline=NULL WHERE task=?",
                [&b.task],
            )
            .map_err(db_err)?;
        if b.turn_state == "queued" {
            self.db()
                .execute(
                    "UPDATE turns SET state='canceled',error='Worker stopped by owner before launch'
                 WHERE session=? AND chat=? AND state='queued'",
                    params![b.session, b.chat],
                )
                .map_err(db_err)?;
            return Ok(None);
        }

        // Verify the original structured session and directory, then keep that
        // handle across commit. A replacement path cannot redirect the signal.
        let session = self
            .chats
            .store
            .open(b.session.parse().map_err(io::Error::other)?)?;
        let info = session.info()?;
        if info.cwd != self.cwd || info.title != b.provider {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let interactive = match crate::control::open_directory(&self.cwd) {
            Ok(dir) => session
                .activity_binding(&dir)?
                .map(|(terminal, _)| terminal),
            // The folder is gone, so nothing can stand in for the one the session recorded.
            Err(e) if e.kind() == io::ErrorKind::NotFound => session
                .db
                .query_row("SELECT interactive FROM workspace_activity", [], |r| {
                    r.get(0)
                })
                .optional()
                .map_err(db_err)?,
            Err(e) => return Err(e),
        };
        match interactive {
            Some(false) => Ok(Some((task, session))),
            Some(true) => Err(io::ErrorKind::PermissionDenied.into()),
            None => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} is not the folder this worker started in, so nothing was stopped. \
                     Stop the worker with `{} chat cancel {}`, then repeat this.",
                    self.cwd.display(),
                    crate::own_programs::session_command().unwrap_or("ruca-session"),
                    b.chat
                ),
            )),
        }
    }

    pub(in super::super) fn stop_claimed(
        &self,
        run: Uuid,
        active: impl Iterator<Item = (Uuid, crate::Session)>,
    ) -> io::Result<()> {
        let mut waiting = Vec::new();
        for (task, session) in active {
            let b = self.binding(Target::Dispatch(run, task))?;
            if !b.live() {
                continue;
            }
            if b.state != "stopping" || b.kept || b.session != session.id.to_string() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            session.stop()?;
            waiting.push((session, b.chat));
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        for (session, chat) in waiting {
            session.wait_stopped(deadline)?;
            // The stop can end the turn's own process before it says why.
            self.chats
                .reconcile(chat.parse().map_err(io::Error::other)?)?;
            if session.stop_requested()? {
                self.db()
                    .execute(
                        "UPDATE turns SET error=? WHERE session=? AND error=?",
                        params![OWNER_STOPPED, session.id.to_string(), WORKER_DIED],
                    )
                    .map_err(db_err)?;
            }
        }
        Ok(())
    }
}
