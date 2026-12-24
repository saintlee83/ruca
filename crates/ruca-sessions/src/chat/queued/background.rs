//! The queues of chats nobody looks at. A window sends the queue of a chat it shows, where the
//! user sees what comes of it. Out of sight a message goes only after a turn that completed: a
//! failure, a usage limit or a stop leaves the queue to the user, as do messages from before
//! Ruca was closed.
use super::{Chats, Connection, Uuid, db_err, is_delivery_paused, is_edit_held, params};
use crate::chat::{codex::has_table, limits::UNPAUSED};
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

/// The first message of each queue that may go now, for a Ruca that runs since ?1.
fn next(db: &Connection) -> io::Result<String> {
    // Send now stopped the turn to have its message sent, however old both are.
    let send_now = if has_table(db, "chat_send_now")? {
        "EXISTS(SELECT 1 FROM chat_send_now WHERE session=t.session AND asked>=?1)"
    } else {
        "0"
    };
    // CROSS keeps SQLite from starting at the turns: there are many, and few messages wait.
    Ok(format!(
        "SELECT c.id,p.id,p.revision FROM chat_prompts p CROSS JOIN chats c ON c.id=p.chat
            CROSS JOIN turns t ON t.chat=c.id LEFT JOIN chat_account_homes a ON a.chat=c.id
         WHERE t.number=(SELECT max(number) FROM turns WHERE chat=c.id)
            AND p.id=(SELECT id FROM chat_prompts WHERE chat=c.id ORDER BY created,id LIMIT 1)
            AND (t.state='completed' OR t.state IN ('interrupted','canceled') AND {send_now})
            AND coalesce(t.finished,t.created)>=?1 AND (p.created>=?1 OR t.created>=?1 OR {send_now})
            AND coalesce(a.active,1)=1 AND {UNPAUSED}
            AND NOT EXISTS(SELECT 1 FROM chat_imports WHERE chat=c.id)
            AND NOT EXISTS(SELECT 1 FROM bot_group_chats WHERE chat=c.id)
            AND NOT EXISTS(SELECT 1 FROM run_workers WHERE chat=c.id)"
    ))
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
        let next = next(&self.db)?;
        let ready: Vec<(String, String, u32)> = self
            .db
            .prepare(&next)
            .and_then(|mut q| {
                q.query_map([since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect()
            })
            .map_err(db_err)?;
        let mut messages = Vec::new();
        for (chat, id, revision) in ready {
            let parse = |id: String| id.parse::<Uuid>().map_err(io::Error::other);
            let (chat, id) = (parse(chat)?, parse(id)?);
            if !skip.contains(&chat) && !skip.contains(&id) {
                messages.push((chat, id, revision));
            }
        }
        if messages.is_empty() {
            return Ok(pass);
        }
        let archived = archived()?;
        for (chat, id, revision) in messages {
            // Asked again under the write lock: the user may have stopped or sent something since.
            let current = |db: &Connection| {
                db.query_row(
                    &format!("SELECT EXISTS({next} AND p.id=?2 AND p.revision=?3)"),
                    params![since, id.to_string(), revision],
                    |r| r.get(0),
                )
                .map_err(db_err)
            };
            let sent = self.info(chat).and_then(|info| {
                if archived.contains(&info.cwd)
                    || !info.cwd.is_dir()
                    || self.linked_cli(chat, &info.cwd).unwrap_or(true)
                {
                    return Ok(None);
                }
                self.queue_send_if(chat, id, revision, worker, Some(&current))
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
                Err(_) => pass.refused.push(id),
            }
        }
        Ok(pass)
    }
}

#[cfg(test)]
mod tests;
