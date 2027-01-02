//! End one provider interaction or start the next turn with fresh context.
//! Conversation history, attachments and account selection remain intact.
use super::{
    Chats, OptionalExtension, Transaction, TransactionBehavior, Uuid, db_err, invalid, io, params,
};
use crate::{
    State,
    chat::{context_usage, rewind},
};
use ring::digest::{SHA256, digest};
use serde::Serialize;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    pub last_turn: Option<u64>,
    pub last_clear: Option<u64>,
    pub can_clear: bool,
    pub version: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cleared {
    pub after_turn: u64,
    pub replayed: bool,
}

fn changed() -> io::Error {
    invalid("Review an idle native chat without a pending queue or attached CLI")
}

impl Chats {
    pub(in crate::chat) fn independent_chat(&self, id: Uuid) -> io::Result<bool> {
        self.db
            .query_row(
                "SELECT NOT EXISTS(
          SELECT 1 FROM chat_imports WHERE chat=?1
          UNION ALL SELECT 1 FROM bot_work WHERE chat=?1
          UNION ALL SELECT 1 FROM bot_threads WHERE chat=?1
          UNION ALL SELECT 1 FROM bot_group_chats WHERE chat=?1
          UNION ALL SELECT 1 FROM run_workers WHERE chat=?1)",
                [id.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)
    }

    /// Whether the chat goes on in a terminal that Continue in CLI opened in `cwd`.
    pub fn linked_cli(&self, id: Uuid, cwd: &std::path::Path) -> io::Result<bool> {
        for row in self.store.placed()? {
            if row.cwd != cwd || !matches!(row.state, State::Starting | State::Running) {
                continue;
            }
            let session = self.store.open(row.id)?;
            // A starting terminal already records its link, before it is
            // ready for input. Do not require the ready flag to protect it.
            let linked:bool=session.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='terminal_chat')",
                [],|r|r.get(0)).map_err(db_err)?;
            if linked
                && session
                    .db
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM terminal_chat WHERE chat=?1)",
                        [id.to_string()],
                        |r| r.get::<_, bool>(0),
                    )
                    .map_err(db_err)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(in crate::chat) fn context_in_snapshot(&self, id: Uuid) -> io::Result<Context> {
        let owner = self.info(id)?;
        let key = id.to_string();
        let boundary = if super::super::bots::inbox::has(&self.db, "chat_context_clears")? {
            self.db
                .query_row(
                    "SELECT max(after_turn) FROM chat_context_clears WHERE chat=?",
                    [&key],
                    |r| r.get::<_, Option<u64>>(0),
                )
                .map_err(db_err)?
        } else {
            None
        };
        let latest: Option<(u64, String, String)> = self
            .db
            .query_row(
                "SELECT number,session,state FROM turns WHERE chat=? ORDER BY number DESC LIMIT 1",
                [&key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_err)?;
        let mut result = Context {
            last_turn: latest.as_ref().map(|row| row.0),
            last_clear: boundary,
            can_clear: false,
            version: None,
        };
        let Some(row) = latest else {
            return Ok(result);
        };
        let (thread, fork) = match (self.thread(id)?, self.pending_fork(id)?) {
            (Some(thread), _) => (thread, None),
            (None, Some((thread, message))) => (thread, Some(message)),
            (None, None) => return Ok(result),
        };
        // A Gemini chat that went back waits without any session.
        let waits = fork.is_some() && thread.is_empty();
        if !self.independent_chat(id)? || !(waits || owner.provider.valid_session(&thread))
            || thread.parse::<Uuid>().is_ok_and(|s|s.is_nil())
            || owner.account.as_ref().is_some_and(|a|!a.active)
            || self.db.query_row("SELECT EXISTS(SELECT 1 FROM turns WHERE chat=?1 AND state IN ('queued','running')
                UNION ALL SELECT 1 FROM chat_prompts WHERE chat=?1)",[key],|r|r.get::<_,bool>(0)).map_err(db_err)?
            || self.linked_cli(id,&owner.cwd)?
        {return Ok(result);}
        result.version = Some(hex::encode(
            digest(
                &SHA256,
                &serde_json::to_vec(&(owner, row, thread, fork, boundary))?,
            )
            .as_ref(),
        ));
        result.can_clear = true;
        Ok(result)
    }

    pub fn chat_context(&self, id: Uuid) -> io::Result<Context> {
        self.reconcile(id)?;
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let context = self.context_in_snapshot(id)?;
        tx.commit().map_err(db_err)?;
        Ok(context)
    }

    pub fn clear_chat_context(
        &self,
        id: Uuid,
        version: &str,
        request: Uuid,
    ) -> io::Result<Cleared> {
        if request.is_nil() {
            return Err(changed());
        }
        self.reconcile(id)?;
        self.store.with_starts_paused(||{
            let tx=Transaction::new_unchecked(&self.db,TransactionBehavior::Immediate).map_err(db_err)?;
            tx.execute_batch("CREATE TABLE IF NOT EXISTS chat_context_clears(
                request TEXT PRIMARY KEY,chat TEXT NOT NULL,version TEXT NOT NULL,after_turn INTEGER NOT NULL,
                UNIQUE(chat,after_turn));").map_err(db_err)?;
            let key=id.to_string();
            let prior:Option<(String,String,u64)>=tx.query_row(
                "SELECT chat,version,after_turn FROM chat_context_clears WHERE request=?",
                [request.to_string()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(db_err)?;
            if let Some((chat,old,after_turn))=prior {
                if chat!=key || old!=version {return Err(changed());}
                return Ok(Cleared{after_turn,replayed:true});
            }
            let current=self.context_in_snapshot(id)?;
            if current.version.as_deref()!=Some(version) {return Err(changed());}
            let after_turn=current.last_turn.ok_or_else(changed)?;
            tx.execute("INSERT INTO chat_context_clears(request,chat,version,after_turn) VALUES(?,?,?,?)",
                params![request.to_string(),&key,version,after_turn]).map_err(db_err)?;
            if tx.execute("UPDATE chats SET thread=NULL WHERE id=? AND thread IS NOT NULL",[&key]).map_err(db_err)?
                +tx.execute("DELETE FROM chat_rewinds WHERE chat=?",[&key]).map_err(db_err)?==0{
                return Err(changed());
            }
            tx.execute("UPDATE chat_async_questions SET state='retired',questions='[]'
                WHERE chat=? AND state!='retired'",[&key]).map_err(db_err)?;
            context_usage::forget(&tx,&key)?;
            rewind::end(&tx,&key)?;
            tx.commit().map_err(db_err)?;
            Ok(Cleared{after_turn,replayed:false})
        })
    }

    /// Stop just the selected structured worker. A later turn has a new
    /// number and provider worker. A bot is owned by its task or group.
    pub fn close_chat_turn(&self, id: Uuid, observed: u64) -> io::Result<bool> {
        if !self.independent_chat(id)? {
            return Err(invalid("Close this worker through its owner"));
        }
        self.reconcile(id)?;
        let (number, state): (u64, String) = self
            .db
            .query_row(
                "SELECT number,state FROM turns WHERE chat=? ORDER BY number DESC LIMIT 1",
                [id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| invalid("Select a conversation turn"))?;
        if observed != number {
            return Err(invalid("The latest turn changed"));
        }
        if !matches!(state.as_str(), "queued" | "running") {
            return Ok(false);
        }
        let stopped = self.stop_owned_turns(&[number], "Conversation closed by owner")?;
        self.reconcile(id)?;
        Ok(stopped != 0)
    }
}
