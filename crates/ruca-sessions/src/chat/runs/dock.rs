//! A settled worker may only be acknowledged using the exact state returned
//! for its original task and turn. No provider text enters the dock.
use super::{Runs, Task, Uuid, db_err, invalid, io, params};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

fn settlement(task: &Task) -> Option<String> {
    let state = task.worker_state.as_deref()?;
    if matches!(state, "queued" | "running") {
        return None;
    }
    Some(format!("{}:{}:{}", task.id, task.turn?, state))
}

impl Runs<'_> {
    /// Resolve an original worker session to its conversation only in this workspace.
    pub fn session_address(&self, session: Uuid) -> io::Result<Uuid> {
        let id: String = self
            .db()
            .query_row(
                "SELECT w.chat FROM turns t JOIN run_workers w ON w.turn=t.number AND w.chat=t.chat
             JOIN run_tasks k ON k.id=w.task JOIN local_runs r ON r.id=k.run
             WHERE t.session=? AND r.workspace=?",
                params![session.to_string(), self.workspace],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?
            .ok_or(io::ErrorKind::NotFound)?;
        id.parse().map_err(io::Error::other)
    }

    pub fn worker_dock(&self, run: Uuid, before: Option<u64>, limit: u16) -> io::Result<Value> {
        self.show(run)?;
        self.reconcile_run(run)?;
        let tx = self.db().unchecked_transaction().map_err(db_err)?;
        let run_row = self.show(run)?;
        let has_acks:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='worker_acknowledgements')",[],|r|r.get(0)).map_err(db_err)?;
        super::page(limit)?;
        let sql = format!(
            "{} WHERE k.run=?1 AND r.workspace=?2 AND (?3 IS NULL OR k.seq<?3)
            AND w.turn IS NOT NULL ORDER BY k.seq DESC LIMIT ?4",
            super::TASK
        );
        let mut q = tx.prepare(&sql).map_err(db_err)?;
        let mut tasks = q
            .query_map(
                params![run.to_string(), self.workspace, before, limit + 1],
                super::task_row,
            )
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?;
        let next = if tasks.len() > usize::from(limit) {
            tasks.pop();
            tasks.last().map(|t| t.sequence)
        } else {
            None
        };
        let mut rows = Vec::new();
        for task in tasks {
            let settlement = settlement(&task);
            let seen = if has_acks && settlement.is_some() {
                tx.query_row(
                    "SELECT 1 FROM worker_acknowledgements WHERE task=?1 AND settlement=?2",
                    params![task.id, settlement],
                    |_| Ok(()),
                )
                .optional()
                .map_err(db_err)?
                .is_some()
            } else {
                false
            };
            let state = match task.worker_state.as_deref() {
                Some("queued") => "starting",
                Some("running") => "running",
                Some("completed" | "canceled") => "idle",
                Some("failed") => "failed",
                _ => "unexpected",
            };
            rows.push(
                json!({"kind":"worker","id":task.id,"dispatchId":task.id,"bot":task.bot,
                "turn":task.turn,"name":task.saved,"state":state,"workerState":task.worker_state,
                "settlement":settlement,"acknowledged":seen}),
            );
        }
        Ok(json!({"run":run_row,"rows":rows,"nextBefore":next}))
    }
    pub fn acknowledge_worker(
        &self,
        run: Uuid,
        task: Uuid,
        observed: &str,
        acknowledged: bool,
    ) -> io::Result<()> {
        let tx = self.write()?;
        let row = self.read_task(run, task)?;
        if settlement(&row).as_deref() != Some(observed) {
            return Err(invalid("The observed worker outcome changed"));
        }
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS worker_acknowledgements(
            task TEXT PRIMARY KEY,settlement TEXT NOT NULL)",
        )
        .map_err(db_err)?;
        if acknowledged {
            tx.execute(
                "INSERT INTO worker_acknowledgements(task,settlement) VALUES(?,?)
                ON CONFLICT(task) DO UPDATE SET settlement=excluded.settlement",
                params![row.id, observed],
            )
            .map_err(db_err)?;
        } else {
            tx.execute(
                "DELETE FROM worker_acknowledgements WHERE task=? AND settlement=?",
                params![row.id, observed],
            )
            .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)
    }
}
