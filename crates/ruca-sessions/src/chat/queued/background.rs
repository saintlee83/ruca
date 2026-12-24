//! The queues of chats nobody looks at. A window sends the queue of a chat it shows, by the same
//! rules about what may go by itself.
use super::{
    Chats, Connection, Uuid, db_err, is_delivery_paused, is_edit_held, params, upcoming::read,
};
use crate::chat::limits::UNPAUSED;
use std::{
    collections::{BTreeSet, HashSet},
    io,
    path::{Path, PathBuf},
};

/// What one look at the queues found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct QueuePass {
    /// A turn or an edit has to end before a message can go, so look again soon.
    pub waiting: bool,
    /// The messages that could not be sent. They stay queued.
    pub refused: Vec<Uuid>,
}

/// The chats with a queue whose last turn ended while a Ruca runs that started at ?1.
fn ended() -> String {
    // CROSS keeps SQLite from starting at the turns: there are many, and few messages wait.
    format!(
        "SELECT DISTINCT c.id FROM chat_prompts p CROSS JOIN chats c ON c.id=p.chat
            CROSS JOIN turns t ON t.chat=c.id LEFT JOIN chat_account_homes a ON a.chat=c.id
         WHERE t.number=(SELECT max(number) FROM turns WHERE chat=c.id)
            AND t.state NOT IN ('queued','running') AND coalesce(t.finished,t.created)>=?1
            AND coalesce(a.active,1)=1 AND {UNPAUSED}
            AND NOT EXISTS(SELECT 1 FROM chat_imports WHERE chat=c.id)
            AND NOT EXISTS(SELECT 1 FROM bot_group_chats WHERE chat=c.id)
            AND NOT EXISTS(SELECT 1 FROM run_workers WHERE chat=c.id)"
    )
}

impl Chats {
    /// Sends the next message of every queue whose turn ended while this Ruca runs, which is
    /// since `since`. `skip` has the chats that wait for the user in a window, and the messages
    /// refused before. Chats of an archived or missing workspace wait, and so do those that go on
    /// in a terminal.
    pub fn continue_queues(
        &self,
        worker: &Path,
        since: u64,
        skip: &HashSet<Uuid>,
        archived: impl FnOnce() -> io::Result<BTreeSet<PathBuf>>,
    ) -> io::Result<QueuePass> {
        const WORKING: &str = "SELECT DISTINCT chat FROM chat_prompts p WHERE EXISTS(
            SELECT 1 FROM turns WHERE chat=p.chat AND state IN ('queued','running'))";
        for chat in self.ids(WORKING)? {
            // Nobody else notices the end of a worker that could not write it down.
            let _ = self.reconcile(chat);
        }
        let mut pass = QueuePass {
            waiting: !self.ids(WORKING)?.is_empty(),
            ..Default::default()
        };
        let ended = ended();
        let ready: Vec<String> = self
            .db
            .prepare(&ended)
            .and_then(|mut q| q.query_map([since], |r| r.get(0))?.collect())
            .map_err(db_err)?;
        let mut messages = Vec::new();
        for chat in ready {
            let chat = chat.parse::<Uuid>().map_err(io::Error::other)?;
            if !skip.contains(&chat)
                && let Some(next) = read(&self.db, chat, since)?.next
                && !skip.contains(&next.id)
            {
                messages.push((chat, next));
            }
        }
        if messages.is_empty() {
            return Ok(pass);
        }
        let archived = archived()?;
        for (chat, next) in messages {
            // Asked again under the write lock: the user may have stopped or sent something since.
            let current = |db: &Connection| {
                let ended: bool = db
                    .query_row(
                        &format!("SELECT EXISTS({ended} AND c.id=?2)"),
                        params![since, chat.to_string()],
                        |r| r.get(0),
                    )
                    .map_err(db_err)?;
                Ok(ended && read(db, chat, since)?.next.as_ref() == Some(&next))
            };
            let sent = self.info(chat).and_then(|info| {
                if archived.contains(&info.cwd)
                    || !info.cwd.is_dir()
                    || self.linked_cli(chat, &info.cwd).unwrap_or(true)
                {
                    return Ok(None);
                }
                self.queue_send_if(chat, next.id, next.revision, worker, Some(&current))
            });
            match sent {
                Ok(turn) => pass.waiting |= turn.is_some(),
                Err(e) if is_delivery_paused(&e) => {}
                Err(e) if is_edit_held(&e) => pass.waiting = true,
                // Another sender was first, or the database is busy.
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.get_ref().is_some_and(|e| e.is::<rusqlite::Error>()) =>
                {
                    pass.waiting = true
                }
                Err(_) => pass.refused.push(next.id),
            }
        }
        Ok(pass)
    }
}

#[cfg(test)]
mod tests;
