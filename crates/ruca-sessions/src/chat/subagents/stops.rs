//! Single subagents and background commands of a running turn that the user asks to stop. Claude
//! has one request for both, and only a turn whose input is still open takes it, as it takes
//! steered messages. So does Codex's app-server, for subagents, and OpenCode 1's server while the
//! turn runs. How the subagent or the command ended is told by the agent's stream: Claude reports
//! success for whatever it is asked to stop.
//!
//! The table and the request keep the name they had when only subagents could be stopped.
use super::{
    super::{Chats, Connection, Provider, Uuid, db_err, params},
    find,
};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior};
use serde_json::{Value, json};
use std::{collections::HashMap, io};

const REQUEST: &str = "stop-subagent-";

/// `chat_subagent_stops`: what was asked in a running turn, by the call that started the subagent
/// or the command;
/// `sent` once its worker began to write it, and why the agent `refused`.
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

/// A running turn whose subagents and background commands can be stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stops {
    pub session: Uuid,
    /// Those asked for, by the id of the step that started it, and why the agent did not do it.
    pub asked: HashMap<String, Option<String>>,
}

/// Whether this is the id of a request to stop one of them.
pub(in crate::chat) fn answers(id: &Value) -> bool {
    id.as_str().is_some_and(|id| id.starts_with(REQUEST))
}

/// Claude's request.
pub(in crate::chat) fn request(id: &str, task: &str) -> Value {
    json!({"type":"control_request","request_id":id,
        "request":{"subtype":"stop_task","task_id":task}})
}

/// The subagents, commands and workflows Claude lists among what runs in the background.
pub(in crate::chat) fn behind(frame: &Value) -> Vec<String> {
    let tasks = frame["tasks"].as_array().into_iter().flatten();
    tasks
        .filter(|task| {
            ["local_agent", "local_bash", "local_workflow"]
                .iter()
                .any(|kind| task["task_type"] == *kind)
        })
        .filter_map(|task| task["task_id"].as_str().map(str::to_owned))
        .collect()
}

/// The monitor a tool result says has started. Claude lists it like any other command.
pub(in crate::chat) fn monitor(frame: &Value) -> Option<String> {
    let result = &frame["tool_use_result"];
    let task = result["taskId"].as_str();
    task.filter(|_| result["timeoutMs"].is_u64())
        .map(str::to_owned)
}

fn immediate(db: &Connection) -> io::Result<Transaction<'_>> {
    Transaction::new_unchecked(db, TransactionBehavior::Immediate).map_err(db_err)
}

/// The agent's id for what the call started, while that works in the running turn.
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
    let found = find(&mut steps, call, 0);
    Ok(found.and_then(|(step, _)| step.task().map(str::to_owned)))
}

impl Chats {
    /// The turn in which something can be stopped now, and what was asked of it.
    pub fn subagent_stops(&self, chat: Uuid) -> io::Result<Option<Stops>> {
        let session: Option<String> = self
            .db
            .query_row(
                "SELECT t.session FROM turns t JOIN chats c ON c.id=t.chat
                 WHERE t.chat=? AND t.state='running' AND CASE c.provider
                    WHEN 'opencode' THEN t.session IN (SELECT session FROM chat_ask_turns)
                    ELSE t.session IN (SELECT session FROM chat_steer_turns) END",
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

    /// Asks to stop the subagent or the command that `call` started in the turn `session`. False when nothing is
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

    /// The next request to write to the agent, its id and what to stop, given out once. One for
    /// what has ended by now is dropped.
    pub(in crate::chat) fn take_subagent_stop(
        &self,
        session: Uuid,
    ) -> io::Result<Option<(String, String)>> {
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
        Ok(task.map(|task| (format!("{REQUEST}{call}"), task)))
    }

    /// Keeps why it still works after the agent's answer. Claude tells of an end before it answers
    /// the request.
    pub(in crate::chat) fn subagent_stop_answered(
        &self,
        session: Uuid,
        provider: Provider,
        response: &Value,
    ) -> io::Result<()> {
        let id = response["request_id"].as_str().unwrap_or("");
        let call = id.strip_prefix(REQUEST).unwrap_or("");
        let tx = immediate(&self.db)?;
        if working(&tx, session, call)?.is_none() {
            return Ok(());
        }
        let said = response["error"].as_str().unwrap_or("").trim();
        let agent = match provider {
            Provider::Codex => "Codex",
            Provider::OpenCode => "OpenCode",
            _ => "Claude",
        };
        let mut why = format!("{agent} did not stop it. Try again, or stop the turn.");
        if !said.is_empty() {
            let said: String = said.chars().take(500).collect();
            why = format!("{why} {agent} said: {said}");
        }
        tx.execute(
            "UPDATE chat_subagent_stops SET refused=? WHERE session=? AND call=? AND sent",
            params![why, session.to_string(), call],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)
    }
}
