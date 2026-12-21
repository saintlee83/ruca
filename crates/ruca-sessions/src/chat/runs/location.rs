//! Locate a worker or inspect its launch instructions without submitting any work.
use super::{Runs, Uuid, Worker, db_err, invalid, io, params};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

impl Runs<'_> {
    /// Take the dispatch metadata, task inputs and original turn from one
    /// snapshot. A later edit to the bot template cannot rewrite the brief.
    /// Reading as an owner or paired operator does not acknowledge delivery
    /// to a worker, which already received its prompt at dispatch.
    pub fn dispatch_snapshot(&self, run: Uuid, dispatch: Uuid) -> io::Result<(Worker, Value)> {
        self.reconcile_worker(run, dispatch)?;
        let tx = self.db().unchecked_transaction().map_err(db_err)?;
        let plan = self.show(run)?;
        let worker = self.read_worker(&tx, run, dispatch)?;
        let task = &worker.task;
        let mut preamble = format!(
            "Run {run}\nObjective: {}\nCoordinator: run:{run}\nWorker: dispatch:{dispatch}\nSaved task: {}",
            plan.objective, task.saved
        );
        if let Some(parent) = &task.parent {
            preamble.push_str(&format!("\nParent task: {parent}"));
        }
        if !task.requires.is_empty() {
            preamble.push_str(&format!("\nPrerequisites: {}", task.requires.join(", ")));
        }
        preamble.push_str("\n\n");
        preamble.push_str(&worker.prompt);
        let brief = json!({
            "dispatchId":dispatch,"taskId":dispatch,"runId":run,"fetchedAt":null,
            "sessionId":worker.session,"chatId":task.chat,"turn":task.turn,
            "botId":task.bot,"parentTaskId":task.parent,"requires":task.requires,
            "saved":task.saved,"preamble":preamble,
        });
        Ok((worker, brief))
    }

    /// Resolve a local structured party only in the selected run. A released
    /// worker retains its history but no longer owns a live destination.
    pub fn party_location(&self, run: Uuid, address: &str) -> io::Result<Value> {
        let bad = || invalid("Specify dispatch:TASK, chat:CHAT or session:SESSION");
        let (kind, key) = address.split_once(':').ok_or_else(bad)?;
        let id = key.parse::<Uuid>().map_err(|_| bad())?;
        let column = match kind {
            "dispatch" => "task",
            "chat" => "chat",
            "session" => "session",
            _ => return Err(bad()),
        };
        let find = || -> io::Result<(String, String, String, String)> {
            self.db()
                .query_row(
                    &format!(
                        "SELECT task,session,chat,state FROM run_bound_workers
                   WHERE workspace=? AND run=? AND {column}=?"
                    ),
                    params![self.workspace, run.to_string(), id.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()
                .map_err(db_err)?
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
        };
        let (task, session, chat, _) = find()?;
        self.reconcile_worker(run, task.parse().map_err(io::Error::other)?)?;
        let (current, launch, conversation, state) = find()?;
        if task != current || session != launch || chat != conversation {
            return Err(io::ErrorKind::NotFound.into());
        }
        if !matches!(state.as_str(), "active" | "user_requested") {
            return Ok(json!({"location":null,"lost":"chat"}));
        }
        Ok(
            json!({"location":{"kind":"chat","sessionId":chat,"dispatchId":task,"workerSessionId":session}}),
        )
    }
}
