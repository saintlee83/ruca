//! End the automation's completion watch for one previously started run.
//! The agent's process and conversation keep running. A late provider result
//! cannot change this run's final status.
#[cfg(test)]
mod tests;
use super::{Chats, Provider, Schedule, Uuid, db_err, io, now, params};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(super) const MESSAGE: &str =
    "Canceled before Ruca observed completion. The agent may still be running.";

pub struct Review {
    job: Schedule,
    identity: Identity,
}

impl Review {
    pub fn directory(&self) -> &Path {
        &self.identity.cwd
    }
}

#[derive(PartialEq, Eq)]
struct Identity {
    chat: Uuid,
    slot: u64,
    job_created: u64,
    bot_created: u64,
    work_created: u64,
    chat_created: u64,
    cwd: PathBuf,
    directory: Vec<u8>,
    provider: Provider,
    turn: Option<Turn>,
}

#[derive(PartialEq, Eq)]
struct Turn {
    number: u64,
    created: u64,
    session: String,
}

pub(super) struct Stamp {
    pub turn: u64,
    pub at: u64,
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Choose the original run chat in this automation and workspace",
    )
}

fn starting() -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        "Wait for this run to start before canceling completion tracking",
    )
}

pub(super) fn unstarted(created: u64, failed: bool, start_wait: u64) -> &'static str {
    if failed {
        "failed"
    } else if now().saturating_sub(created) > start_wait {
        "interrupted"
    } else {
        "queued"
    }
}

// Send only the public projection. Provider errors, paths, prompts and the
// internal detached session identifier stay in the local profile.
pub(super) fn card(
    schedule: Uuid,
    run: Uuid,
    chat: Uuid,
    slot: u64,
    turn: Option<u64>,
    state: &str,
    canceled: Option<u64>,
) -> Value {
    let state = if canceled.is_some() {
        "canceled"
    } else {
        state
    };
    let status = match state {
        "running" | "starting" | "waiting" => "dispatched",
        "queued" => "dispatching",
        "completed" => "completed",
        "skipped_precheck" => "skipped_precheck",
        "skipped_missed" => "skipped_missed",
        _ => "dispatch_failed",
    };
    let mut row = json!({"id":run,"runId":run,"automationId":schedule,
        "scheduledFor":slot,"slotMs":slot,"sessionKind":"chat","chatSessionId":chat,
        "chat":chat,"turn":turn,"state":state,"status":status});
    if let Some(at) = canceled {
        row["errorCode"] = "runCancelled".into();
        row["error"] = MESSAGE.into();
        row["cancelledAt"] = at.into();
    }
    row
}

impl Chats {
    /// Match the turn the run was sent as, never a follow-up in the same
    /// chat. Existing v8 profiles need no write until the first actual cancel.
    pub(super) fn schedule_cancellation(
        &self,
        schedule: &str,
        chat: &str,
    ) -> io::Result<Option<Stamp>> {
        if !self
            .db
            .table_exists(None, "schedule_run_cancellations")
            .map_err(db_err)?
        {
            return Ok(None);
        }
        let record = self
            .db
            .query_row(
                "SELECT x.turn,x.canceled_ms,EXISTS(
               SELECT 1 FROM scheduled_work sw JOIN bot_work w ON w.chat=sw.chat AND w.bot=x.bot
               LEFT JOIN schedule_run_turns r ON r.run=sw.chat
               JOIN turns t ON t.chat=COALESCE(r.chat,sw.chat) AND t.number=x.turn AND t.session=x.session
               WHERE sw.schedule=x.schedule AND x.schedule=?1 AND sw.chat=x.chat AND sw.slot=x.slot
                 AND t.number=COALESCE(r.turn,(SELECT min(number) FROM turns WHERE chat=x.chat)))
             FROM schedule_run_cancellations x WHERE x.chat=?2",
                params![schedule, chat],
                |r| {
                    Ok((
                        Stamp {
                            turn: r.get(0)?,
                            at: r.get(1)?,
                        },
                        r.get::<_, bool>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?;
        match record {
            Some((_, false)) => Err(denied()),
            Some((stamp, true)) => Ok(Some(stamp)),
            None => Ok(None),
        }
    }

    fn schedule_run_identity(&self, job: &Schedule, chat: Uuid) -> io::Result<(Identity, String)> {
        if job.id.is_nil() || chat.is_nil() {
            return Err(denied());
        }
        let key = chat.to_string();
        if self.runs_in_terminal(&key)? {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "This run works in a terminal. Stop it there.",
            ));
        }
        let bot = self.bot(job.bot).map_err(|_| denied())?;
        let info = self.info(chat).map_err(|_| denied())?;
        // A New run works in the worktree its own slot recorded, checked below.
        let cwd = if job.new_run.is_some() {
            info.cwd.clone()
        } else {
            bot.cwd
        };
        if info.cwd != cwd
            || info.account.is_some()
            || info.imported.is_some()
            || cwd.canonicalize().map_err(|_| denied())? != cwd
        {
            return Err(denied());
        }
        let directory = crate::control::open_directory(&cwd).map_err(|_| denied())?;
        let directory = crate::control::file_id(&directory)
            .map_err(|_| denied())?
            .to_vec();
        let (slot, job_created, bot_created, work_created, failed) = self
            .db
            .query_row(
                "SELECT sw.slot,s.created,b.created,w.created,w.error IS NOT NULL
             FROM scheduled_work sw JOIN bot_schedules s ON s.id=sw.schedule
             JOIN bots b ON b.id=s.bot JOIN bot_work w ON w.chat=sw.chat AND w.bot=b.id
             WHERE sw.schedule=?1 AND sw.chat=?2 AND w.title=s.name AND b.id=?3
               AND NOT EXISTS(SELECT 1 FROM chat_provider_accounts WHERE chat=?2
                  UNION ALL SELECT 1 FROM run_workers WHERE chat=?2
                  UNION ALL SELECT 1 FROM bot_group_chats WHERE chat=?2
                  UNION ALL SELECT 1 FROM bot_threads WHERE chat=?2
                  UNION ALL SELECT 1 FROM bot_events WHERE chat=?2
                  UNION ALL SELECT 1 FROM bot_handoffs WHERE child=?2)",
                params![job.id.to_string(), key, job.bot.to_string()],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get::<_, bool>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(denied)?;
        let (held, number) = self.run_turn(&key)?;
        let first = self
            .db
            .query_row(
                "SELECT number,created,session,state,prompt=?2
             FROM turns WHERE chat=?1 AND number=?3",
                params![held, job.prompt, number],
                |r| {
                    Ok((
                        Turn {
                            number: r.get(0)?,
                            created: r.get(1)?,
                            session: r.get(2)?,
                        },
                        r.get::<_, String>(3)?,
                        r.get::<_, bool>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?;
        let (turn, state) = if let Some((turn, state, original)) = first {
            if !original || turn.session.parse::<Uuid>().map_err(|_| denied())?.is_nil() {
                return Err(denied());
            }
            // A failed reservation may have been retried in-place. Verify that
            // it is the claimed retry rather than a manually sent first prompt.
            if failed && matches!(state.as_str(), "queued" | "running") {
                let retried = self
                    .db
                    .table_exists(None, "bot_unstarted_runs")
                    .map_err(db_err)?
                    && self
                        .db
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM bot_unstarted_runs
                         WHERE schedule=? AND chat=? AND bot=? AND claimed_by=?)",
                            params![job.id.to_string(), key, job.bot.to_string(), turn.session],
                            |r| r.get::<_, bool>(0),
                        )
                        .map_err(db_err)?;
                if !retried {
                    return Err(denied());
                }
            }
            (Some(turn), state)
        } else {
            (
                None,
                unstarted(
                    work_created,
                    failed,
                    self.start_wait(&key, job.new_run.is_some())?,
                )
                .to_owned(),
            )
        };
        Ok((
            Identity {
                chat,
                slot,
                job_created,
                bot_created,
                work_created,
                chat_created: info.created_ms,
                cwd,
                directory,
                provider: info.provider,
                turn,
            },
            state,
        ))
    }

    /// Pin the schedule definition, registration target, slot, chat and turn
    /// at grant creation. An empty reservation cannot approve a future turn.
    pub fn review_schedule_run(&self, schedule: Uuid, run: Uuid) -> io::Result<Review> {
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let job = self.schedule_by_id(schedule).map_err(|_| denied())?;
        let (identity, state) = self.schedule_run_identity(&job, run)?;
        if identity.turn.is_none() && state == "queued" {
            return Err(starting());
        }
        tx.commit().map_err(db_err)?;
        Ok(Review { job, identity })
    }

    pub fn cancel_schedule_run(&self, schedule: Uuid, run: Uuid) -> io::Result<Value> {
        let review = self.review_schedule_run(schedule, run)?;
        self.cancel_reviewed_schedule_run(&review)
    }

    pub fn cancel_reviewed_schedule_run(&self, review: &Review) -> io::Result<Value> {
        // All clients serialize on this writer. A failed commit cannot
        // acknowledge the cancel or prevent the next request from retrying.
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let job = self.checked_schedule(&review.job).map_err(|_| denied())?;
        let (identity, state) = self.schedule_run_identity(&job, review.identity.chat)?;
        if identity != review.identity {
            return Err(denied());
        }
        let schedule = job.id.to_string();
        let chat = identity.chat.to_string();
        let canceled = if let Some(stamp) = self.schedule_cancellation(&schedule, &chat)? {
            Some(stamp.at)
        } else {
            match state.as_str() {
                "queued" => return Err(starting()),
                "running" => {
                    let turn = identity.turn.as_ref().ok_or_else(denied)?;
                    tx.execute_batch(
                        "CREATE TABLE IF NOT EXISTS schedule_run_cancellations(
                            chat TEXT PRIMARY KEY,schedule TEXT NOT NULL,slot INTEGER NOT NULL,bot TEXT NOT NULL,
                            turn INTEGER NOT NULL UNIQUE,session TEXT NOT NULL UNIQUE,canceled_ms INTEGER NOT NULL,
                            UNIQUE(schedule,slot))"
                    ).map_err(db_err)?;
                    let at = now();
                    let changed=tx.execute(
                        "INSERT INTO schedule_run_cancellations(chat,schedule,slot,bot,turn,session,canceled_ms)
                         VALUES(?,?,?,?,?,?,?)",
                        params![chat,schedule,identity.slot,job.bot.to_string(),turn.number,turn.session,at],
                    ).map_err(db_err)?;
                    if changed != 1 {
                        return Err(io::Error::other(
                            "Could not record the automation cancellation",
                        ));
                    }
                    Some(at)
                }
                "completed" | "failed" | "interrupted" | "canceled" | "cancelled" | "stopped" => {
                    None
                }
                _ => return Err(denied()),
            }
        };
        let run = card(
            job.id,
            identity.chat,
            self.run_chat(identity.chat)?,
            identity.slot,
            identity.turn.map(|t| t.number),
            &state,
            canceled,
        );
        tx.commit().map_err(db_err)?;
        Ok(json!({"run":run,"processAction":"none"}))
    }
}
