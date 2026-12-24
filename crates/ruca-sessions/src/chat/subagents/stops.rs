//! Single subagents of a running turn that the user asks to stop. Only Claude has a request for
//! it, and only a turn whose input is still open takes one, as it takes steered messages. How the
//! subagent ended is told by Claude's stream: it reports success for whatever it is asked to stop.
use super::{
    super::{Chats, Connection, Uuid, db_err, params},
    State, find,
};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior};
use serde_json::{Value, json};
use std::{collections::HashMap, io};

const REQUEST: &str = "stop-subagent-";

/// `chat_subagent_stops`: what was asked in a running turn, by the call that started the subagent;
/// `sent` once its worker began to write it, and why Claude `refused`.
pub(in crate::chat) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_subagent_stops(
            session TEXT NOT NULL,call TEXT NOT NULL,sent INTEGER NOT NULL DEFAULT 0,refused TEXT,
            PRIMARY KEY(session,call));
         CREATE TRIGGER IF NOT EXISTS end_chat_subagent_stops AFTER UPDATE OF state ON turns
            WHEN NEW.state NOT IN ('queued','running')
         BEGIN
            DELETE FROM chat_subagent_stops WHERE session=NEW.session;
         END;",
    )
    .map_err(db_err)
}

/// A running turn whose subagents can be stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stops {
    pub session: Uuid,
    /// Those asked for, by the id of the subagent's step, and why Claude did not do it.
    pub asked: HashMap<String, Option<String>>,
}

/// Whether the frame answers a request to stop a subagent.
pub(in crate::chat) fn answers(frame: &Value) -> bool {
    let id = frame["response"]["request_id"].as_str();
    id.is_some_and(|id| id.starts_with(REQUEST))
}

/// Whether Claude lists a subagent among what runs in the background.
pub(in crate::chat) fn behind(frame: &Value) -> bool {
    let tasks = frame["tasks"].as_array();
    tasks.is_some_and(|tasks| tasks.iter().any(|task| task["task_type"] == "local_agent"))
}

fn immediate(db: &Connection) -> io::Result<Transaction<'_>> {
    Transaction::new_unchecked(db, TransactionBehavior::Immediate).map_err(db_err)
}

/// Claude's id for the subagent the call started, while it works in the running turn.
fn working(db: &Connection, session: Uuid, call: &str) -> io::Result<Option<String>> {
    let steps: Option<String> = db
        .query_row(
            "SELECT steps FROM turns WHERE session=? AND state='running'",
            [session.to_string()],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;
    let mut steps = steps.map_or(Ok(vec![]), |steps| serde_json::from_str(&steps))?;
    let agent = find(&mut steps, call, 0).and_then(|(step, _)| step.agent.take());
    Ok(agent
        .filter(|agent| agent.state == State::Working)
        .and_then(|agent| agent.thread))
}

impl Chats {
    /// The turn whose subagents can be stopped now, and what was asked of it.
    pub fn subagent_stops(&self, chat: Uuid) -> io::Result<Option<Stops>> {
        let session: Option<String> = self
            .db
            .query_row(
                "SELECT t.session FROM turns t JOIN chat_steer_turns s ON s.session=t.session
                    JOIN chats c ON c.id=t.chat
                 WHERE t.chat=? AND t.state='running' AND c.provider='claude'",
                [chat.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let Some(session) = session else {
            return Ok(None);
        };
        let mut query = self
            .db
            .prepare_cached("SELECT call,refused FROM chat_subagent_stops WHERE session=?")
            .map_err(db_err)?;
        let asked = query
            .query_map([&session], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_err)?;
        let session = session.parse().map_err(io::Error::other)?;
        Ok(Some(Stops { session, asked }))
    }

    /// Asks to stop the subagent that `call` started in the turn `session`. False when nothing is
    /// asked: it or the turn has ended, the turn takes no requests, or one already waits.
    pub fn stop_subagent(&self, chat: Uuid, session: Uuid, call: &str) -> io::Result<bool> {
        let tx = immediate(&self.db)?;
        let open = self.subagent_stops(chat)?;
        if open.is_none_or(|open| open.session != session) || working(&tx, session, call)?.is_none()
        {
            return Ok(false);
        }
        let asked = tx
            .execute(
                "INSERT INTO chat_subagent_stops(session,call) VALUES(?,?)
                 ON CONFLICT(session,call) DO UPDATE SET sent=0,refused=NULL
                 WHERE refused IS NOT NULL",
                params![session.to_string(), call],
            )
            .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(asked == 1)
    }

    /// The next request to write to Claude, given out once. One for a subagent that has ended by
    /// now is dropped.
    pub(in crate::chat) fn take_subagent_stop(&self, session: Uuid) -> io::Result<Option<Value>> {
        // The worker asks often, and an update locks the profile even when it changes nothing.
        let call: Option<String> = self
            .db
            .prepare_cached("SELECT call FROM chat_subagent_stops WHERE session=? AND NOT sent")
            .and_then(|mut query| {
                query
                    .query_row([session.to_string()], |r| r.get(0))
                    .optional()
            })
            .map_err(db_err)?;
        let Some(call) = call else {
            return Ok(None);
        };
        let tx = immediate(&self.db)?;
        let task = working(&tx, session, &call)?;
        let sql = if task.is_some() {
            "UPDATE chat_subagent_stops SET sent=1 WHERE session=? AND call=?"
        } else {
            "DELETE FROM chat_subagent_stops WHERE session=? AND call=?"
        };
        tx.execute(sql, params![session.to_string(), call])
            .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(task.map(|task| {
            json!({"type":"control_request","request_id":format!("{REQUEST}{call}"),
                "request":{"subtype":"stop_task","task_id":task}})
        }))
    }

    /// Keeps why a subagent still works after Claude's answer. It tells of the end of one before
    /// it answers the request.
    pub(in crate::chat) fn subagent_stop_answered(
        &self,
        session: Uuid,
        response: &Value,
    ) -> io::Result<()> {
        let id = response["request_id"].as_str().unwrap_or("");
        let call = id.strip_prefix(REQUEST).unwrap_or("");
        let tx = immediate(&self.db)?;
        if working(&tx, session, call)?.is_none() {
            return Ok(());
        }
        let said = response["error"].as_str().unwrap_or("").trim();
        let why = if said.is_empty() {
            "Claude did not stop this subagent. Try again, or stop the turn.".to_owned()
        } else {
            let said: String = said.chars().take(500).collect();
            format!(
                "Claude did not stop this subagent. Try again, or stop the turn. Claude said: {said}"
            )
        };
        tx.execute(
            "UPDATE chat_subagent_stops SET refused=? WHERE session=? AND call=? AND sent",
            params![why, session.to_string(), call],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)
    }
}
