//! Prepare an existing native thread or remove a read-only imported copy.
//! No transcript path is resolved and no provider process is started.
use super::{
    Chats, Provider, Transaction, TransactionBehavior, Uuid, db_err, index_exists, invalid, io,
    params, search_control,
};
use crate::TerminalChat;
use ring::digest::{Context, SHA256};
use serde::Serialize;
use std::path::PathBuf;

#[derive(Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Resume {
    pub agent: Provider,
    pub session_id: Uuid,
    pub file_path: String,
    pub cwd: PathBuf,
    pub argv: Vec<String>,
    pub use_real_codex_home: bool,
    pub execution_host_id: &'static str,
    pub last_turn: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Removal {
    pub chat: Uuid,
    pub agent: Provider,
    pub file_path: String,
    pub session_id: String,
    pub turns: usize,
    pub version: String,
}

fn changed() -> io::Error {
    invalid("Review the latest imported copy before removing it")
}

impl Chats {
    /// Return only the fixed provider arguments used by Continue in CLI.
    /// An imported provider UUID is provenance, never a resumable thread.
    pub fn prepare_session_resume(&self, chat: Uuid) -> io::Result<Resume> {
        self.reconcile(chat)?;
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        self.check_manual(chat)?;
        let info = self.info(chat)?;
        let thread = self
            .thread(chat)?
            .and_then(|s| TerminalChat::new(chat, info.provider, &s))
            .ok_or_else(|| invalid("Choose an existing native CLI thread"))?;
        thread.verify(self, &info.cwd)?;
        let pending: bool = tx
            .query_row(
                "SELECT EXISTS(
            SELECT 1 FROM turns WHERE chat=?1 AND state IN ('queued','running')
            UNION ALL SELECT 1 FROM chat_prompts WHERE chat=?1
            UNION ALL SELECT 1 FROM bot_threads WHERE chat=?1
            UNION ALL SELECT 1 FROM bot_work WHERE chat=?1
        )",
                [chat.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if pending {
            return Err(invalid(
                "Choose an idle, unmanaged chat without pending prompts",
            ));
        }
        let last_turn = tx
            .query_row(
                "SELECT max(number) FROM turns WHERE chat=?1",
                [chat.to_string()],
                |r| r.get::<_, Option<u64>>(0),
            )
            .map_err(db_err)?
            .ok_or_else(|| invalid("The saved thread has no turns"))?;
        if info.cwd.to_str().is_none() || !info.cwd.is_dir() {
            return Err(invalid("Choose an available workspace"));
        }
        let argv = thread
            .command()
            .into_iter()
            .map(|arg| {
                arg.into_string()
                    .map_err(|_| invalid("Invalid provider argument"))
            })
            .collect::<io::Result<_>>()?;
        tx.commit().map_err(db_err)?;
        Ok(Resume {
            agent: info.provider,
            session_id: thread.thread(),
            file_path: format!("ruca-session://chat/{chat}"),
            cwd: info.cwd,
            argv,
            use_real_codex_home: info.provider == Provider::Codex,
            execution_host_id: "local",
            last_turn,
        })
    }

    fn import_review(&self, tx: &Transaction<'_>, chat: Uuid) -> io::Result<(Removal, Vec<i64>)> {
        let info = self.info(chat)?;
        let archive = info.imported.as_ref().ok_or_else(changed)?;
        let key = chat.to_string();
        let unrelated:bool=tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM chats WHERE id=?1 AND thread IS NOT NULL
                UNION ALL SELECT 1 FROM chat_attachments WHERE chat=?1
                UNION ALL SELECT 1 FROM chat_prompts WHERE chat=?1
                UNION ALL SELECT 1 FROM chat_options WHERE chat=?1
                UNION ALL SELECT 1 FROM chat_provider_accounts WHERE chat=?1
                UNION ALL SELECT 1 FROM bot_threads WHERE chat=?1
                UNION ALL SELECT 1 FROM bot_work WHERE chat=?1
                UNION ALL SELECT 1 FROM bot_group_chats WHERE chat=?1
                UNION ALL SELECT 1 FROM run_workers WHERE chat=?1
                UNION ALL SELECT 1 FROM turns WHERE chat=?1 AND (state!='imported' OR image_ids!='[]'))",
            [&key],|row|row.get(0)).map_err(db_err)?;
        if unrelated || info.account.is_some() {
            return Err(changed());
        }
        let mut hash = Context::new(&SHA256);
        hash.update(&serde_json::to_vec(&info)?);
        let mut stmt=tx.prepare(
            "SELECT number,session,created,prompt,answer FROM turns WHERE chat=? ORDER BY number"
        ).map_err(db_err)?;
        let mut rows = stmt.query([&key]).map_err(db_err)?;
        let mut numbers = Vec::new();
        while let Some(row) = rows.next().map_err(db_err)? {
            let id: i64 = row.get(0).map_err(db_err)?;
            let session: String = row.get(1).map_err(db_err)?;
            let created: u64 = row.get(2).map_err(db_err)?;
            hash.update(&serde_json::to_vec(&(id, session, created))?);
            for i in [3, 4] {
                let data = row
                    .get_ref(i)
                    .map_err(db_err)?
                    .as_str()
                    .map_err(|_| changed())?
                    .as_bytes();
                hash.update(&(data.len() as u64).to_le_bytes());
                hash.update(data);
            }
            numbers.push(id);
        }
        if numbers.is_empty() {
            return Err(changed());
        }
        let summary = Removal {
            chat,
            agent: info.provider,
            file_path: format!("ruca-session://chat/{chat}"),
            session_id: archive
                .provider_session_id
                .as_ref()
                .unwrap_or(&archive.session_id)
                .clone(),
            turns: numbers.len(),
            version: hex::encode(hash.finish().as_ref()),
        };
        Ok((summary, numbers))
    }

    pub fn review_import_removal(&self, chat: Uuid) -> io::Result<Removal> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let (summary, _) = self.import_review(&tx, chat)?;
        tx.commit().map_err(db_err)?;
        Ok(summary)
    }

    /// Removes only the stored import, its provenance and derived FTS rows.
    /// A replay can never target a subsequently imported copy of the same source.
    pub fn remove_import(&self, chat: Uuid, version: &str) -> io::Result<bool> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS retired_imports(chat TEXT PRIMARY KEY,version TEXT NOT NULL)").map_err(db_err)?;
        let key = chat.to_string();
        if tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM retired_imports WHERE chat=? AND version=?)",
                params![key, version],
                |r| r.get::<_, bool>(0),
            )
            .map_err(db_err)?
        {
            return Ok(false);
        }
        let (review, numbers) = self.import_review(&tx, chat)?;
        if review.version != version {
            return Err(changed());
        }
        let indexed = index_exists(&tx)?;
        if indexed {
            tx.execute("DELETE FROM chat_search_fts WHERE rowid IN (SELECT number FROM turns WHERE chat=?)",[&key]).map_err(db_err)?;
        }
        if tx
            .execute(
                "DELETE FROM turns WHERE chat=? AND state='imported'",
                [&key],
            )
            .map_err(db_err)?
            != numbers.len()
        {
            return Err(changed());
        }
        if indexed {
            // The ordinary delete trigger enqueued these same IDs. Clear them
            // inside this transaction before a later insert can reuse a rowid.
            tx.execute(
                "DELETE FROM chat_search_dirty WHERE turn IN (SELECT value FROM json_each(?))",
                [serde_json::to_string(&numbers)?],
            )
            .map_err(db_err)?;
            search_control::changed(&tx, None)?;
        }
        tx.execute("DELETE FROM chat_import_lineage WHERE chat=?", [&key])
            .map_err(db_err)?;
        if tx
            .execute("DELETE FROM chat_imports WHERE chat=?", [&key])
            .map_err(db_err)?
            != 1
            || tx
                .execute("DELETE FROM chats WHERE id=?", [&key])
                .map_err(db_err)?
                != 1
        {
            return Err(changed());
        }
        tx.execute(
            "INSERT INTO retired_imports(chat,version) VALUES(?,?)",
            params![key, version],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(true)
    }
}
