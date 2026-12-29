//! Preview, plan and inspect one time-based job without advancing the scheduler.
use super::{
    Calendar, Chats, Schedule, Uuid, cancel, db_err, invalid, io,
    keep_runs::{KEPT, REMOVED},
    now, params,
};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

/// A time in milliseconds as text in UTC.
pub fn utc(ms: u64) -> io::Result<String> {
    let at = jiff::Timestamp::from_millisecond(ms as i64).map_err(io::Error::other)?;
    Ok(at.to_string())
}

pub fn preview_calendar(
    expression: &str,
    timezone: Option<&str>,
    after: Option<u64>,
    count: u8,
) -> io::Result<Value> {
    if !(1..=64).contains(&count) {
        return Err(invalid("Choose 1 to 64 occurrences"));
    }
    let rule = Calendar::parse(expression, timezone)?;
    let mut at = after.unwrap_or_else(now);
    let mut times = Vec::new();
    for _ in 0..count {
        at = rule.next(at)?;
        times.push(json!({"atMs":at,"utc":utc(at)?}));
    }
    Ok(json!({"timezone":rule.timezone(),"occurrences":times}))
}

/// A local run keeps the original destination even when its schedule moves.
/// The paired projection below exposes only the compact, public fields.
pub struct Run {
    /// The run's own record. A continued conversation is the `chat` of several runs.
    pub id: Uuid,
    pub chat: Uuid,
    pub bot: Uuid,
    pub workspace: PathBuf,
    pub slot_ms: u64,
    pub created_ms: u64,
    pub turn: Option<u64>,
    pub state: String,
    pub error: Option<String>,
    /// It was claimed for a terminal, so its chat is empty.
    pub in_terminal: bool,
    /// The terminal session it works in, once that was opened.
    pub session: Option<Uuid>,
}
struct Recorded {
    run: Run,
    canceled_at: Option<u64>,
}

pub struct SchedulePlan<'a> {
    pub request: Uuid,
    pub bot: Uuid,
    pub saved: &'a str,
    pub expected_prompt: &'a str,
    pub expression: &'a str,
    pub timezone: &'a str,
}
impl Chats {
    /// Create a disabled schedule only. Bind the retry key to the original expression
    /// and saved prompt without putting its text into the receipt.
    pub fn plan_schedule(&self, plan: SchedulePlan<'_>) -> io::Result<Uuid> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS schedule_plans(
            request TEXT PRIMARY KEY, schedule TEXT UNIQUE NOT NULL, fingerprint BLOB NOT NULL
        )",
        )
        .map_err(db_err)?;
        let fingerprint = ring::digest::digest(
            &ring::digest::SHA256,
            &serde_json::to_vec(&(
                plan.bot,
                plan.saved,
                plan.expected_prompt,
                plan.expression,
                plan.timezone,
            ))?,
        );
        let old: Option<(String, Vec<u8>)> = tx
            .query_row(
                "SELECT schedule,fingerprint FROM schedule_plans WHERE request=?",
                [plan.request.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        if let Some((id, expected)) = old {
            if fingerprint.as_ref() != expected {
                return Err(invalid("A different schedule used this request ID"));
            }
            let id = id.parse().map_err(io::Error::other)?;
            let current = self.schedule_by_id(id)?;
            let zone = Calendar::parse(plan.expression, Some(plan.timezone))?;
            if current.bot != plan.bot
                || current.name != plan.saved
                || current.prompt != plan.expected_prompt
                || current.schedule.as_deref() != Some(plan.expression.trim())
                || current.timezone.as_deref() != Some(zone.timezone())
            {
                return Err(invalid("The saved schedule was edited after planning"));
            }
            return Ok(id);
        }
        if self.saved_prompt(plan.bot, plan.saved)? != plan.expected_prompt {
            return Err(invalid("Saved prompt changed"));
        }
        let id = self.schedule_calendar(
            plan.bot,
            plan.saved,
            plan.expression,
            Some(plan.timezone),
            false,
        )?;
        tx.execute(
            "INSERT INTO schedule_plans VALUES(?,?,?)",
            params![
                plan.request.to_string(),
                id.to_string(),
                fingerprint.as_ref()
            ],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(id)
    }

    /// Owner history spans all past destinations of one stable schedule ID.
    pub fn schedule_history(&self, id: Uuid, limit: u16) -> io::Result<Vec<Run>> {
        self.schedule_by_id(id)?;
        self.read_runs(id, None, limit, None)
            .map(|(rows, _)| rows.into_iter().map(|r| r.run).collect())
    }

    pub fn schedule_runs(&self, id: Uuid, before: Option<u64>, limit: u16) -> io::Result<Value> {
        self.schedule_by_id(id)?;
        self.run_page(id, before, limit, None)
    }

    /// A paired reader is restricted to runs belonging to its approved bot.
    /// Recheck the original definition under the same lock as the history read.
    pub fn reviewed_schedule_runs(
        &self,
        expected: &Schedule,
        before: Option<u64>,
        limit: u16,
    ) -> io::Result<Value> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        self.checked_schedule(expected)?;
        let page = self.run_page(expected.id, before, limit, Some(expected.bot))?;
        tx.commit().map_err(db_err)?;
        Ok(page)
    }

    fn run_page(
        &self,
        id: Uuid,
        before: Option<u64>,
        limit: u16,
        owner: Option<Uuid>,
    ) -> io::Result<Value> {
        let (rows, more) = self.read_runs(id, before, limit, owner)?;
        let next = if more {
            rows.last().map(|row| row.run.slot_ms)
        } else {
            None
        };
        let rows = rows
            .into_iter()
            .map(|record| {
                let run = record.run;
                let mut card = cancel::card(
                    id,
                    run.id,
                    run.chat,
                    run.slot_ms,
                    run.turn,
                    &run.state,
                    record.canceled_at,
                );
                if run.in_terminal {
                    card["sessionKind"] = "terminal".into();
                    card["chatSessionId"] = Value::Null;
                }
                card
            })
            .collect::<Vec<_>>();
        Ok(json!({"runs":rows,"nextBefore":next}))
    }

    /// Newest first, by when they were claimed: a clock that was set back gives later runs lower
    /// slots. As in Orca only the last 100 are listed. `before` is the slot of the last run read.
    fn read_runs(
        &self,
        id: Uuid,
        before: Option<u64>,
        limit: u16,
        owner: Option<Uuid>,
    ) -> io::Result<(Vec<Recorded>, bool)> {
        if !(1..=100).contains(&limit) {
            return Err(invalid("Choose a page of 1 to 100 runs"));
        }
        let entries = {
            let mut q = self
                .db
                .prepare(&format!(
                    "SELECT sw.slot,sw.chat,w.error,w.created,w.bot,c.cwd,
                    EXISTS(SELECT 1 FROM bots b WHERE b.id=w.bot AND b.cwd<>c.cwd)
                FROM scheduled_work sw JOIN bot_work w ON w.chat=sw.chat JOIN chats c ON c.id=w.chat
                WHERE sw.schedule=?1 AND (?2 IS NULL OR sw.rowid<COALESCE(
                        (SELECT rowid FROM scheduled_work WHERE schedule=?1 AND slot=?2),
                        (SELECT max(rowid)+1 FROM scheduled_work WHERE schedule=?1 AND slot<?2))) AND (?4 IS NULL OR w.bot=?4)
                  AND sw.rowid>=COALESCE((SELECT rowid FROM scheduled_work WHERE schedule=?1 AND NOT {REMOVED}
                        ORDER BY rowid DESC LIMIT 1 OFFSET {KEPT}-1),0)
                ORDER BY sw.rowid DESC LIMIT ?3"
                ))
                .map_err(db_err)?;
            q.query_map(
                params![
                    id.to_string(),
                    before,
                    limit + 1,
                    owner.map(|bot| bot.to_string())
                ],
                |r| {
                    Ok((
                        r.get::<_, u64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, u64>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, Vec<u8>>(5)?,
                        r.get::<_, bool>(6)?,
                    ))
                },
            )
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?
        };
        let more = entries.len() > usize::from(limit);
        let mut rows = Vec::new();
        for (slot_ms, run, error, created_ms, bot, cwd, own_worktree) in
            entries.into_iter().take(usize::from(limit))
        {
            let canceled = self.schedule_cancellation(&id.to_string(), &run)?;
            let terminal = self.terminal_run(&run)?;
            let session = terminal.as_ref().map(|run| run.session);
            let (held, number) = self.run_turn(&run)?;
            let chat: Uuid = held.parse().map_err(io::Error::other)?;
            let (turn, state, error, canceled_at) = if let Some(stamp) = canceled {
                (
                    Some(stamp.turn),
                    "canceled".to_owned(),
                    Some(cancel::MESSAGE.to_owned()),
                    Some(stamp.at),
                )
            } else if let Some(found) = terminal {
                (None, found.state, found.error, None)
            } else {
                self.reconcile(chat)?;
                let turn: Option<(u64, String, Option<String>)> = self
                    .db
                    .query_row(
                        "SELECT number,state,error FROM turns WHERE chat=? AND number=?",
                        params![held, number],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .optional()
                    .map_err(db_err)?;
                if let Some((number, state, why)) = turn {
                    (Some(number), state, why, None)
                } else {
                    let state = match self.run_outcome(&run)? {
                        Some(outcome) => outcome,
                        None => {
                            let wait = self.start_wait(&run, own_worktree)?;
                            cancel::unstarted(created_ms, error.is_some(), wait).to_owned()
                        }
                    };
                    (None, state, error, None)
                }
            };
            rows.push(Recorded {
                run: Run {
                    id: run.parse().map_err(io::Error::other)?,
                    in_terminal: self.runs_in_terminal(&run)?,
                    session,
                    chat,
                    slot_ms,
                    created_ms,
                    turn,
                    state,
                    error,
                    bot: bot.parse().map_err(io::Error::other)?,
                    workspace: PathBuf::from(serde_json::from_slice::<OsString>(&cwd)?),
                },
                canceled_at,
            });
        }
        Ok((rows, more))
    }

    /// Admit only this schedule, once for the same request, without its precheck
    /// as in Orca, and return the run's ID. The regular next slot is unchanged. A due or paused scheduler must be handled first.
    pub fn run_schedule_once(
        &self,
        saved: &Schedule,
        request: Uuid,
        worker: &Path,
    ) -> io::Result<Uuid> {
        self.sample_scheduler_pressure()?;
        let paused = self.scheduler_status()?.is_some();
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let current = self.checked_schedule(saved)?;
        // A run that is no longer in the history has no bot any more.
        let old: Option<(String, String, Option<String>)> = tx
            .query_row(
                "SELECT m.schedule,ltrim(m.chat,'-'),w.bot FROM manual_schedule_runs m LEFT JOIN bot_work w ON w.chat=m.chat WHERE m.request=?",
                [request.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?,r.get(2)?)),
            )
            .optional()
            .map_err(db_err)?;
        let id = saved.id.to_string();
        if let Some((schedule, chat, owner)) = old {
            if schedule != id || owner.is_some_and(|owner| owner != current.bot.to_string()) {
                return Err(invalid("Request ID belongs to a different schedule"));
            }
            return chat.parse().map_err(io::Error::other);
        }
        let bot = self.bot(current.bot)?;
        bot.check_active()?;
        let at = now();
        let blocked: bool = tx
            .query_row("SELECT EXISTS(SELECT 1 FROM scheduler_blocked)", [], |r| {
                r.get(0)
            })
            .map_err(db_err)?;
        if paused
            || blocked
            || !current.enabled
            || current.next_ms <= at
            || self.prior_job_active(&id, at)?
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Schedule is disabled, paused, due or busy",
            ));
        }
        self.free_conversation(&current)?;
        bot.provider.executable()?;
        let (chat, worktree) = self.reserve_run(&current, at, false)?;
        tx.execute(
            "INSERT INTO manual_schedule_runs VALUES(?,?,?)",
            params![request.to_string(), id, chat.to_string()],
        )
        .map_err(db_err)?;
        let reservation = self.capture_reservation(current.id, chat);
        tx.commit().map_err(db_err)?;
        self.start_run(chat, &current.prompt, worker, reservation, worktree)?;
        Ok(chat)
    }
}
