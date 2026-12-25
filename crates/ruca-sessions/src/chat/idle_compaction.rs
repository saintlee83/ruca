//! Orca's compaction of an idle Claude chat: once, shortly before Claude's prompt cache of the
//! conversation expires, while reading that conversation again still costs little.
use super::{Admission, Chats, Connection, Uuid, db_err, now, params};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashSet},
    io,
    path::{Path, PathBuf},
};

const MINUTE_MS: u64 = 60_000;
/// Only the cache that lives an hour is waited for. After this long it is compacted, and once it
/// is too late, the whole conversation would be paid for again.
const DUE_MS: u64 = 54 * MINUTE_MS;
const TOO_LATE_MS: u64 = 58 * MINUTE_MS;
const MIN_TOKENS: u64 = 200_000;
/// Whether turn `t` is Claude's command and not work of its own.
pub(super) const COMMAND: &str = "(t.prompt='/compact' OR t.prompt LIKE '/compact %')";

/// `requested`: the last request that left a prompt cache of an hour. `compacted`: the turn that
/// compacted the idle chat.
pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_prompt_cache(
            chat TEXT PRIMARY KEY, requested INTEGER, compacted INTEGER)",
    )
    .map_err(db_err)
}

/// Follows the cache through a request of the main thread, by its `message_start`.
pub(super) fn observe(db: &Connection, chat: &str, event: &Value) -> io::Result<()> {
    let usage = &event["event"]["message"]["usage"];
    let count = |value: &Value| value.as_u64().unwrap_or(0);
    let written = |life: &str| count(&usage["cache_creation"][life]) > 0;
    // The frame arrives once the first token does.
    let at = now().saturating_sub(count(&event["ttft_ms"]));
    if written("ephemeral_5m_input_tokens") {
        return forget(db, chat);
    }
    let sql = if written("ephemeral_1h_input_tokens") {
        "INSERT INTO chat_prompt_cache(chat,requested) VALUES(?,?)
            ON CONFLICT(chat) DO UPDATE SET requested=excluded.requested"
    } else if count(&usage["cache_read_input_tokens"]) > 0 {
        // Reading a cache renews the life it was written with.
        "UPDATE chat_prompt_cache SET requested=?2 WHERE chat=?1 AND requested IS NOT NULL"
    } else {
        return forget(db, chat);
    };
    db.execute(sql, params![chat, at]).map_err(db_err)?;
    Ok(())
}

pub(super) fn forget(db: &Connection, chat: &str) -> io::Result<()> {
    db.execute(
        "UPDATE chat_prompt_cache SET requested=NULL WHERE chat=?",
        [chat],
    )
    .map_err(db_err)?;
    Ok(())
}

impl Chats {
    /// Compact the idle ones among the `open` chats whose cache is about to expire, each at most
    /// once until it is used again.
    pub fn compact_idle(
        &self,
        worker: &Path,
        archived: &BTreeSet<PathBuf>,
        open: &HashSet<Uuid>,
    ) -> io::Result<()> {
        let now = now();
        let due: Vec<String> = self
            .db
            .prepare("SELECT chat FROM chat_prompt_cache WHERE requested BETWEEN ? AND ?")
            .and_then(|mut q| {
                let between = [now.saturating_sub(TOO_LATE_MS), now.saturating_sub(DUE_MS)];
                q.query_map(between, |r| r.get(0))?.collect()
            })
            .map_err(db_err)?;
        for chat in due {
            if self.store.is_closing() {
                break;
            }
            let chat = chat.parse().map_err(io::Error::other)?;
            if open.contains(&chat) {
                // A turn that could not start says so in its chat; the others still have theirs.
                let _ = self.compact_if_idle(chat, worker, archived);
            }
        }
        Ok(())
    }

    fn compact_if_idle(
        &self,
        chat: Uuid,
        worker: &Path,
        archived: &BTreeSet<PathBuf>,
    ) -> io::Result<()> {
        let cwd = self.info(chat)?.cwd;
        if archived.contains(&cwd) || !cwd.is_dir() {
            return Ok(());
        }
        // Runs under the write lock of the turn's insert, and uses the cache up with it.
        let claim = |db: &Connection| {
            let used = self.context_usage(chat)?.map_or(0, |usage| usage.used);
            // Its queue is empty, no turn runs, and no terminal or bot goes on with it.
            if used < MIN_TOKENS || !self.context_in_snapshot(chat)?.can_clear {
                return Ok(false);
            }
            let now = now();
            db.execute(
                &format!(
                    "UPDATE chat_prompt_cache SET requested=NULL
                     WHERE chat=?1 AND requested BETWEEN ?2 AND ?3
                     -- Claude could not fork from before the summary.
                     AND NOT EXISTS(SELECT 1 FROM chat_rewinds r JOIN chats c ON c.thread=r.thread
                        WHERE c.id=?1)
                     AND EXISTS(
                        SELECT 1 FROM turns t WHERE t.chat=?1 AND t.state='completed'
                        AND NOT {COMMAND} AND t.number=(SELECT max(number) FROM turns WHERE chat=?1))"
                ),
                params![
                    chat.to_string(),
                    now.saturating_sub(TOO_LATE_MS),
                    now.saturating_sub(DUE_MS)
                ],
            )
            .map(|changed| changed == 1)
            .map_err(db_err)
        };
        let sent = self.admit_if_current(
            chat,
            "/compact",
            worker,
            Admission::Manual,
            &[],
            Some(&claim),
        )?;
        if let Some(turn) = sent {
            self.db
                .execute(
                    "UPDATE chat_prompt_cache SET compacted=? WHERE chat=?",
                    params![turn, chat.to_string()],
                )
                .map_err(db_err)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
