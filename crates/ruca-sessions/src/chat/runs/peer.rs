//! A home host can start one already planned worker. Its authority is bound
//! to the original registration, approved inputs and durable dispatch row.
mod live;
pub mod relay;
pub use live::{LivePage, LiveReader};

use super::{
    Connection, OptionalExtension, Path, Runs, Uuid, Worker, coordinator, db_err, invalid, io,
    params,
};
use crate::{State, control};
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};

pub struct Approval {
    run: Uuid,
    task: Uuid,
    scope: [u8; 32],
    version: String,
}

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

fn install(db: &Connection) -> io::Result<()> {
    coordinator::install(db)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS run_peer_workers(
          task TEXT PRIMARY KEY, run TEXT NOT NULL, scope BLOB NOT NULL, request TEXT NOT NULL UNIQUE,
          session TEXT NOT NULL UNIQUE, chat TEXT NOT NULL UNIQUE, turn INTEGER NOT NULL UNIQUE
        );
        CREATE TABLE IF NOT EXISTS run_peer_launch_hosts(
          session TEXT PRIMARY KEY, host BLOB NOT NULL
        );"
    ).map_err(db_err)
}

struct Claim {
    request: String,
    session: String,
    chat: String,
    turn: u64,
}

impl Claim {
    fn matches(&self, task: &super::Task) -> bool {
        task.turn == Some(self.turn)
            && task.session_id.as_deref() == Some(self.session.as_str())
            && task.chat.as_deref() == Some(self.chat.as_str())
    }
}

impl Approval {
    fn claim(&self, db: &Connection) -> io::Result<Option<Claim>> {
        if !crate::chat::bots::inbox::has(db, "run_peer_workers")? {
            return Ok(None);
        }
        let row=db.query_row(
            "SELECT request,session,chat,turn,run=?2 AND scope=?3 FROM run_peer_workers WHERE task=?1",
            params![self.task.to_string(),self.run.to_string(),self.scope.as_slice()],|r|{
                Ok((Claim{request:r.get(0)?,session:r.get(1)?,chat:r.get(2)?,turn:r.get(3)?},r.get::<_,bool>(4)?))
            }).optional().map_err(db_err)?;
        match row {
            Some((claim, true)) => Ok(Some(claim)),
            Some((_, false)) => Err(denied()),
            None => Ok(None),
        }
    }

    fn worker(&self, runs: &Runs<'_>) -> io::Result<Worker> {
        let claim = self.claim(runs.db())?.ok_or_else(denied)?;
        runs.reconcile_worker(self.run, self.task)?;
        let tx = runs.db().unchecked_transaction().map_err(db_err)?;
        let current = self.claim(&tx)?.ok_or_else(denied)?;
        let worker = runs.read_worker(&tx, self.run, self.task)?;
        if current.request != claim.request
            || current.session != claim.session
            || current.chat != claim.chat
            || current.turn != claim.turn
            || !claim.matches(&worker.task)
            || worker.session != claim.session
        {
            return Err(denied());
        }
        Ok(worker)
    }

    pub fn start(
        &self,
        runs: &Runs<'_>,
        request: Uuid,
        worker: &Path,
        host: &[u8; 32],
    ) -> io::Result<Value> {
        if request.is_nil() {
            return Err(invalid("Choose a nonzero request ID"));
        }
        let tx = runs.write()?;
        install(&tx)?;
        let replayed = if let Some(stored) = self.claim(&tx)? {
            if stored.request != request.to_string() {
                return Err(denied());
            }
            tx.commit().map_err(db_err)?;
            true
        } else {
            let reviewed = runs.review_snapshot(self.run, 1)?;
            if reviewed.version != self.version {
                return Err(denied());
            }
            runs.require_manual_plan(self.run)?;
            let task = runs.read_task(self.run, self.task)?;
            if task.turn.is_some() {
                return Err(denied());
            }
            let taken: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM run_peer_workers WHERE request=?)",
                    [request.to_string()],
                    |r| r.get(0),
                )
                .map_err(db_err)?;
            if taken {
                return Err(denied());
            }
            let (sid, provider) = runs.admit_worker(&tx, self.run, self.task, &task)?;
            let input = reviewed.input(self.task, provider, &runs.cwd)?;
            let n = tx
                .execute(
                    "INSERT INTO run_peer_workers(task,run,scope,request,session,chat,turn)
                   SELECT task,run,?1,?2,session,chat,turn FROM run_bound_workers
                   WHERE workspace=?3 AND task=?4 AND run=?5 AND session=?6",
                    params![
                        self.scope.as_slice(),
                        request.to_string(),
                        runs.workspace,
                        self.task.to_string(),
                        self.run.to_string(),
                        sid.to_string()
                    ],
                )
                .map_err(db_err)?;
            if n != 1 {
                return Err(denied());
            }
            // Only the host that launched the process may share provisional text.
            // Replaying an old reservation cannot add or change this binding.
            tx.execute(
                "INSERT INTO run_peer_launch_hosts(session,host) VALUES(?,?)",
                params![sid.to_string(), host.as_slice()],
            )
            .map_err(db_err)?;
            tx.execute(
                "INSERT INTO run_coordinator_inputs(session,run,fingerprint) VALUES(?,?,?)",
                params![sid.to_string(), self.run.to_string(), input],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
            // A launch error remains attached to this reservation. A retry
            // may read its outcome, never authorize a second process.
            runs.chats
                .start_provider_turn(sid, &runs.cwd, provider, worker)?;
            false
        };
        let mut result = self.show(runs)?;
        result["replayed"] = replayed.into();
        Ok(result)
    }

    pub fn show(&self, runs: &Runs<'_>) -> io::Result<Value> {
        let worker = self.worker(runs)?;
        let state = worker.task.worker_state.as_deref().ok_or_else(denied)?;
        let released = worker.task.resource_state.as_deref() == Some("released");
        let stage = if released {
            "released"
        } else if matches!(state, "queued" | "running") {
            "attached"
        } else {
            "settled"
        };
        let session = worker.session.parse::<Uuid>().map_err(io::Error::other)?;
        let liveness = (|| -> io::Result<&str> {
            let s = runs.chats.store.open(session)?;
            let info = s.info()?;
            if info.cwd != runs.cwd
                || !matches!(
                    s.activity_binding(&control::open_directory(&runs.cwd)?)?,
                    Some((false, _))
                )
            {
                return Err(denied());
            }
            match info.state {
                State::Running => Ok("live"),
                State::Stopped | State::Exited | State::Failed => Ok("exited"),
                State::Starting | State::Lost => Err(denied()),
            }
        })()
        .unwrap_or("unverifiable");
        Ok(
            json!({"dispatchId":self.task,"runId":self.run,"sessionId":session,"stage":stage,
            "state":state,"keptOpen":worker.task.kept_open.unwrap_or(false),
            "observation":{"status":liveness,"exactWorker":liveness!="unverifiable","released":released}}),
        )
    }

    pub fn output(&self, runs: &Runs<'_>, offset: usize) -> io::Result<Value> {
        let worker = self.worker(runs)?;
        if worker.task.worker_state.as_deref() != Some("completed") {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "No completed answer for this dispatch",
            ));
        }
        let text = &worker.answer;
        if !text.is_char_boundary(offset) {
            return Err(invalid("Use a valid UTF-8 answer offset"));
        }
        // At most six JSON bytes per input byte. Leave room for metadata,
        // the other response fields and the paired transport envelope.
        let end = text.floor_char_boundary(offset.saturating_add(1536));
        Ok(
            json!({"dispatchId":self.task,"sessionId":worker.session,"state":"completed",
            "text":&text[offset..end],"offset":offset,"next":end,"more":end<text.len()}),
        )
    }

    pub fn retain(&self, runs: &Runs<'_>) -> io::Result<Value> {
        self.worker(runs)?;
        runs.worker_retain(self.run, self.task)
    }
    pub fn release(&self, runs: &Runs<'_>) -> io::Result<Value> {
        self.worker(runs)?;
        runs.worker_release(self.run, self.task)
    }
    pub fn stop(&self, runs: &Runs<'_>) -> io::Result<Value> {
        self.worker(runs)?;
        runs.stop_worker(self.run, self.task)?;
        self.show(runs)
    }
}

impl Runs<'_> {
    pub fn approve_peer_worker(
        &self,
        run: Uuid,
        task: Uuid,
        home_key: &str,
        registration: &str,
        version: &str,
    ) -> io::Result<Approval> {
        if run.is_nil() || task.is_nil() || home_key.is_empty() || registration.is_empty() {
            return Err(denied());
        }
        let tx = self.db().unchecked_transaction().map_err(db_err)?;
        let task_record = self.read_task(run, task)?;
        let identity = control::file_id(&control::open_directory(&self.cwd)?)?;
        let scope = digest(
            &SHA256,
            &serde_json::to_vec(&(
                "ruca.peer-worker.v1",
                home_key,
                registration,
                version,
                &self.workspace,
                identity.as_slice(),
                run,
                task,
            ))?,
        );
        let approval = Approval {
            run,
            task,
            scope: scope.as_ref().try_into().expect("SHA256 size"),
            version: version.into(),
        };
        // Already launched workers are immutable. Changing the bot template
        // or adding other tasks must not orphan the original attachment.
        // An unused grant still needs the exact review before admission.
        match approval.claim(&tx)? {
            Some(claim) if claim.matches(&task_record) => {}
            Some(_) => return Err(denied()),
            None if task_record.turn.is_some() => {
                return Err(invalid(
                    "This task was already started outside this pairing",
                ));
            }
            None if self.review_snapshot(run, 1)?.version != version => return Err(denied()),
            None => {}
        }
        Ok(approval)
    }
}
