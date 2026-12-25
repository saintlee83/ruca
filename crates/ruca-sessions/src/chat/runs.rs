//! Owner-directed runs of named bot tasks within one local workspace.
pub mod coordinator;
mod dock;
mod lifecycle;
mod location;
pub mod peer;
use super::*;
pub(super) use lifecycle::ensure_schema;
pub use lifecycle::is_worker_kept_open;
use rusqlite::Transaction;
use std::collections::BTreeSet;

pub(super) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS local_runs(seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT NOT NULL UNIQUE,
          workspace BLOB NOT NULL,objective TEXT NOT NULL,state TEXT NOT NULL,created INTEGER NOT NULL,stopped INTEGER);
        CREATE INDEX IF NOT EXISTS local_runs_page ON local_runs(workspace,seq);
        CREATE TABLE IF NOT EXISTS current_runs(workspace BLOB PRIMARY KEY,run TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS run_tasks(seq INTEGER PRIMARY KEY AUTOINCREMENT,id TEXT NOT NULL UNIQUE,run TEXT NOT NULL,
          bot TEXT NOT NULL,saved TEXT NOT NULL,prompt TEXT NOT NULL,parent TEXT,created INTEGER NOT NULL);
        CREATE INDEX IF NOT EXISTS run_tasks_page ON run_tasks(run,seq);
        CREATE TABLE IF NOT EXISTS run_dependencies(task TEXT NOT NULL,needed TEXT NOT NULL,PRIMARY KEY(task,needed));
        CREATE TABLE IF NOT EXISTS run_workers(task TEXT PRIMARY KEY,chat TEXT NOT NULL UNIQUE,turn INTEGER NOT NULL UNIQUE,created INTEGER NOT NULL);")
}

pub struct Runs<'a> {
    chats: &'a Chats,
    cwd: PathBuf,
    workspace: Vec<u8>,
}
impl Chats {
    pub fn runs(&self, cwd: &Path) -> io::Result<Runs<'_>> {
        let cwd = cwd.canonicalize()?;
        if !cwd.is_dir() {
            return Err(invalid("Select a local workspace directory"));
        }
        self.runs_at(cwd)
    }
    /// As `runs`, also for a folder that is gone while workers may still run. Only for stopping them.
    pub fn runs_to_stop(&self, cwd: &Path) -> io::Result<Runs<'_>> {
        self.runs_at(resolve_gone(&std::path::absolute(cwd)?)?)
    }
    fn runs_at(&self, cwd: PathBuf) -> io::Result<Runs<'_>> {
        let workspace = serde_json::to_vec(cwd.as_os_str())?;
        ensure_schema(&self.db)?;
        Ok(Runs {
            chats: self,
            cwd,
            workspace,
        })
    }
}

/// The canonical path a folder had, also when it or some of its parents no longer exist.
fn resolve_gone(path: &Path) -> io::Result<PathBuf> {
    match (path.canonicalize(), path.parent(), path.file_name()) {
        (Err(e), Some(parent), Some(name)) if e.kind() == io::ErrorKind::NotFound => {
            Ok(resolve_gone(parent)?.join(name))
        }
        (found, ..) => found,
    }
}

#[derive(Serialize)]
pub struct Run {
    pub sequence: u64,
    pub id: String,
    pub objective: String,
    pub state: String,
    pub created_ms: u64,
    pub stopped_ms: Option<u64>,
    pub selected: bool,
}
#[derive(Serialize)]
pub struct Task {
    pub sequence: u64,
    pub id: String,
    pub run: String,
    pub bot: String,
    pub saved: String,
    pub parent: Option<String>,
    pub requires: Vec<String>,
    pub state: String,
    pub chat: Option<String>,
    pub turn: Option<u64>,
    pub worker_state: Option<String>,
    #[serde(rename = "sessionId", skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(rename = "resourceState", skip_serializing_if = "Option::is_none")]
    pub resource_state: Option<String>,
    #[serde(rename = "keptOpen", skip_serializing_if = "Option::is_none")]
    pub kept_open: Option<bool>,
}
#[derive(Serialize)]
pub struct Worker {
    pub task: Task,
    pub session: String,
    pub started_ms: u64,
    pub prompt: String,
    pub answer: String,
    pub error: Option<String>,
}
pub struct Plan {
    pub id: Uuid,
    pub bot: Uuid,
    pub saved: String,
    pub parent: Option<Uuid>,
    pub requires: Vec<Uuid>,
}

const RUN: &str = "SELECT r.seq,r.id,r.objective,r.state,r.created,r.stopped,EXISTS(SELECT 1 FROM current_runs c WHERE c.workspace=r.workspace AND c.run=r.id) FROM local_runs r";
fn run_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Run> {
    Ok(Run {
        sequence: r.get(0)?,
        id: r.get(1)?,
        objective: r.get(2)?,
        state: r.get(3)?,
        created_ms: r.get(4)?,
        stopped_ms: r.get(5)?,
        selected: r.get(6)?,
    })
}
const TASK:&str="SELECT k.seq,k.id,k.run,k.bot,k.saved,k.parent,(SELECT json_group_array(needed) FROM
    (SELECT needed FROM run_dependencies WHERE task=k.id ORDER BY needed)),
    CASE WHEN l.state='abandoned' THEN 'abandoned'
         WHEN l.state='stopped' THEN 'failed'
         WHEN l.turn_state='completed' THEN 'completed' WHEN l.turn_state IN ('queued','running') THEN 'dispatched'
         WHEN w.turn IS NOT NULL THEN 'failed' WHEN r.state!='active' THEN 'blocked'
         WHEN EXISTS(SELECT 1 FROM run_dependencies d JOIN run_bound_workers x ON x.task=d.needed AND x.run=k.run
                     WHERE d.task=k.id AND (x.state IN ('abandoned','stopped') OR x.turn_state NOT IN ('queued','running','completed'))) THEN 'blocked'
         WHEN EXISTS(SELECT 1 FROM run_dependencies d LEFT JOIN run_bound_workers x ON x.task=d.needed AND x.run=k.run
                     WHERE d.task=k.id AND coalesce(x.turn_state,'')!='completed') THEN 'pending'
         ELSE 'ready' END,w.chat,w.turn,CASE WHEN l.state IN ('abandoned','stopped') THEN l.state ELSE l.turn_state END,
         l.session,l.state,l.kept
    FROM run_tasks k JOIN local_runs r ON r.id=k.run LEFT JOIN run_workers w ON w.task=k.id
    LEFT JOIN run_bound_workers l ON l.task=w.task";
fn task_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    let required: String = r.get(6)?;
    let turn = r.get::<_, Option<u64>>(9)?;
    let resource_state = r.get::<_, Option<String>>(12)?;
    if turn.is_some() && resource_state.is_none() {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(Task {
        sequence: r.get(0)?,
        id: r.get(1)?,
        run: r.get(2)?,
        bot: r.get(3)?,
        saved: r.get(4)?,
        parent: r.get(5)?,
        requires: serde_json::from_str(&required).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(e))
        })?,
        state: r.get(7)?,
        chat: r.get(8)?,
        turn,
        worker_state: r.get(10)?,
        session_id: r.get(11)?,
        resource_state,
        kept_open: r.get(13)?,
    })
}
fn page(limit: u16) -> io::Result<()> {
    if !(1..=100).contains(&limit) {
        return Err(invalid("Use a run page size of 1–100"));
    }
    Ok(())
}
impl Runs<'_> {
    fn db(&self) -> &Connection {
        &self.chats.db
    }
    fn write(&self) -> io::Result<Transaction<'_>> {
        Transaction::new_unchecked(self.db(), TransactionBehavior::Immediate).map_err(db_err)
    }
    pub fn show(&self, id: Uuid) -> io::Result<Run> {
        self.db()
            .query_row(
                &format!("{RUN} WHERE r.id=? AND r.workspace=?"),
                params![id.to_string(), self.workspace],
                run_row,
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| invalid("Unknown run in this workspace"))
    }
    pub fn current(&self) -> io::Result<Option<Run>> {
        self.db().query_row(&format!("{RUN} JOIN current_runs chosen ON chosen.run=r.id AND chosen.workspace=r.workspace WHERE r.workspace=?"),[&self.workspace],run_row).optional().map_err(db_err)
    }
    fn select(&self, run: Uuid) -> io::Result<()> {
        self.db().execute("INSERT INTO current_runs(workspace,run) VALUES(?,?) ON CONFLICT(workspace) DO UPDATE SET run=excluded.run",params![self.workspace,run.to_string()]).map_err(db_err)?;
        Ok(())
    }
    pub fn create(&self, id: Uuid, objective: &str) -> io::Result<Run> {
        self.create_in(None, id, objective)
    }
    /// `chat` coordinates the new run and lists its workers. A run that is already there keeps its own.
    pub fn create_in(&self, chat: Option<Uuid>, id: Uuid, objective: &str) -> io::Result<Run> {
        if objective.trim().is_empty() || objective.len() > 8192 {
            return Err(invalid("Use an objective of 1–8192 bytes"));
        }
        let tx = self.write()?;
        let n=tx.execute("INSERT INTO local_runs(id,workspace,objective,state,created) VALUES(?,?,?,'active',?) ON CONFLICT(id) DO NOTHING",
            params![id.to_string(),self.workspace,objective,now()]).map_err(db_err)?;
        if n != 0 {
            self.select(id)?;
            if let Some(chat) = chat {
                tx.execute(
                    "INSERT INTO run_chats(run,chat) VALUES(?,?)",
                    [id.to_string(), chat.to_string()],
                )
                .map_err(db_err)?;
            }
        }
        let run = self.show(id)?;
        if run.objective != objective {
            return Err(invalid("Run ID already has a different objective"));
        }
        tx.commit().map_err(db_err)?;
        Ok(run)
    }
    pub fn use_run(&self, id: Uuid) -> io::Result<Run> {
        let tx = self.write()?;
        if self.show(id)?.state != "active" {
            return Err(invalid("Only an active run can be selected"));
        }
        self.select(id)?;
        let run = self.show(id)?;
        tx.commit().map_err(db_err)?;
        Ok(run)
    }
    pub fn list(&self, before: Option<u64>, limit: u16) -> io::Result<Vec<Run>> {
        page(limit)?;
        let mut q=self.db().prepare(&format!("{RUN} WHERE r.workspace=?1 AND (?2 IS NULL OR r.seq<?2) ORDER BY r.seq DESC LIMIT ?3")).map_err(db_err)?;
        q.query_map(params![self.workspace, before, limit], run_row)
            .map_err(db_err)?
            .collect::<Result<_, _>>()
            .map_err(db_err)
    }
    fn read_task(&self, run: Uuid, task: Uuid) -> io::Result<Task> {
        self.db()
            .query_row(
                &format!("{TASK} WHERE k.run=? AND k.id=? AND r.workspace=?"),
                params![run.to_string(), task.to_string(), self.workspace],
                task_row,
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| invalid("Unknown task in this run and workspace"))
    }
    fn reconcile_run(&self, run: Uuid) -> io::Result<()> {
        let mut q=self.db().prepare("SELECT chat FROM run_bound_workers WHERE workspace=? AND run=? AND turn_state IN ('queued','running') AND state!='abandoned'").map_err(db_err)?;
        let ids = q
            .query_map(params![self.workspace, run.to_string()], |r| {
                r.get::<_, String>(0)
            })
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        drop(q);
        for id in ids {
            self.chats
                .reconcile(id.parse().map_err(io::Error::other)?)?
        }
        self.expire_workers()
    }
    pub fn tasks(
        &self,
        run: Uuid,
        before: Option<u64>,
        limit: u16,
        workers_only: bool,
    ) -> io::Result<Vec<Task>> {
        page(limit)?;
        self.show(run)?;
        self.reconcile_run(run)?;
        let mut q=self.db().prepare(&format!("{TASK} WHERE k.run=?1 AND r.workspace=?2 AND (?3 IS NULL OR k.seq<?3) AND (NOT ?4 OR w.turn IS NOT NULL) ORDER BY k.seq DESC LIMIT ?5")).map_err(db_err)?;
        q.query_map(
            params![run.to_string(), self.workspace, before, workers_only, limit],
            task_row,
        )
        .map_err(db_err)?
        .collect::<Result<_, _>>()
        .map_err(db_err)
    }
    pub fn add_task(&self, run: Uuid, plan: Plan) -> io::Result<Task> {
        let deps: BTreeSet<_> = plan.requires.iter().map(Uuid::to_string).collect();
        if deps.len() != plan.requires.len() || deps.len() > 32 {
            return Err(invalid("Select up to 32 distinct predecessor tasks"));
        }
        let tx = self.write()?;
        let row = self.show(run)?;
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM run_tasks WHERE id=?)",
                [plan.id.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let parent = plan.parent.map(|id| id.to_string());
        if exists {
            let old = self.read_task(run, plan.id)?;
            if old.saved != plan.saved
                || old.bot != plan.bot.to_string()
                || old.parent != parent
                || old.requires.iter().ne(deps.iter())
            {
                return Err(invalid("Task ID belongs to a different plan"));
            }
            return Ok(old);
        }
        if row.state != "active" {
            return Err(invalid("Cannot add work to a stopped run"));
        }
        self.require_manual_plan(run)?;
        let bot = self.chats.bot(plan.bot)?;
        if bot.cwd != self.cwd {
            return Err(invalid("Select a bot registered in this run's workspace"));
        }
        let prompt = self.chats.saved_prompt(plan.bot, &plan.saved)?;
        for id in plan.requires.iter().chain(plan.parent.iter()) {
            self.read_task(run, *id)?;
        }
        tx.execute(
            "INSERT INTO run_tasks(id,run,bot,saved,prompt,parent,created) VALUES(?,?,?,?,?,?,?)",
            params![
                plan.id.to_string(),
                run.to_string(),
                plan.bot.to_string(),
                plan.saved,
                prompt,
                parent,
                now()
            ],
        )
        .map_err(db_err)?;
        for id in deps {
            tx.execute(
                "INSERT INTO run_dependencies(task,needed) VALUES(?,?)",
                params![plan.id.to_string(), id],
            )
            .map_err(db_err)?;
        }
        let task = self.read_task(run, plan.id)?;
        tx.commit().map_err(db_err)?;
        Ok(task)
    }
    pub fn worker(&self, run: Uuid, task: Uuid) -> io::Result<Worker> {
        self.reconcile_worker(run, task)?;
        let tx = self.db().unchecked_transaction().map_err(db_err)?;
        self.read_worker(&tx, run, task)
    }
    fn read_worker(&self, tx: &Transaction<'_>, run: Uuid, task: Uuid) -> io::Result<Worker> {
        let entry = self.read_task(run, task)?;
        let (session,started_ms,prompt,answer,error)=tx.query_row("SELECT t.session,w.created,t.prompt,t.answer,t.error FROM run_workers w JOIN turns t ON t.number=w.turn AND t.chat=w.chat WHERE w.task=?",
            [task.to_string()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).map_err(db_err)?;
        Ok(Worker {
            task: entry,
            session,
            started_ms,
            prompt,
            answer,
            error,
        })
    }
    pub fn start(&self, run: Uuid, id: Uuid, worker: &Path) -> io::Result<Worker> {
        self.reconcile_run(run)?;
        let tx = self.write()?;
        let task = self.read_task(run, id)?;
        if task.turn.is_some() {
            tx.commit().map_err(db_err)?;
            return self.worker(run, id);
        }
        self.require_manual_plan(run)?;
        let (sid, provider) = self.admit_worker(&tx, run, id, &task)?;
        tx.commit().map_err(db_err)?;
        self.chats
            .start_provider_turn(sid, &self.cwd, provider, worker)?;
        self.worker(run, id)
    }

    fn admit_worker(
        &self,
        tx: &Transaction<'_>,
        run: Uuid,
        id: Uuid,
        task: &Task,
    ) -> io::Result<(Uuid, Provider)> {
        if task.state != "ready" {
            return Err(invalid(
                "The run must be active and all predecessor workers must have completed",
            ));
        }
        let bot = self
            .chats
            .bot(task.bot.parse().map_err(io::Error::other)?)?;
        if bot.cwd != self.cwd {
            return Err(invalid("The selected bot is no longer in this workspace"));
        }
        bot.check_active()?;
        let prompt: String = tx
            .query_row(
                "SELECT prompt FROM run_tasks WHERE id=?",
                [id.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if self.chats.saved_prompt(bot.id, &task.saved)? != prompt {
            return Err(invalid("The saved task changed. Review and add a new task"));
        }
        bot.provider.executable()?;
        let (chat, sid, turn) = self.chats.reserve_task(tx, &bot, &task.saved, &prompt)?;
        // What was reviewed for a coordinator names no model or effort, so a worker has none of
        // its bot's.
        tx.execute(
            "UPDATE chat_options SET model=NULL WHERE chat=?",
            [chat.to_string()],
        )
        .map_err(db_err)?;
        super::codex::store_effort(tx, chat, &Default::default())?;
        tx.execute(
            "INSERT INTO run_workers(task,chat,turn,created) VALUES(?,?,?,?)",
            params![id.to_string(), chat.to_string(), turn, now()],
        )
        .map_err(db_err)?;
        self.read_task(run, id)?;
        Ok((sid, bot.provider))
    }
    pub fn stop_worker(&self, run: Uuid, id: Uuid) -> io::Result<Worker> {
        self.reconcile_worker(run, id)?;
        let tx = self.write()?;
        let active = self.claim_stop(run, id, true)?;
        tx.commit().map_err(db_err)?;
        self.stop_claimed(run, active.into_iter())?;
        self.worker(run, id)
    }
    pub fn stop(&self, run: Uuid) -> io::Result<Run> {
        self.reconcile_run(run)?;
        let tx = self.write()?;
        let row = self.show(run)?;
        if matches!(row.state.as_str(), "stopped" | "completed" | "failed") {
            return Ok(row);
        }
        tx.execute(
            "UPDATE local_runs SET state='stopping' WHERE id=?",
            [run.to_string()],
        )
        .map_err(db_err)?;
        // Claim the entire set before sending any signal. A protected or mismatched
        // worker rolls back the run state, all claims and any queued cancellation.
        let mut q = tx
            .prepare(
                "SELECT w.task FROM run_workers w JOIN run_tasks k ON k.id=w.task WHERE k.run=?",
            )
            .map_err(db_err)?;
        let tasks = q
            .query_map([run.to_string()], |r| r.get::<_, String>(0))
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        drop(q);
        let mut active = Vec::new();
        for task in tasks {
            if let Some(id) =
                self.claim_stop(run, task.parse().map_err(io::Error::other)?, false)?
            {
                active.push(id);
            }
        }
        self.mark_coordinator_stop(run, "stopping")?;
        tx.commit().map_err(db_err)?;
        self.stop_claimed(run, active.into_iter())?;
        self.reconcile_run(run)?;
        let tx = self.write()?;
        tx.execute("UPDATE local_runs SET state='stopped',stopped=coalesce(stopped,?) WHERE id=? AND state='stopping'",params![now(),run.to_string()]).map_err(db_err)?;
        // Selected until here, so an interrupted `stop current` can be repeated.
        tx.execute(
            "DELETE FROM current_runs WHERE workspace=? AND run=?",
            params![self.workspace, run.to_string()],
        )
        .map_err(db_err)?;
        self.mark_coordinator_stop(run, "stopped")?;
        tx.commit().map_err(db_err)?;
        self.show(run)
    }
}
