//! What a queue may send by itself. After a turn that failed, reached a usage limit or was
//! stopped, and after Ruca was closed, its messages wait until the user sends one or another
//! turn begins. A message written after the stop, or since Ruca runs again, still goes.
use super::{BatchItem, Chats, Connection, OptionalExtension, Uuid, db_err, now, params};
use crate::chat::{WORKER_DIED, codex::has_table};
use std::{io, path::Path};

const FAILED: &str = "the last turn failed";
const LIMITED: &str = "the agent reached its usage limit";
const SIGNED_OUT: &str = "the agent is not signed in";
const STOPPED: &str = "the last turn was stopped";
const DIED: &str = "the agent ended unexpectedly";
const RESTARTED: &str = "Ruca was closed before these messages were sent";
/// Later than any message.
const ALL: u64 = i64::MAX as u64;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Upcoming {
    /// The message that goes next by itself.
    pub next: Option<BatchItem>,
    /// Why the first message waits for the user, to follow "because".
    pub held: Option<&'static str>,
}

/// Remembers when the user stopped a turn: it takes a moment to end, and what they write
/// meanwhile is meant to go.
pub(in crate::chat) fn stop_asked(db: &Connection, session: Uuid) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_stops(session TEXT PRIMARY KEY, asked INTEGER NOT NULL)",
    )
    .map_err(db_err)?;
    db.execute(
        "INSERT OR REPLACE INTO chat_stops(session,asked) VALUES(?,?)",
        params![session.to_string(), now()],
    )
    .map_err(db_err)?;
    Ok(())
}

/// Remembers when the messages were written, before their `created` changes to put them in
/// another order.
pub(super) fn keep_times(db: &Connection, chat: Uuid) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_prompt_times(id TEXT PRIMARY KEY, written INTEGER NOT NULL);
         DELETE FROM chat_prompt_times WHERE id NOT IN
             (SELECT id FROM chat_prompts UNION ALL SELECT id FROM chat_steers);",
    )
    .map_err(db_err)?;
    db.execute(
        "INSERT OR IGNORE INTO chat_prompt_times(id,written)
         SELECT id,created FROM chat_prompts WHERE chat=?1
         UNION ALL SELECT id,created FROM chat_steers WHERE chat=?1",
        [chat.to_string()],
    )
    .map_err(db_err)?;
    Ok(())
}

/// Looks at the queue for a Ruca that runs since `since`.
pub(super) fn read(db: &Connection, chat: Uuid, since: u64) -> io::Result<Upcoming> {
    let chat = chat.to_string();
    let written = if has_table(db, "chat_prompt_times")? {
        "coalesce((SELECT written FROM chat_prompt_times t WHERE t.id=chat_prompts.id),created)"
    } else {
        "created"
    };
    let first: Option<u64> = db
        .query_row(
            &format!("SELECT {written} FROM chat_prompts WHERE chat=? ORDER BY created,id LIMIT 1"),
            [&chat],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;
    let Some(first) = first else {
        return Ok(Upcoming::default());
    };
    let turn: Option<(String, String, Option<String>, u64, u64)> = db
        .query_row(
            "SELECT session,state,error,created,coalesce(finished,created) FROM turns
             WHERE chat=? ORDER BY number DESC LIMIT 1",
            [&chat],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(db_err)?;
    // The messages from before this moment wait.
    let (before, held) = match turn {
        None => (since, RESTARTED),
        Some((_, state, ..)) if matches!(&*state, "queued" | "running") => {
            return Ok(Upcoming::default());
        }
        Some((session, state, error, created, ended)) => {
            let find = |table: &str, column: &str| -> io::Result<Option<u64>> {
                if !has_table(db, table)? {
                    return Ok(None);
                }
                let sql = format!("SELECT {column} FROM {table} WHERE session=?");
                let found = db.query_row(&sql, [&session], |r| r.get(0));
                found.optional().map_err(db_err)
            };
            let stop = find("chat_stops", "asked")?;
            // The user had the first message sent instead of the turn, however old both are. It goes
            // too if the turn ended by itself in that moment.
            let send_now = find("chat_send_now", "asked")?
                .is_some_and(|at| at >= since && stop.is_none_or(|stop| at > stop));
            let (before, held) = match (&*state, stop) {
                ("failed", _) if find("chat_usage_limits", "1")?.is_some() => (ALL, LIMITED),
                ("failed", _) if find("chat_signed_out", "1")?.is_some() => (ALL, SIGNED_OUT),
                _ if send_now => (0, STOPPED),
                ("failed", _) => (ALL, FAILED),
                // Also when the turn completed before the stop reached it.
                (_, Some(at)) => (at + 1, STOPPED),
                ("completed", None) => (0, STOPPED),
                _ if error.as_deref() == Some(WORKER_DIED) => (ALL, DIED),
                _ => (ALL, STOPPED),
            };
            if created < since && !send_now && (ended < since || before < since) {
                (before.max(since), RESTARTED)
            } else {
                (before, held)
            }
        }
    };
    let next: Option<(String, u32)> = db
        .query_row(
            &format!(
                "SELECT id,revision FROM chat_prompts WHERE chat=? AND {written}>=?
                 ORDER BY created,id LIMIT 1"
            ),
            params![chat, before],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db_err)?;
    Ok(Upcoming {
        next: next
            .map(|(id, revision)| {
                let id = id.parse().map_err(io::Error::other)?;
                io::Result::Ok(BatchItem { id, revision })
            })
            .transpose()?,
        held: (first < before).then_some(held),
    })
}

impl Chats {
    pub fn queue_upcoming(&self, chat: Uuid, since: u64) -> io::Result<Upcoming> {
        read(&self.db, chat, since)
    }

    /// Sends the message nobody asked for right now. None when it is no longer the one to go.
    pub fn queue_send_upcoming(
        &self,
        chat: Uuid,
        item: &BatchItem,
        since: u64,
        worker: &Path,
    ) -> io::Result<Option<u64>> {
        // Asked again under the write lock: the user may have stopped or sent something since.
        let current = |db: &Connection| {
            Ok(read(db, chat, since)?
                .next
                .is_some_and(|next| next == *item))
        };
        self.queue_send_if(chat, item.id, item.revision, worker, Some(&current))
    }
}

#[cfg(test)]
mod tests;
