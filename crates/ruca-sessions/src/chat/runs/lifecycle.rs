//! Ruca workers have a single immutable chat turn. Releasing the live dock
//! entry must never delete that turn, allow another start or open the chat for
//! manual input. Abandonment revokes coordination even if the provider finishes.
mod schema;
mod stop;
pub use stop::is_worker_kept_open;
#[cfg(test)]
mod tests;

use super::*;
use serde_json::{Value, json};

const GRACE_MS: u64 = 120_000;

pub(in crate::chat) fn ensure_schema(db: &Connection) -> io::Result<()> {
    schema::ensure(db)
}

#[derive(Clone, Copy)]
enum Target {
    Session(Uuid),
    Dispatch(Uuid, Uuid),
}

struct Binding {
    task: String,
    session: String,
    chat: String,
    state: String,
    turn_state: String,
    run_state: String,
    kept: bool,
    deadline: Option<i64>,
    has_output: bool,
    provider: String,
}

impl Binding {
    fn live(&self) -> bool {
        matches!(self.turn_state.as_str(), "queued" | "running")
    }

    fn releasable(&self) -> bool {
        matches!(self.turn_state.as_str(), "completed" | "failed")
            && matches!(self.state.as_str(), "active" | "user_requested")
    }

    fn auto_close(&self) -> io::Result<Value> {
        let auto = if self.kept {
            json!({"kept":true})
        } else if self.state == "active" && (self.live() || self.deadline.is_some()) {
            let closes_at = self
                .deadline
                .map(jiff::Timestamp::from_millisecond)
                .transpose()
                .map_err(io::Error::other)?
                .map(|ts| ts.to_string());
            json!({"kept":false,"closesAt":closes_at})
        } else {
            Value::Null
        };
        Ok(json!({"autoClose":auto}))
    }

    fn receipt(&self, state: &str, reason: Option<&str>) -> Value {
        let archive = if self.live() {
            Value::Null
        } else {
            json!({"source":"structured_journal","status":if self.has_output {"captured"} else {"empty"}})
        };
        let mut result =
            json!({"dispatchId":self.task,"state":state,"processAction":"none","archive":archive});
        if let Some(reason) = reason {
            result["reason"] = json!(reason);
        }
        result
    }
}

impl Runs<'_> {
    // Consult the immutable binding again inside each write transaction. A
    // session alone, a bot chat, or a task from another run grants no access.
    fn binding(&self, target: Target) -> io::Result<Binding> {
        let (clause, key, run) = match target {
            Target::Session(id) => ("session=?2 AND ?3 IS NULL", id, None),
            Target::Dispatch(run, task) => ("task=?2 AND run=?3", task, Some(run.to_string())),
        };
        let sql = format!(
            "SELECT task,session,chat,state,turn_state,run_state,kept,deadline,has_output,provider
            FROM run_bound_workers WHERE workspace=?1 AND {clause}"
        );
        self.db()
            .query_row(&sql, params![self.workspace, key.to_string(), run], |r| {
                Ok(Binding {
                    task: r.get(0)?,
                    session: r.get(1)?,
                    chat: r.get(2)?,
                    state: r.get(3)?,
                    turn_state: r.get(4)?,
                    run_state: r.get(5)?,
                    kept: r.get(6)?,
                    deadline: r.get(7)?,
                    has_output: r.get(8)?,
                    provider: r.get(9)?,
                })
            })
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "No matching worker in this run and workspace",
                )
            })
    }

    // No process needs to be signaled for a completed structured worker.
    // Reconcile on reads (including dock subscriptions) and before mutations:
    // a restart neither loses nor extends the original deadline.
    pub(in crate::chat) fn expire_workers(&self) -> io::Result<()> {
        let time = now();
        let due: bool = self.db().query_row(
            "SELECT EXISTS(SELECT 1 FROM run_worker_lifecycle WHERE workspace=? AND deadline<=?)",
            params![self.workspace,time],|r|r.get(0)
        ).map_err(db_err)?;
        if due {
            self.db().execute(
                "UPDATE run_worker_lifecycle SET state='released',released_ms=deadline,deadline=NULL
                 WHERE workspace=?1 AND deadline<=?2 AND kept=0 AND state='active' AND task IN
                   (SELECT task FROM run_bound_workers WHERE workspace=?1 AND deadline<=?2
                    AND turn_state IN ('completed','failed') AND state='active' AND kept=0)",
                params![self.workspace,time],
            ).map_err(db_err)?;
        }
        Ok(())
    }

    fn reconcile_binding(&self, target: Target) -> io::Result<()> {
        let b = self.binding(target)?;
        if b.live() && b.state != "abandoned" {
            self.chats
                .reconcile(b.chat.parse().map_err(io::Error::other)?)?;
        }
        self.expire_workers()
    }

    pub(in crate::chat) fn reconcile_worker(&self, run: Uuid, task: Uuid) -> io::Result<()> {
        self.reconcile_binding(Target::Dispatch(run, task))
    }

    pub(super) fn active_address(&self, session: Uuid) -> io::Result<Uuid> {
        self.expire_workers()?;
        let b = self.binding(Target::Session(session))?;
        if matches!(
            b.state.as_str(),
            "abandoned" | "released" | "stopping" | "stopped"
        ) {
            return Err(io::ErrorKind::NotFound.into());
        }
        b.chat.parse().map_err(io::Error::other)
    }

    pub fn worker_auto_close(&self, session: Uuid) -> io::Result<Value> {
        let target = Target::Session(session);
        self.reconcile_binding(target)?;
        self.binding(target)?.auto_close()
    }

    pub fn worker_keep_open(&self, session: Uuid, keep: bool) -> io::Result<Value> {
        let target = Target::Session(session);
        self.reconcile_binding(target)?;
        let tx = self.write()?;
        let b = self.binding(target)?;
        if matches!(b.state.as_str(), "stopping" | "released")
            || b.run_state == "stopping" && b.live()
        {
            return Err(invalid("This worker is already stopping or released"));
        }
        // Keep open only claims an auto-close candidate. A coordinator's
        // existing hold has no countdown for the user's switch to control.
        if b.kept != keep && (!keep || b.state == "active") {
            let deadline =
                (!keep && b.state == "active" && b.releasable()).then(|| now() + GRACE_MS);
            tx.execute(
                "UPDATE run_worker_lifecycle SET kept=?,deadline=? WHERE task=?",
                params![keep, deadline, b.task],
            )
            .map_err(db_err)?;
        }
        let reply = self.binding(target)?.auto_close()?;
        tx.commit().map_err(db_err)?;
        Ok(reply)
    }

    pub fn worker_retain(&self, run: Uuid, task: Uuid) -> io::Result<Value> {
        self.cleanup_request(run, task, false)
    }

    pub fn worker_release(&self, run: Uuid, task: Uuid) -> io::Result<Value> {
        self.cleanup_request(run, task, true)
    }

    fn cleanup_request(&self, run: Uuid, task: Uuid, release: bool) -> io::Result<Value> {
        self.reconcile_worker(run, task)?;
        let tx = self.write()?;
        let b = self.binding(Target::Dispatch(run, task))?;
        let reply = if b.state == "released" {
            b.receipt("already_released", None)
        } else if matches!(b.state.as_str(), "abandoned" | "stopped") {
            b.receipt("retained", Some("identity_unproven"))
        } else if b.state == "stopping" || release && b.live() {
            return Err(invalid("Wait for the worker to settle before releasing it"));
        } else if b.kept {
            b.receipt("retained", Some("user_kept"))
        } else if !b.live() && !b.releasable() {
            b.receipt("retained", Some("identity_unproven"))
        } else if release {
            tx.execute("UPDATE run_worker_lifecycle SET state='released',deadline=NULL,released_ms=? WHERE task=?",
                params![now(),b.task]).map_err(db_err)?;
            b.receipt("released", None)
        } else {
            tx.execute(
                "UPDATE run_worker_lifecycle SET state='user_requested',deadline=NULL WHERE task=?",
                [&b.task],
            )
            .map_err(db_err)?;
            b.receipt("retained", Some("user_requested"))
        };
        tx.commit().map_err(db_err)?;
        Ok(reply)
    }

    pub fn worker_abandon(&self, run: Uuid, task: Uuid) -> io::Result<Value> {
        let target = Target::Dispatch(run, task);
        // A previous owner can exit after requesting stop but before observing
        // its result. Check for that settlement before declining a live claim.
        if self.binding(target)?.state == "stopping" {
            self.reconcile_binding(target)?;
        }
        let tx = self.write()?;
        let b = self.binding(target)?;
        if b.state == "stopping" || b.run_state == "stopping" && b.live() && b.state != "abandoned"
        {
            return Err(invalid("Wait for the in-flight stop to finish"));
        }
        let already = b.state == "abandoned" || !b.live();
        if !already {
            tx.execute(
                "UPDATE run_worker_lifecycle SET state='abandoned',deadline=NULL,abandoned_ms=? WHERE task=?",
                params![now(),b.task],
            ).map_err(db_err)?;
            // A provider already executing keeps its journal and process. A queued
            // provider must not claim its turn after coordination was revoked.
            tx.execute(
                "UPDATE turns SET state='canceled',error='Dispatch abandoned before launch'
                WHERE session=? AND chat=? AND state='queued'",
                params![b.session, b.chat],
            )
            .map_err(db_err)?;
        }
        let state = if !already || b.state == "abandoned" {
            "abandoned"
        } else if b.state == "stopped" {
            "stopped"
        } else {
            &b.turn_state
        };
        let mut reply = json!({"dispatchId":task,"state":state,"alreadySettled":already,
            "stale":false,"processAction":"none","residualResources":[]});
        if state == "abandoned" && b.turn_state == "running" {
            reply["warning"] =
                json!("The provider may still be running. Abandonment sends no stop signal.");
            reply["residualResources"] =
                json!([{"kind":"structured_worker","sessionId":b.session}]);
        }
        tx.commit().map_err(db_err)?;
        Ok(reply)
    }
}
