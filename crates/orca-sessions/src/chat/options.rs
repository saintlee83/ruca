use super::{Chats, Connection, OptionalExtension, Provider, Uuid, db_err, invalid, params};
use rusqlite::TransactionBehavior;
use serde::Serialize;
use std::io;

#[derive(Default, Serialize)]
pub struct Options {
    pub model: Option<String>,
    pub goal: Option<String>,
}
pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_options(chat TEXT PRIMARY KEY,model TEXT,goal TEXT)",
    )
    .map_err(db_err)
}
fn read(db: &Connection, chat: Uuid) -> io::Result<Options> {
    Ok(db
        .query_row(
            "SELECT model,goal FROM chat_options WHERE chat=?",
            [chat.to_string()],
            |r| {
                Ok(Options {
                    model: r.get(0)?,
                    goal: r.get(1)?,
                })
            },
        )
        .optional()
        .map_err(db_err)?
        .unwrap_or_default())
}
impl Chats {
    pub(super) fn stored_options(&self, id: Uuid) -> io::Result<Options> {
        read(&self.db, id)
    }
    pub fn options(
        &self,
        id: Uuid,
        model: Option<Option<String>>,
        goal: Option<Option<String>>,
    ) -> io::Result<Options> {
        let info = self.info(id)?;
        if model.is_none() && goal.is_none() {
            return read(&self.db, id);
        }
        self.check_manual(id)?;
        if info.imported.is_some() {
            return Err(invalid("Imported conversations are read-only"));
        }
        if let Some(Some(m)) = &model
            && (!matches!(info.provider, Provider::Codex | Provider::Claude)
                || m.is_empty()
                || m.starts_with('-')
                || m.len() > 160
                || !m
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".:_/@-".contains(&b)))
        {
            return Err(invalid(
                "Choose a Codex or Claude model identifier of 1 to 160 characters",
            ));
        }
        if let Some(Some(g)) = &goal
            && (g.trim().is_empty() || g.len() > 8192 || g.contains('\0'))
        {
            return Err(invalid("Choose a goal of 1 to 8192 bytes"));
        }
        self.reconcile(id)?;
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let busy: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM turns WHERE chat=? AND state IN ('queued','running'))",
                [id.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if busy {
            return Err(invalid(
                "Wait for the current turn before changing its settings",
            ));
        }
        let mut result = read(&tx, id)?;
        if let Some(m) = model {
            result.model = m;
        }
        if let Some(g) = goal {
            result.goal = g;
        }
        tx.execute("INSERT INTO chat_options(chat,model,goal) VALUES(?1,?2,?3) ON CONFLICT(chat) DO UPDATE SET model=excluded.model,goal=excluded.goal",
            params![id.to_string(),result.model,result.goal]).map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(result)
    }
}
