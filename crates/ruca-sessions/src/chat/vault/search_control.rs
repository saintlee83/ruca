//! A profile's explicit consent to share its derived conversation search index.
use super::*;
use serde_json::{Value, json};

/// Who builds the index locks this.
const WORKING: &str = "chat-search.lock";

/// Leaves the write lock free between two steps for longer than SQLite takes to look again when
/// somebody waited as long as this step `held` it: that long at most, and never over 100 ms.
fn pause(held: Duration) {
    thread::sleep((held + Duration::from_millis(5)).min(Duration::from_millis(110)));
}

fn has_control(db: &Connection) -> io::Result<bool> {
    db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='chat_search_control' AND type='table')", [], |r| r.get(0)).map_err(db_err)
}

pub(super) fn control(db: &Connection) -> io::Result<(Option<bool>, u64, Option<u64>)> {
    if !has_control(db)? {
        return Ok((None, 0, None));
    }
    db.query_row(
        "SELECT enabled,generation,reconciled FROM chat_search_control WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .map_err(db_err)
}

pub(super) fn refresh_allowed(db: &Connection) -> io::Result<()> {
    if control(db)?.0 == Some(false) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Session indexing is disabled in this profile",
        ));
    }
    Ok(())
}

pub(super) fn changed(tx: &Transaction<'_>, reconciled: Option<u64>) -> io::Result<()> {
    if has_control(tx)? {
        tx.execute(
            "UPDATE chat_search_control SET generation=generation+1, reconciled=? WHERE id=1",
            [reconciled],
        )
        .map_err(db_err)?;
    }
    Ok(())
}

pub(super) fn status(db: &Connection) -> io::Result<Value> {
    let (consent, generation, reconciled) = control(db)?;
    let enabled = consent.unwrap_or(false);
    let initialized = enabled && index_exists(db)?;
    let mut sessions = std::collections::BTreeMap::<String, u64>::new();
    let mut messages = 0u64;
    let mut due = 0u64;
    // What one step brings in is left to the next search.
    let behind = initialized && next_step(db)?.is_some_and(|(_, last)| !last);
    if initialized {
        let mut stmt=db.prepare("SELECT c.provider,count(DISTINCT t.chat),sum((f.prompt!='')+(f.answer!=''))
            FROM chat_search_fts f JOIN turns t ON t.number=f.rowid JOIN chats c ON c.id=t.chat GROUP BY c.provider").map_err(db_err)?;
        let mut rows = stmt.query([]).map_err(db_err)?;
        while let Some(row) = rows.next().map_err(db_err)? {
            sessions.insert(row.get(0).map_err(db_err)?, row.get(1).map_err(db_err)?);
            messages += row.get::<_, u64>(2).map_err(db_err)?;
        }
        due = db
            .query_row(
                "SELECT count(DISTINCT chat) FROM turns JOIN chat_search_dirty ON number=turn
                 WHERE chat IN (SELECT id FROM chats)",
                [],
                |r| r.get(0),
            )
            .map_err(db_err)?;
    } else if enabled {
        due = db
            .query_row(
                "SELECT count(DISTINCT chat) FROM turns WHERE chat IN (SELECT id FROM chats)",
                [],
                |r| r.get(0),
            )
            .map_err(db_err)?;
    }
    Ok(
        json!({"enabled":enabled,"phase":if behind {"indexing"} else if initialized && due==0 {"current"} else {"idle"},
      "supportedAgents":["claude","codex","gemini","opencode","copilot"],"filesIndexed":sessions.values().sum::<u64>(),
      "filesDue":due,"filesFailed":0,"messagesIndexed":messages,"degradedRoots":[],"sessionsByAgent":sessions,
      "lastReconcileAt":reconciled,"lastSweepCompletedAt":reconciled,"generation":generation}),
    )
}

impl Chats {
    pub fn vault_search_status(&self) -> io::Result<Value> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        status(&tx)
    }

    /// What changes with the index, while search is on. Unlike the status it counts nothing.
    pub fn vault_search_generation(&self) -> io::Result<Option<u64>> {
        let (enabled, generation, _) = control(&self.db)?;
        Ok((enabled == Some(true)).then_some(generation))
    }

    /// Turned on, the search begins its index with the newest messages. The status says "indexing"
    /// if that is not all: [`Self::index_messages`] or the searches to come bring in the rest.
    pub fn configure_vault_search(&self, enabled: bool) -> io::Result<Value> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS chat_search_control(id INTEGER PRIMARY KEY CHECK(id=1),
              enabled INTEGER, generation INTEGER NOT NULL DEFAULT 0, reconciled INTEGER);
              INSERT OR IGNORE INTO chat_search_control(id) VALUES(1);
              CREATE TRIGGER IF NOT EXISTS chat_search_rename AFTER UPDATE OF title ON chat_imports
                WHEN old.title IS NOT new.title BEGIN UPDATE chat_search_control SET generation=generation+1 WHERE enabled=1; END;",
        )
        .map_err(db_err)?;
        let updated=tx.execute("UPDATE chat_search_control SET enabled=?1,generation=generation+1 WHERE id=1 AND enabled IS NOT ?1",[enabled]).map_err(db_err)?;
        if enabled {
            // An existing owner-only index may already be up to date on first consent.
            if refresh_index(&tx)? {
                tx.execute(
                    "UPDATE chat_search_control SET reconciled=? WHERE reconciled IS NULL",
                    [now()],
                )
                .map_err(db_err)?;
            }
        } else if updated != 0 || index_exists(&tx)? {
            drop_index(&tx)?;
        }
        tx.commit().map_err(db_err)?;
        // Counting takes a while, and nobody has to wait for it.
        self.vault_search_status()
    }

    /// Brings everything into the index that was begun, in short transactions with pauses in which
    /// others write. After each, `go_on` hears how many turns are still to come, of how many. False
    /// if it had enough, or if the search was turned off or its index cleared meanwhile. While
    /// another window or command does this work, it only watches.
    pub fn index_messages(&self, mut go_on: impl FnMut(u64, u64) -> bool) -> io::Result<bool> {
        let count = |table| {
            let sql = format!("SELECT count(*) FROM {table}");
            self.db.query_row(&sql, [], |r| r.get(0)).map_err(db_err)
        };
        let all: u64 = count("turns")?;
        // Two at work would take turns with the write lock and leave no pause for anybody else.
        let only = private::ownership_file(&self.store.root.join(WORKING), true)?;
        let mut mine = false;
        loop {
            if !mine {
                mine = match only.try_lock() {
                    Ok(()) => true,
                    Err(fs::TryLockError::WouldBlock) => false,
                    Err(fs::TryLockError::Error(e)) => return Err(e),
                };
            }
            let tx = if mine {
                crate::outlast(|| {
                    Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
                })?
            } else {
                self.db.unchecked_transaction().map_err(db_err)?
            };
            let begun = Instant::now();
            if control(&tx)?.0 == Some(false) || !index_exists(&tx)? {
                return Ok(false);
            }
            let complete = mine && refresh_index(&tx)?;
            let left = if complete {
                0
            } else {
                count("chat_search_dirty")?
            };
            tx.commit().map_err(db_err)?;
            if left == 0 {
                return Ok(true);
            }
            if !go_on(left, all.max(left)) {
                return Ok(false);
            }
            pause(if mine {
                begun.elapsed()
            } else {
                Duration::from_secs(1)
            });
        }
    }
}

#[cfg(test)]
mod tests;
