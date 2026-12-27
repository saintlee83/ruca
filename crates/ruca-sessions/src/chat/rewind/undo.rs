//! Undoing a rewind. The turns that it took back are not copied: they stay in the chat database
//! with all that belongs to them, under the ID of no chat, where no list, search or count finds
//! them. They go for good as soon as the chat goes on without them.
use super::{
    super::{live, now},
    *,
};

/// As long as the copies of files that a rewind replaced.
const KEPT_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// `away`: what stands for the chat in the rows of the turns that went. `thread`, `through`,
/// `requested`, `compacted` and `used` were the chat's own. `last` and `fork` are the turn and the message the
/// chat was left at. `files`: the snapshot from before the files went back.
///
/// The chat's column is not called as in other tables, so that a chat that is deleted leaves its
/// row here, which finds the turns.
pub(super) const TABLE: &str = "CREATE TABLE IF NOT EXISTS chat_rewind_undos(
    of_chat TEXT PRIMARY KEY,away TEXT NOT NULL,thread TEXT,through INTEGER,
    requested INTEGER,compacted INTEGER,used INTEGER,last INTEGER,fork TEXT,files TEXT,at INTEGER NOT NULL);";

/// The rewinds since ?1 whose chat is still as they left it.
const OFFERED: &str = "FROM chat_rewind_undos u JOIN chats c ON c.id=u.of_chat
    WHERE u.at>?1 AND c.thread IS NULL
        AND u.last IS (SELECT max(number) FROM turns WHERE chat=c.id)
        AND u.fork IS (SELECT message FROM chat_rewinds WHERE chat=c.id)";

/// A rewind that can be undone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Undo {
    pub chat: Uuid,
    away: String,
    /// The message that returned to the composer, as it was sent.
    pub prompt: String,
    pub images: Vec<Uuid>,
    files: Option<Uuid>,
}

impl Undo {
    /// The workspace's files went back too.
    pub fn has_files(&self) -> bool {
        self.files.is_some()
    }
}

fn since() -> u64 {
    now().saturating_sub(KEPT_MS)
}

/// Gives the turns of chat `from`, from number `since` on, to chat `to`, with what belongs to them.
fn hand_over(tx: &Connection, from: &str, since: u64, to: &str) -> io::Result<()> {
    if inbox::has(tx, "chat_search_dirty")? {
        tx.execute(
            "INSERT OR IGNORE INTO chat_search_dirty
             SELECT number FROM turns WHERE chat=? AND number>=?",
            params![from, since],
        )
        .map_err(db_err)?;
    }
    let run = |sql: &str| tx.execute(sql, params![from, since, to]).map_err(db_err);
    if inbox::has(tx, "chat_context_clears")? {
        run("UPDATE chat_context_clears SET chat=?3 WHERE chat=?1 AND after_turn>=?2")?;
    }
    for (table, column, what) in GOES {
        if tx.column_exists(None, *table, "chat").map_err(db_err)? {
            run(&format!(
                "UPDATE {table} SET chat=?3 WHERE {column} IN {what}"
            ))?;
        }
    }
    Ok(())
}

/// Takes the turns of a chat out of it, from number `turn` on. What `chats` and the tables with a
/// row for each chat say is kept, and still to be changed.
pub(super) fn put_away(
    tx: &Connection,
    chat: &str,
    turn: u64,
    files: Option<Uuid>,
) -> io::Result<()> {
    let away = Uuid::new_v4().to_string();
    let used = if inbox::has(tx, "chat_context_usage")? {
        "(SELECT used FROM chat_context_usage WHERE chat=id)"
    } else {
        "NULL"
    };
    tx.execute(
        &format!(
            "INSERT INTO chat_rewind_undos(of_chat,away,thread,through,requested,compacted,used,files,at)
             SELECT id,?2,thread,(SELECT through FROM chat_forks WHERE chat=id),
                (SELECT requested FROM chat_prompt_cache WHERE chat=id),
                (SELECT compacted FROM chat_prompt_cache WHERE chat=id),{used},?3,?4
             FROM chats WHERE id=?1"
        ),
        params![chat, away, files.map(|name| name.to_string()), now()],
    )
    .map_err(db_err)?;
    for attached in [PICTURES, FILES, MADE] {
        tx.execute(
            &format!("UPDATE chat_attachments SET chat=?3 WHERE chat=?1 AND id IN {attached}"),
            params![chat, turn, away],
        )
        .map_err(db_err)?;
    }
    hand_over(tx, chat, turn, &away)?;
    tx.execute("UPDATE chat_rewinds SET chat=? WHERE chat=?", [&away, chat])
        .map_err(db_err)?;
    Ok(())
}

/// Keeps how the rewind left the chat: it can be undone until that changes.
pub(super) fn offer(tx: &Connection, chat: &str) -> io::Result<()> {
    tx.execute(
        "UPDATE chat_rewind_undos SET last=(SELECT max(number) FROM turns WHERE chat=?1),
            fork=(SELECT message FROM chat_rewinds WHERE chat=?1) WHERE of_chat=?1",
        [chat],
    )
    .map_err(db_err)?;
    Ok(())
}

fn away(tx: &Connection, sql: &str, params: impl rusqlite::Params) -> io::Result<Vec<String>> {
    tx.prepare(sql)
        .and_then(|mut query| query.query_map(params, |r| r.get(0))?.collect())
        .map_err(db_err)
}

/// Deletes turns that were put away, with all that belongs to them.
fn let_go(tx: &Connection, away: &[String]) -> io::Result<()> {
    let highest = || {
        let sql = "SELECT coalesce(max(number),0) FROM turns";
        tx.query_row(sql, [], |r| r.get::<_, u64>(0))
            .map_err(db_err)
    };
    let top = highest()?;
    let sessions = tx.path().and_then(|path| Path::new(path).parent());
    for away in away {
        // What the agent had not finished of a reply is beside the store.
        for turn in self::away(tx, "SELECT session FROM turns WHERE chat=?", [away])? {
            if let Some(sessions) = sessions {
                live::forget(sessions, &turn);
            }
        }
        tx.execute(
            "DELETE FROM chat_attachment_chunks
             WHERE id IN (SELECT id FROM chat_attachments WHERE chat=?)",
            [away],
        )
        .map_err(db_err)?;
        for (table, column, what) in GOES {
            if inbox::has(tx, table)? {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE {column} IN {what}"),
                    params![away, 0],
                )
                .map_err(db_err)?;
            }
        }
        for table in ["chat_attachments", "chat_context_clears", "chat_rewinds"] {
            if inbox::has(tx, table)? {
                tx.execute(&format!("DELETE FROM {table} WHERE chat=?"), [away])
                    .map_err(db_err)?;
            }
        }
        tx.execute("DELETE FROM chat_rewind_undos WHERE away=?", [away])
            .map_err(db_err)?;
    }
    if highest()? < top {
        // SQLite would give the number to the next turn of any chat, and receipts and
        // other windows still know it as the one that is gone.
        tx.execute(
            "INSERT INTO turns(number,chat,session,prompt,state,created) VALUES(?,'',?,'','rewound',0)",
            params![top, Uuid::new_v4().to_string()],
        )
        .map_err(db_err)?;
    }
    tx.execute(
        "DELETE FROM turns WHERE chat='' AND number<(SELECT max(number) FROM turns)",
        [],
    )
    .map_err(db_err)?;
    Ok(())
}

/// The last rewind of this chat stays as it is.
pub(in crate::chat) fn end(tx: &Connection, chat: &str) -> io::Result<()> {
    let sql = "SELECT away FROM chat_rewind_undos WHERE of_chat=?";
    let_go(tx, &away(tx, sql, [chat])?)
}

impl Chats {
    /// The rewind of this chat that can be undone, if there is one.
    pub fn rewind_undo(&self, chat: Uuid) -> io::Result<Option<Undo>> {
        type Row = (String, Option<String>, String, String);
        let row: Option<Row> = self
            .db
            .query_row(
                &format!(
                    "SELECT away,files,prompt,image_ids FROM (SELECT u.away,u.files {OFFERED}
                        AND u.of_chat=?2) JOIN turns ON chat=away ORDER BY number LIMIT 1"
                ),
                params![since(), chat.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(db_err)?;
        let Some((away, files, prompt, images)) = row else {
            return Ok(None);
        };
        Ok(Some(Undo {
            chat,
            away,
            prompt,
            images: serde_json::from_str(&images)?,
            files: files.and_then(|name| name.parse().ok()),
        }))
    }

    fn check_undo(&self, undo: &Undo) -> io::Result<()> {
        if self.rewind_undo(undo.chat)?.as_ref() != Some(undo) {
            return Err(invalid(
                "This rewind can't be undone any more: the chat went on, or what was kept for it is gone. Nothing was changed.",
            ));
        }
        self.check_idle(undo.chat)
    }

    /// What undoing the rewind does to the workspace's files: only to those it changed.
    pub fn review_undo_files(&self, undo: &Undo) -> io::Result<Files> {
        self.check_undo(undo)?;
        let name = undo
            .files
            .ok_or_else(|| invalid("This rewind left the workspace files as they were."))?;
        self.look_at_files(undo.chat, name)
    }

    /// Takes the chat, and the files as the user was shown, to where they were before the rewind,
    /// or neither. Gives the folder with the files that this replaced or deleted.
    pub fn undo_rewind(&self, undo: &Undo, files: Option<&Files>) -> io::Result<Option<PathBuf>> {
        let Some(files) = files else {
            return self.bring_back(undo).map(|()| None);
        };
        self.with_files(undo.chat, |snapshots| {
            // The files wait for what is known to stop the chat.
            self.check_undo(undo)?;
            files.restore(snapshots, None, || self.bring_back(undo))
        })
    }

    fn bring_back(&self, undo: &Undo) -> io::Result<()> {
        self.reconcile(undo.chat)?;
        self.store.with_starts_paused(|| {
            let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
                .map_err(db_err)?;
            self.check_undo(undo)?;
            let (chat, away) = (undo.chat.to_string(), &undo.away);
            // They are counted as turns of the chat again.
            tx.execute(
                "DELETE FROM chat_rewound_turns
                 WHERE session IN (SELECT session FROM turns WHERE chat=?)",
                [away],
            )
            .map_err(db_err)?;
            hand_over(&tx, away, 0, &chat)?;
            tx.execute("DELETE FROM chat_rewinds WHERE chat=?", [&chat])
                .map_err(db_err)?;
            for table in ["chat_attachments", "chat_rewinds"] {
                let sql = format!("UPDATE {table} SET chat=? WHERE chat=?");
                tx.execute(&sql, [&chat, away]).map_err(db_err)?;
            }
            for (table, column) in [
                ("chat_forks", "through"),
                ("chat_prompt_cache", "requested"),
                ("chat_prompt_cache", "compacted"),
                ("chat_context_usage", "used"),
            ] {
                if inbox::has(&tx, table)? {
                    let sql = format!(
                        "UPDATE {table} SET {column}=
                            (SELECT {column} FROM chat_rewind_undos WHERE of_chat=?1) WHERE chat=?1"
                    );
                    tx.execute(&sql, [&chat]).map_err(db_err)?;
                }
            }
            for sql in [
                "UPDATE chats SET thread=(SELECT thread FROM chat_rewind_undos WHERE of_chat=?1)
                 WHERE id=?1",
                "DELETE FROM chat_rewind_undos WHERE of_chat=?1",
            ] {
                tx.execute(sql, [&chat]).map_err(db_err)?;
            }
            tx.commit().map_err(db_err)
        })
    }

    /// Deletes what was kept for rewinds that can't be undone any more. It runs before each turn,
    /// and now and then while the app does.
    pub fn tidy_undos(&self) -> io::Result<()> {
        let over = |db: &Connection| {
            let sql = format!(
                "SELECT away FROM chat_rewind_undos WHERE of_chat NOT IN (SELECT u.of_chat {OFFERED})"
            );
            away(db, &sql, [since()])
        };
        if over(&self.db)?.is_empty() {
            return Ok(());
        }
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let_go(&tx, &over(&tx)?)?;
        tx.commit().map_err(db_err)?;
        self.tidy_files();
        Ok(())
    }
}

#[cfg(test)]
mod tests;
