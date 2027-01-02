//! Live completion notices for a fixed set of native conversations. The first
//! read is a boundary, never a replay of the conversation or its latest turn.
use super::{Chats, MAX_SEQUENCE, Provider, Target, Uuid, db_err, denied, io, params};
use crate::chat::{OWNER_STOPPED, rewind::COPIED};
use std::{collections::BTreeMap, path::Path};

const MAX_BATCH: usize = 256;

/// A verdict committed by the worker. Keep the private PTY identity only to
/// distinguish a replaced turn before delivering an event.
#[derive(Debug, PartialEq, Eq)]
pub struct Completion {
    pub chat: Uuid,
    pub number: u64,
    pub outcome: &'static str,
    pub finished_ms: u64,
    worker: Uuid,
}

#[derive(Default)]
pub struct Cursor {
    through: BTreeMap<Uuid, u64>,
    pending: BTreeMap<(Uuid, u64), Uuid>,
}

impl Target {
    /// Match the captured folder before opening a transaction on the chat database.
    pub fn workspace(&self) -> &Path {
        &self.cwd
    }

    fn check_feed(&self, chats: &Chats) -> io::Result<()> {
        self.validate(chats)?;
        if self.provider == Provider::Unsupported
            || chats
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM scheduled_work WHERE chat=?)",
                    [self.id.to_string()],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(db_err)?
        {
            return Err(denied());
        }
        Ok(())
    }
}

// Project only the known verdicts. An unexplained interruption is not a
// cancellation. Do not read a prompt, an answer or an error into memory.
const COLUMNS: &str = "t.number,t.session,t.finished,
    CASE WHEN t.state IN ('queued','running') THEN 0
         WHEN t.state='completed' THEN 1
         WHEN t.state='failed' THEN 2
         WHEN t.state IN ('canceled','cancelled','stopped')
           OR (t.state='interrupted' AND t.error=?1) THEN 3
         ELSE 4 END";

struct Row {
    number: u64,
    worker: Uuid,
    finished: Option<u64>,
    state: u8,
}

fn read(row: &rusqlite::Row<'_>) -> io::Result<Row> {
    let worker: String = row.get(1).map_err(db_err)?;
    let worker = Uuid::parse_str(&worker).map_err(|_| denied())?;
    let number = row.get(0).map_err(db_err)?;
    if worker.is_nil() || !(1..=MAX_SEQUENCE).contains(&number) {
        return Err(denied());
    }
    Ok(Row {
        number,
        worker,
        finished: row.get(2).map_err(db_err)?,
        state: row.get(3).map_err(db_err)?,
    })
}

impl Row {
    fn completion(self, chat: Uuid) -> Option<Completion> {
        Some(Completion {
            chat,
            number: self.number,
            outcome: match self.state {
                1 => "success",
                2 => "failure",
                3 => "cancellation",
                _ => return None,
            },
            finished_ms: self.finished.filter(|n| (1..=MAX_SEQUENCE).contains(n))?,
            worker: self.worker,
        })
    }
}

impl Cursor {
    /// All targets share one SQLite snapshot. Remember unfinished workers,
    /// including those already running at subscription time. A timestamp
    /// alone cannot order same-millisecond completions or a late commit.
    pub fn poll(&mut self, chats: &Chats, targets: &[&Target]) -> io::Result<Vec<Completion>> {
        let tx = chats.db.unchecked_transaction().map_err(db_err)?;
        // SQLite can reuse deleted row numbers. Removing an unrelated import
        // must not leave new turns below a global high-water mark. Count each
        // chat's temporarily hidden Undo rows as history, even on first read.
        let mut through = BTreeMap::new();
        let baseline = self.through.is_empty();
        let mut pending = BTreeMap::new();
        let mut events = Vec::new();
        let mut remaining = MAX_BATCH;
        let mut waiting = self.pending.clone();
        let filter = if !baseline {
            "t.number>=?3"
        } else {
            "t.state IN ('queued','running') AND t.number>=?3"
        };
        {
            let mut query = tx
                .prepare_cached(&format!(
                    "SELECT {COLUMNS} FROM turns t
                 WHERE t.chat=?2 AND {filter} AND NOT {COPIED}
                 ORDER BY t.number LIMIT ?4"
                ))
                .map_err(db_err)?;
            let mut newest = tx
                .prepare_cached(
                    "SELECT max(
                   coalesce((SELECT max(number) FROM turns WHERE chat=?1),0),
                   coalesce((SELECT max(number) FROM turns WHERE chat=(
                     SELECT away FROM chat_rewind_undos WHERE of_chat=?1)),0))",
                )
                .map_err(db_err)?;
            for target in targets {
                target.check_feed(chats)?;
                let chat = target.id;
                let observed: u64 = newest
                    .query_row([chat.to_string()], |r| r.get(0))
                    .map_err(db_err)?;
                if through.insert(chat, observed).is_some() {
                    return Err(denied());
                }
                let last = if baseline {
                    0
                } else {
                    *self.through.get(&chat).ok_or_else(denied)?
                };
                let first = waiting
                    .range((chat, 0)..=(chat, u64::MAX))
                    .next()
                    .map_or(last.saturating_add(1), |(&(_, n), _)| n);
                let mut rows = query
                    .query(params![
                        OWNER_STOPPED,
                        chat.to_string(),
                        first,
                        remaining + 1
                    ])
                    .map_err(db_err)?;
                while let Some(row) = rows.next().map_err(db_err)? {
                    remaining = remaining.checked_sub(1).ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "Completion subscriber fell behind",
                        )
                    })?;
                    let row = read(row)?;
                    let key = (chat, row.number);
                    if let Some(worker) = waiting.remove(&key) {
                        if worker != row.worker {
                            return Err(denied());
                        }
                    } else if row.number <= last {
                        continue;
                    }
                    if row.state == 0 {
                        pending.insert(key, row.worker);
                    } else if let Some(event) = row.completion(chat) {
                        events.push(event);
                    }
                }
            }
        }
        if !waiting.is_empty() || (!baseline && through.len() != self.through.len()) {
            return Err(denied());
        }
        tx.commit().map_err(db_err)?;
        self.through = through;
        self.pending = pending;
        events.sort_by_key(|e| (e.finished_ms, e.number));
        Ok(events)
    }
}

impl Completion {
    /// A receiver can be slow, or the owner can rewind or replace the chat
    /// while earlier events are being sent. Never send a stale queued verdict.
    pub fn validate(&self, chats: &Chats, target: &Target) -> io::Result<()> {
        if self.chat != target.id {
            return Err(denied());
        }
        let tx = chats.db.unchecked_transaction().map_err(db_err)?;
        target.check_feed(chats)?;
        let mut query = tx
            .prepare_cached(&format!(
                "SELECT {COLUMNS} FROM turns t WHERE t.chat=?2 AND t.number=?3 AND NOT {COPIED}"
            ))
            .map_err(db_err)?;
        let mut rows = query
            .query(params![OWNER_STOPPED, self.chat.to_string(), self.number])
            .map_err(db_err)?;
        let current = read(rows.next().map_err(db_err)?.ok_or_else(denied)?)?;
        if current.completion(self.chat).as_ref() != Some(self) {
            return Err(denied());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
