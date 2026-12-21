//! Sleep hides an explicitly reviewed, idle native conversation from the
//! active list. It never deletes history, clears provider context, or stops
//! a running turn. A new submission wakes it in the admitting transaction.
#[cfg(test)]
mod tests;
use super::{
    Chats, Connection, Conversation, OptionalExtension, TransactionBehavior, Uuid, db_err, invalid,
    io, now, params,
};
use crate::State;
use rusqlite::Transaction;
use serde::Serialize;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

#[derive(Serialize)]
pub struct SleepingChat {
    #[serde(flatten)]
    pub conversation: Conversation,
    pub slept_ms: u64,
    pub last_turn: u64,
}

#[derive(PartialEq)]
struct Candidate {
    id: Uuid,
    version: String,
    last_turn: u64,
    revision: u64,
}

/// Opaque to the runtime peer. One approval is tied to an exact conversation,
/// turn, provider context and sleep/wake generation.
pub struct Selection {
    cwd: PathBuf,
    rows: Vec<Candidate>,
}

impl Selection {
    pub fn ids(&self) -> Vec<Uuid> {
        self.rows.iter().map(|row| row.id).collect()
    }
}

/// The host stages all marks before requesting any PTY stops. Dropping this
/// value rolls them back if a terminal cannot be admitted for stopping.
#[must_use]
pub struct Pending<'a>(Transaction<'a>);

impl Pending<'_> {
    pub fn commit(self) -> io::Result<()> {
        self.0.commit().map_err(db_err)
    }
}

fn present(db: &Connection) -> io::Result<bool> {
    db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='workspace_chat_sleep')",
        [], |r| r.get(0)).map_err(db_err)
}

pub(super) fn awake_list(db: &Connection, sql: String) -> io::Result<String> {
    if !present(db)? {
        return Ok(sql);
    }
    Ok(format!(
        "SELECT listed.* FROM ({sql}) AS listed
        LEFT JOIN workspace_chat_sleep sleeping ON sleeping.chat=listed.id
        WHERE sleeping.slept_ms IS NULL ORDER BY listed.created DESC,listed.id"
    ))
}

fn install(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS workspace_chat_sleep(
            chat TEXT PRIMARY KEY,revision INTEGER NOT NULL,approval TEXT,
            last_turn INTEGER NOT NULL,slept_ms INTEGER,
            CHECK((approval IS NULL)=(slept_ms IS NULL)));
        CREATE TRIGGER IF NOT EXISTS wake_on_chat_turn AFTER INSERT ON turns BEGIN
            UPDATE workspace_chat_sleep SET slept_ms=NULL,approval=NULL,revision=revision+1
            WHERE chat=NEW.chat;
        END;
        CREATE TRIGGER IF NOT EXISTS wake_on_chat_queue AFTER INSERT ON chat_prompts BEGIN
            UPDATE workspace_chat_sleep SET slept_ms=NULL,approval=NULL,revision=revision+1
            WHERE chat=NEW.chat;
        END;
        CREATE TRIGGER IF NOT EXISTS wake_on_chat_thread AFTER UPDATE OF thread ON chats
            WHEN OLD.thread IS NOT NEW.thread BEGIN
            UPDATE workspace_chat_sleep SET slept_ms=NULL,approval=NULL,revision=revision+1
            WHERE chat=NEW.id;
        END;
        CREATE TRIGGER IF NOT EXISTS forget_chat_sleep AFTER DELETE ON chats BEGIN
            DELETE FROM workspace_chat_sleep WHERE chat=OLD.id;
        END;",
    )
    .map_err(db_err)
}

fn changed() -> io::Error {
    invalid("Select the original idle native chat without queued work or a linked terminal")
}

impl Chats {
    fn sleep_candidate(&self, cwd: &Path, id: Uuid) -> io::Result<Candidate> {
        if id.is_nil() || self.info(id).map_err(|_| changed())?.cwd != cwd {
            return Err(changed());
        }
        // Reuse the same native conversation, account, queue, bot, group, run
        // and linked-CLI checks as the owner's context reset. No reconciliation
        // is allowed to mutate a conversation while it is being previewed.
        let context = self.context_in_snapshot(id)?;
        let version = context.version.ok_or_else(changed)?;
        let last_turn = context.last_turn.ok_or_else(changed)?;
        let key = id.to_string();
        let session: String = self
            .db
            .query_row(
                "SELECT session FROM turns WHERE chat=? AND number=? AND state='completed'",
                params![key, last_turn],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(changed)?;
        // A provider can finish journalling slightly before its process exits.
        match self.store.open(session.parse().map_err(|_| changed())?) {
            Ok(session) => {
                let info = session.info()?;
                let dir = crate::control::open_directory(cwd)?;
                if info.cwd != cwd
                    || !matches!(info.state, State::Exited | State::Stopped | State::Failed)
                    || !matches!(session.activity_binding(&dir)?, Some((false, _)))
                {
                    return Err(changed());
                }
            }
            // Completed native history can outlive its detached process record.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let mut revision = 0;
        if present(&self.db)?
            && let Some((old, asleep)) = self
                .db
                .query_row(
                    "SELECT revision,slept_ms IS NOT NULL FROM workspace_chat_sleep WHERE chat=?",
                    [&key],
                    |r| Ok((r.get(0)?, r.get::<_, bool>(1)?)),
                )
                .optional()
                .map_err(db_err)?
        {
            if asleep {
                return Err(changed());
            }
            revision = old;
        }
        Ok(Candidate {
            id,
            version,
            last_turn,
            revision,
        })
    }

    /// Use under the PTY launch reservation and the worktree registration lock.
    pub fn select_sleep_chats(&self, cwd: &Path, ids: &[Uuid]) -> io::Result<Selection> {
        let unique = ids.iter().copied().collect::<BTreeSet<_>>();
        if !(1..=64).contains(&ids.len()) || unique.len() != ids.len() {
            return Err(invalid("Select 1–64 distinct conversations"));
        }
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let rows = unique
            .into_iter()
            .map(|id| self.sleep_candidate(cwd, id))
            .collect::<io::Result<Vec<_>>>()?;
        tx.commit().map_err(db_err)?;
        Ok(Selection {
            cwd: cwd.to_owned(),
            rows,
        })
    }

    fn check_sleep_rows(&self, selection: &Selection) -> io::Result<()> {
        for row in &selection.rows {
            if self.sleep_candidate(&selection.cwd, row.id)? != *row {
                return Err(changed());
            }
        }
        Ok(())
    }

    pub fn check_sleep_chats(&self, selection: &Selection) -> io::Result<()> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        self.check_sleep_rows(selection)?;
        tx.commit().map_err(db_err)
    }

    /// Stage the entire batch or none. The caller serializes new terminal starts
    /// until commit so a newly attached CLI cannot race the idle check.
    pub fn stage_sleep_chats(
        &self,
        selection: &Selection,
        approval: Uuid,
    ) -> io::Result<Pending<'_>> {
        if approval.is_nil() {
            return Err(changed());
        }
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.check_sleep_rows(selection)?;
        install(&tx)?;
        let at = now();
        for row in &selection.rows {
            tx.execute(
                "INSERT INTO workspace_chat_sleep(chat,revision,approval,last_turn,slept_ms)
                VALUES(?,1,?,?,?) ON CONFLICT(chat) DO UPDATE SET revision=revision+1,
                approval=excluded.approval,last_turn=excluded.last_turn,slept_ms=excluded.slept_ms",
                params![row.id.to_string(), approval.to_string(), row.last_turn, at],
            )
            .map_err(db_err)?;
        }
        Ok(Pending(tx))
    }

    /// Confirm only marks still owned by this attempt. A newer submission or
    /// an explicit wake may have superseded it while terminal exits were awaited.
    pub fn confirmed_sleep_chats(
        &self,
        selection: &Selection,
        approval: Uuid,
    ) -> io::Result<Vec<Uuid>> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let mut confirmed = Vec::new();
        for row in &selection.rows {
            let marked = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspace_chat_sleep
                 WHERE chat=? AND approval=? AND revision=? AND slept_ms IS NOT NULL AND last_turn=?)",
                params![row.id.to_string(),approval.to_string(),row.revision+1,row.last_turn],
                |r|r.get::<_,bool>(0),
            ).map_err(db_err)?;
            if marked && self.context_in_snapshot(row.id)?.version.as_ref() == Some(&row.version) {
                confirmed.push(row.id);
            }
        }
        tx.commit().map_err(db_err)?;
        Ok(confirmed)
    }

    pub fn sleeping_chats(&self) -> io::Result<Vec<SleepingChat>> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        if !present(&tx)? {
            return Ok(Vec::new());
        }
        let mut q=tx.prepare("SELECT s.chat,s.slept_ms,s.last_turn,
            (SELECT substr(prompt,1,512) FROM turns WHERE chat=s.chat ORDER BY number LIMIT 1)
            FROM workspace_chat_sleep s WHERE s.slept_ms IS NOT NULL ORDER BY s.slept_ms DESC,s.chat")
            .map_err(db_err)?;
        let mut rows = q.query([]).map_err(db_err)?;
        let mut result = Vec::new();
        while let Some(row) = rows.next().map_err(db_err)? {
            let id: String = row.get(0).map_err(db_err)?;
            let mut conversation = self.info(id.parse().map_err(io::Error::other)?)?;
            if conversation.title.is_none() {
                conversation.title = row
                    .get::<_, Option<String>>(3)
                    .map_err(db_err)?
                    .as_deref()
                    .and_then(|text| super::vault_titles::display_text(text, 60));
            }
            result.push(SleepingChat {
                conversation,
                slept_ms: row.get(1).map_err(db_err)?,
                last_turn: row.get(2).map_err(db_err)?,
            });
        }
        Ok(result)
    }

    /// An explicit owner wake only restores visibility. No provider is launched.
    pub fn wake_chat(&self, id: Uuid) -> io::Result<bool> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let key = id.to_string();
        if !tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM chats WHERE id=?)",
                [&key],
                |r| r.get::<_, bool>(0),
            )
            .map_err(db_err)?
        {
            return Err(io::ErrorKind::NotFound.into());
        }
        let changed=present(&tx)? && tx.execute("UPDATE workspace_chat_sleep SET revision=revision+1,slept_ms=NULL,approval=NULL
            WHERE chat=? AND slept_ms IS NOT NULL",[&key]).map_err(db_err)?==1;
        tx.commit().map_err(db_err)?;
        Ok(changed)
    }
}
