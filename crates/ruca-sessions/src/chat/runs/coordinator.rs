//! Dependency-ordered admission of a fixed, owner-reviewed set of saved tasks.
//! Worker reservations, the concurrency check and their input bindings share
//! one SQLite write transaction, including when two hosts resume the same run.
use super::{
    Chats, Connection, OptionalExtension, Path, Provider, Runs, Task, Uuid, db_err, invalid, io,
    now, params,
};
use crate::{
    chat::{Conversation, bots::inbox::has, options::Options},
    control,
};
use ring::digest::{SHA256, digest};
use serde::Serialize;
use serde_json::{Value, json};
use std::time::Duration;

mod review;

pub use review::Review;

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub run_id: Uuid,
    pub status: String,
    pub max_concurrent: u8,
    pub poll_interval_ms: u64,
    pub updated_at_ms: u64,
    pub reason: Option<String>,
    #[serde(skip)]
    version: String,
    #[serde(skip)]
    driver: String,
}

impl Status {
    pub fn running(&self) -> bool {
        self.status == "running"
    }
    pub fn driven_by(&self, ticket: &Ticket) -> bool {
        self.running() && self.run_id == ticket.run && self.driver == ticket.driver.to_string()
    }
    fn matches(&self, version: &str, max: u8, ms: u64) -> bool {
        self.version == version && self.max_concurrent == max && self.poll_interval_ms == ms
    }
}

/// A driver may reconnect to this plan. All decisions are made from the
/// latest database snapshot and the original approved inputs.
#[derive(Clone)]
pub struct Ticket {
    run: Uuid,
    version: String,
    max: u8,
    ms: u64,
    driver: Uuid,
}

impl Ticket {
    pub fn new(run: Uuid, version: &str, max: u8, ms: u64) -> io::Result<Self> {
        if run.is_nil()
            || !(1..=8).contains(&max)
            || !(100..=5000).contains(&ms)
            || version.len() != 64
            || !version
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(invalid(
                "Use a reviewed plan with 1 to 8 workers and 100 to 5000 milliseconds between checks",
            ));
        }
        Ok(Self {
            run,
            version: version.to_owned(),
            max,
            ms,
            driver: Uuid::new_v4(),
        })
    }
    pub fn with_interval(&self, ms: u64) -> io::Result<Self> {
        if !(100..=5000).contains(&ms) {
            return Err(invalid("Check runs every 100 to 5000 milliseconds"));
        }
        Ok(Self { ms, ..self.clone() })
    }
    pub fn max_concurrent(&self) -> u8 {
        self.max
    }
    pub fn id(&self) -> Uuid {
        self.run
    }
    pub fn interval(&self) -> Duration {
        Duration::from_millis(self.ms)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Progress {
    Admitted(Uuid),
    Waiting,
    Finished,
}

pub(super) fn install(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS run_coordinators(
            run TEXT PRIMARY KEY, workspace BLOB NOT NULL, version TEXT NOT NULL,
            parallelism INTEGER NOT NULL, poll INTEGER NOT NULL, status TEXT NOT NULL,
            updated INTEGER NOT NULL, reason TEXT, driver TEXT NOT NULL);
        CREATE UNIQUE INDEX IF NOT EXISTS coordinator_active ON run_coordinators(workspace)
            WHERE status IN ('running','paused','stopping');
        CREATE TABLE IF NOT EXISTS run_coordinator_inputs(
            session TEXT PRIMARY KEY, run TEXT NOT NULL, fingerprint BLOB NOT NULL);
    ",
    )
    .map_err(db_err)
}

fn changed() -> io::Error {
    invalid(
        "The plan, its inputs or the coordinator settings differ from the approved ones. Restore them, or review the run again if it has not started. Otherwise stop it and create a new run",
    )
}

impl Runs<'_> {
    fn job(&self, run: Uuid) -> io::Result<Option<Status>> {
        if !has(self.db(), "run_coordinators")? {
            return Ok(None);
        }
        self.db()
            .query_row(
                "SELECT status,parallelism,poll,updated,reason,version,driver
              FROM run_coordinators WHERE run=? AND workspace=?",
                params![run.to_string(), self.workspace],
                |r| {
                    Ok(Status {
                        run_id: run,
                        status: r.get(0)?,
                        max_concurrent: r.get(1)?,
                        poll_interval_ms: r.get(2)?,
                        updated_at_ms: r.get(3)?,
                        reason: r.get(4)?,
                        version: r.get(5)?,
                        driver: r.get(6)?,
                    })
                },
            )
            .optional()
            .map_err(db_err)
    }

    pub fn coordinator_status(&self, run: Uuid) -> io::Result<Option<Status>> {
        self.show(run)?;
        self.job(run)
    }

    pub(super) fn require_manual_plan(&self, run: Uuid) -> io::Result<()> {
        if self.job(run)?.is_some() {
            return Err(invalid(
                "This task list is sealed for the approved coordinator",
            ));
        }
        Ok(())
    }

    pub(super) fn mark_coordinator_stop(&self, run: Uuid, state: &str) -> io::Result<()> {
        if self.job(run)?.is_some() {
            self.set_job(run, state, None)?;
        }
        Ok(())
    }

    fn set_job(&self, run: Uuid, state: &str, reason: Option<&str>) -> io::Result<()> {
        let n = self
            .db()
            .execute(
                "UPDATE run_coordinators SET status=?,updated=?,reason=?
            WHERE workspace=? AND run=?",
                params![state, now(), reason, self.workspace, run.to_string()],
            )
            .map_err(db_err)?;
        if n != 1 {
            return Err(changed());
        }
        Ok(())
    }

    pub fn begin_coordinator(&self, ticket: &Ticket, spec: &str) -> io::Result<Value> {
        let run = ticket.run;
        let tx = self.write()?;
        let plan = self.show(run)?;
        if spec != plan.objective {
            return Err(changed());
        }
        install(&tx)?;
        let existing = self.job(run)?;
        if let Some(ref job) = existing {
            if !job.matches(&ticket.version, ticket.max, ticket.ms) {
                return Err(changed());
            }
            if !matches!(job.status.as_str(), "running" | "paused") {
                return Ok(json!({"runId":run,"status":job.status,"replayed":true}));
            }
        }
        if plan.state != "active"
            || self.review_snapshot(run, ticket.max)?.version != ticket.version
        {
            return Err(changed());
        }
        let busy: Option<(String, String)> = tx
            .query_row(
                "SELECT run,status FROM run_coordinators WHERE workspace=? AND run!=?
             AND status IN ('running','paused','stopping')",
                params![self.workspace, run.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        if let Some((other, status)) = busy {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!(
                    "Run {other} is {status} in this workspace. Let it finish or stop it before coordinating another run"
                ),
            ));
        }
        if existing.is_none() {
            let started:bool=tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM run_workers w JOIN run_tasks k ON k.id=w.task WHERE k.run=?)",
                [run.to_string()],|r|r.get(0)).map_err(db_err)?;
            if started {
                return Err(invalid("Review a run before any of its tasks have started"));
            }
            tx.execute("INSERT INTO run_coordinators(run,workspace,version,parallelism,poll,status,updated,driver)
                VALUES(?,?,?,?,?,'running',?,?)",
            params![run.to_string(),self.workspace,ticket.version,ticket.max,ticket.ms,now(),ticket.driver.to_string()]).map_err(db_err)?;
        } else {
            // Each authorized host has its own dispatch identity. An older
            // host cannot pause a run after an explicit handover.
            tx.execute(
                "UPDATE run_coordinators SET driver=? WHERE run=?",
                params![ticket.driver.to_string(), run.to_string()],
            )
            .map_err(db_err)?;
            self.set_job(run, "running", None)?;
        }
        tx.commit().map_err(db_err)?;
        Ok(json!({"runId":run,"status":"running","replayed":existing.is_some()}))
    }

    fn task_states(&self, run: Uuid) -> io::Result<Vec<Task>> {
        let sql = format!(
            "{} WHERE k.run=? AND r.workspace=? ORDER BY k.seq LIMIT 65",
            super::TASK
        );
        let mut query = self.db().prepare(&sql).map_err(db_err)?;
        let tasks = query
            .query_map(params![run.to_string(), self.workspace], super::task_row)
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?;
        if !(1..=64).contains(&tasks.len()) {
            return Err(invalid("Prepare a run of 1 to 64 saved tasks"));
        }
        Ok(tasks)
    }

    /// Advance by at most one admission. The caller can fill more free
    /// slots immediately, then wait without holding the database open.
    pub fn advance_coordinator(&self, ticket: &Ticket, worker: &Path) -> io::Result<Progress> {
        let run = ticket.run;
        self.reconcile_run(run)?;
        // An abandoned provider may still be finishing. Observe its state
        // without stopping it or satisfying the abandoned task's dependencies.
        let abandoned = {
            let mut q = self
                .db()
                .prepare(
                    "SELECT chat FROM run_bound_workers WHERE run=? AND workspace=?
                 AND state='abandoned' AND turn_state IN ('queued','running')",
                )
                .map_err(db_err)?;
            q.query_map(params![run.to_string(), self.workspace], |row| {
                row.get::<_, String>(0)
            })
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?
        };
        for chat in abandoned {
            self.chats
                .reconcile(chat.parse().map_err(io::Error::other)?)?;
        }
        let tx = self.write()?;
        let job = self.job(run)?.ok_or_else(changed)?;
        if !job.matches(&ticket.version, ticket.max, ticket.ms) {
            return Err(changed());
        }
        if !job.driven_by(ticket) || self.show(run)?.state != "active" {
            return Ok(Progress::Finished);
        }
        let tasks = self.task_states(run)?;
        let active: usize = tx
            .query_row(
                "SELECT COUNT(*) FROM run_bound_workers WHERE run=? AND workspace=?
             AND turn_state IN ('queued','running')",
                params![run.to_string(), self.workspace],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let mut ready = tasks.iter().filter(|task| task.state == "ready").peekable();
        if active == 0 && ready.peek().is_none() {
            let complete = tasks.iter().all(|task| task.state == "completed");
            let status = if complete { "completed" } else { "failed" };
            self.set_job(run, status, (!complete).then_some("unfinished_tasks"))?;
            tx.execute(
                "UPDATE local_runs SET state=? WHERE id=? AND state='active'",
                params![status, run.to_string()],
            )
            .map_err(db_err)?;
            tx.execute(
                "DELETE FROM current_runs WHERE workspace=? AND run=?",
                params![self.workspace, run.to_string()],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
            return Ok(Progress::Finished);
        }
        // The tasks of a paused bot wait for it and hold up no other bot's.
        let mut next = None;
        for task in ready {
            if !self
                .chats
                .bot(task.bot.parse().map_err(io::Error::other)?)?
                .paused
            {
                next = Some(task);
                break;
            }
        }
        if active >= usize::from(ticket.max) || next.is_none() {
            if now().saturating_sub(job.updated_at_ms) >= 15_000 {
                self.set_job(run, "running", None)?;
                tx.commit().map_err(db_err)?;
            }
            return Ok(Progress::Waiting);
        }
        let task = next.ok_or_else(changed)?;
        let review = self.review_snapshot(run, ticket.max)?;
        if review.version != ticket.version {
            return Err(changed());
        }
        let id = task.id.parse().map_err(io::Error::other)?;
        let (sid, provider) = self.admit_worker(&tx, run, id, task)?;
        let input = review.input(id, provider, &self.cwd)?;
        tx.execute(
            "INSERT INTO run_coordinator_inputs(session,run,fingerprint) VALUES(?,?,?)",
            params![sid.to_string(), run.to_string(), input],
        )
        .map_err(db_err)?;
        self.set_job(run, "running", None)?;
        tx.commit().map_err(db_err)?;
        self.chats
            .start_provider_turn(sid, &self.cwd, provider, worker)?;
        Ok(Progress::Admitted(id))
    }
}

impl Chats {
    /// No workspace lookup is needed to pause an existing ticket. Its
    /// reviewed version already binds the run and directory identity, and
    /// the directory may be the very thing that disappeared.
    pub fn pause_coordinator_ticket(&self, ticket: &Ticket) -> io::Result<()> {
        self.db.execute(
            "UPDATE run_coordinators SET status='paused',updated=?,reason='inspection_required'
             WHERE run=? AND version=? AND parallelism=? AND poll=? AND driver=? AND status='running'",
            params![now(),ticket.run.to_string(),ticket.version,ticket.max,ticket.ms,ticket.driver.to_string()]
        ).map_err(db_err)?;
        Ok(())
    }

    pub(in crate::chat) fn check_coordinator_input(
        &self,
        sid: Uuid,
        info: &Conversation,
        prompt: &str,
        resumed: bool,
        options: &Options,
        images: &str,
    ) -> io::Result<()> {
        if !has(&self.db, "run_coordinator_inputs")? {
            return Ok(());
        }
        let input: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT fingerprint FROM run_coordinator_inputs WHERE session=?",
                [sid.to_string()],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let Some(expected) = input else { return Ok(()) };
        if resumed
            || images != "[]"
            || Path::new(".").canonicalize()? != info.cwd
            || info.imported.is_some()
            || info.account.is_some()
            || options.model.is_some()
            || options.goal.is_some()
            || options.reasoning_effort.is_some()
            || options.fast
            // Its bot's own setting. No other mode can give the worker less than was reviewed.
            || options.permission.as_deref().is_some_and(|mode| mode != "ask")
            || expected != review::fingerprint(info.provider, &info.cwd, prompt)?
        {
            return Err(changed());
        }
        Ok(())
    }
}
