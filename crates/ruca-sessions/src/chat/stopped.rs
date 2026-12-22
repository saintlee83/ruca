//! Turns whose worker died without an end: the computer restarted, the user logged out, or the
//! process crashed or was killed. Closing Ruca does not end one, since workers are detached.
use super::{
    Chats, Connection, Conversation, InterruptedTurn, Store, Uuid, codex::has_table, db_err, io,
};
use std::{collections::BTreeSet, path::PathBuf};

/// One such turn, still the latest of its chat and safe to continue.
#[derive(Clone, Debug)]
pub struct StoppedChat {
    pub chat: Conversation,
    /// When the turn that stopped was sent.
    pub sent_ms: u64,
    pub cut: InterruptedTurn,
}

/// Kept until the offer is taken or dismissed. The turn itself only says it was interrupted,
/// which a turn the user stopped can say too.
pub(super) fn record(db: &Connection, session: &str) -> io::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS stopped_turns(session TEXT PRIMARY KEY)")
        .map_err(db_err)?;
    db.execute(
        "INSERT OR IGNORE INTO stopped_turns(session) VALUES(?)",
        [session],
    )
    .map_err(db_err)?;
    Ok(())
}

/// A logout or restart can end the provider just before its worker. `killed` says that the
/// worker itself killed the provider, after an error of its own.
pub(super) fn check(status: std::process::ExitStatus, killed: bool) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status)
        && (matches!(signal, libc::SIGHUP | libc::SIGTERM) || signal == libc::SIGKILL && !killed)
    {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            super::WORKER_DIED,
        ));
    }
    #[cfg(not(unix))]
    let _ = (status, killed);
    Ok(())
}

impl Store {
    /// The chats to offer for resuming, latest first, without those of an archived or missing
    /// workspace. It looks at every unfinished turn's worker, so call it off the UI thread.
    pub fn stopped_chats(&self, archived: &BTreeSet<PathBuf>) -> io::Result<Vec<StoppedChat>> {
        // An unused profile has no chat database, and looking must not make one.
        if !self.root.join(super::DATABASE).exists() {
            return Ok(vec![]);
        }
        let chats = self.chats()?;
        for id in
            chats.ids("SELECT DISTINCT chat FROM turns WHERE state IN ('queued','running')")?
        {
            // One unreadable worker record must not hide the other chats.
            let _ = chats.reconcile(id);
        }
        if !has_table(&chats.db, "stopped_turns")? {
            return Ok(vec![]);
        }
        let stopped = chats.ids(
            "SELECT t.chat FROM stopped_turns s JOIN turns t ON t.session=s.session
             WHERE t.number=(SELECT max(number) FROM turns WHERE chat=t.chat)
             ORDER BY t.number DESC",
        )?;
        let titled = chats.list()?;
        let mut rows = vec![];
        for id in stopped {
            // The list leaves out chats put to sleep.
            let Some(chat) = titled.iter().find(|chat| chat.id == id) else {
                continue;
            };
            if archived.contains(&chat.cwd) || !chat.cwd.is_dir() {
                continue;
            }
            if let Ok(Some(cut)) = chats.paired_interruption(id)
                && let Some(turn) = chats.history(id, None, 1)?.pop()
                && turn.number == cut.number()
            {
                rows.push(StoppedChat {
                    chat: chat.clone(),
                    sent_ms: turn.created_ms,
                    cut,
                });
            }
        }
        Ok(rows)
    }
}

impl Chats {
    fn ids(&self, sql: &str) -> io::Result<Vec<Uuid>> {
        let mut query = self.db.prepare(sql).map_err(db_err)?;
        let ids = query
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(db_err)?;
        ids.map(|id| id.map_err(db_err)?.parse().map_err(io::Error::other))
            .collect()
    }

    /// Never offer this turn again. Its chat keeps its own Continue.
    pub fn dismiss_stopped(&self, cut: &InterruptedTurn) -> io::Result<()> {
        self.db
            .execute(
                "DELETE FROM stopped_turns WHERE session=?",
                [cut.session().to_string()],
            )
            .map_err(db_err)?;
        Ok(())
    }
}
