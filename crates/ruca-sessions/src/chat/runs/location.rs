//! Locate a worker or inspect its launch instructions without submitting any work.
use super::{Runs, Task, Uuid, Worker, db_err, invalid, io, params};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

fn selector(address: &str) -> io::Result<(&'static str, Uuid)> {
    let bad = || invalid("Specify dispatch:TASK, chat:CHAT or session:SESSION");
    let (kind, key) = address.split_once(':').ok_or_else(bad)?;
    let id = key.parse::<Uuid>().map_err(|_| bad())?;
    let column = match kind {
        "dispatch" => "task",
        "chat" => "chat",
        "session" => "session",
        _ => return Err(bad()),
    };
    Ok((column, id))
}

impl Runs<'_> {
    /// Take the dispatch metadata, task inputs and original turn from one
    /// snapshot. A later edit to the bot template cannot rewrite the brief.
    /// Reading as an owner or paired operator does not acknowledge delivery
    /// to a worker, which already received its prompt at dispatch.
    pub fn dispatch_snapshot(&self, run: Uuid, dispatch: Uuid) -> io::Result<(Worker, Value)> {
        self.reconcile_worker(run, dispatch)?;
        self.recorded_dispatch(run, dispatch)
    }

    /// Opening a chat reads the worker journal without running lifecycle maintenance.
    pub fn recorded_dispatch(&self, run: Uuid, dispatch: Uuid) -> io::Result<(Worker, Value)> {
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
        let (column, id) = selector(address)?;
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

    /// Read the destination from one snapshot of the original dispatch.
    /// Looking at a worker neither acknowledges it nor extends its lifetime.
    pub fn open_party(&self, run: Uuid, address: &str) -> io::Result<Option<Task>> {
        let (column, id) = selector(address)?;
        let tx = self.db().unchecked_transaction().map_err(db_err)?;
        let (task, active): (String, bool) = tx
            .query_row(
                &format!(
                    "SELECT task, state IN ('active','user_requested')
                         AND (deadline IS NULL OR kept=1 OR deadline>?4)
                     FROM run_bound_workers WHERE workspace=?1 AND run=?2 AND {column}=?3"
                ),
                params![
                    self.workspace,
                    run.to_string(),
                    id.to_string(),
                    crate::now()
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        if !active {
            return Ok(None);
        }
        self.read_task(run, task.parse().map_err(io::Error::other)?)
            .map(Some)
    }
}
