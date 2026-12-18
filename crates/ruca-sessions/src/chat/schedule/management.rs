//! Preview, plan and inspect one time-based job without advancing the scheduler.
use super::{Calendar, Chats, Schedule, Uuid, db_err, invalid, io, now, params};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior};
use serde_json::{Value, json};
use std::path::Path;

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
        let timestamp = jiff::Timestamp::from_millisecond(at as i64).map_err(io::Error::other)?;
        times.push(json!({"atMs":at,"utc":timestamp.to_string()}));
    }
    Ok(json!({"timezone":rule.timezone(),"occurrences":times}))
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
            self.schedule_by_id(id)?;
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

    pub fn schedule_runs(&self, id: Uuid, before: Option<u64>, limit: u16) -> io::Result<Value> {
        if !(1..=100).contains(&limit) {
            return Err(invalid("Choose a page of 1 to 100 runs"));
        }
        self.schedule_by_id(id)?;
        let entries = {
            let mut q=self.db.prepare("SELECT sw.slot,sw.chat,w.error IS NOT NULL,w.created FROM scheduled_work sw JOIN bot_work w ON w.chat=sw.chat
                WHERE sw.schedule=?1 AND (?2 IS NULL OR sw.slot<?2) ORDER BY sw.slot DESC LIMIT ?3").map_err(db_err)?;
            q.query_map(params![id.to_string(), before, limit + 1], |r| {
                Ok((
                    r.get::<_, u64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, bool>(2)?,
                    r.get::<_, u64>(3)?,
                ))
            })
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?
        };
        let more = entries.len() > usize::from(limit);
        let mut rows = Vec::new();
        for (slot, chat, failed, created) in entries.into_iter().take(usize::from(limit)) {
            let chat = chat.parse().map_err(io::Error::other)?;
            self.reconcile(chat)?;
            let turn: Option<(u64, String)> = self
                .db
                .query_row(
                    "SELECT number,state FROM turns WHERE chat=? ORDER BY number LIMIT 1",
                    [chat.to_string()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(db_err)?;
            let state = turn.as_ref().map(|(_, s)| s.as_str()).unwrap_or(if failed {
                "failed"
            } else if now().saturating_sub(created) > crate::START_WAIT.as_millis() as u64 {
                "interrupted"
            } else {
                "queued"
            });
            rows.push(
                json!({"slotMs":slot,"chat":chat,"turn":turn.as_ref().map(|t|t.0),"state":state}),
            );
        }
        Ok(json!({"runs":rows,"nextBefore":if more{rows.last().map(|v|&v["slotMs"])}else{None}}))
    }

    /// Admit only this schedule, once for the same request. The regular next
    /// slot is unchanged. A due or paused scheduler must be handled first.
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
        tx.execute_batch("CREATE TABLE IF NOT EXISTS manual_schedule_runs(request TEXT PRIMARY KEY,schedule TEXT NOT NULL,chat TEXT UNIQUE NOT NULL)").map_err(db_err)?;
        let old: Option<(String, String)> = tx
            .query_row(
                "SELECT schedule,chat FROM manual_schedule_runs WHERE request=?",
                [request.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        let id = saved.id.to_string();
        if let Some((schedule, chat)) = old {
            if schedule != id {
                return Err(invalid("Request ID belongs to a different schedule"));
            }
            return chat.parse().map_err(io::Error::other);
        }
        let current = self.schedule_by_id(saved.id)?;
        let at = now();
        if saved.bot != current.bot || saved.prompt != current.prompt || saved.name != current.name
        {
            return Err(invalid("Schedule changed"));
        }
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
        let bot = self.bot(current.bot)?;
        bot.provider.executable()?;
        let chat = self.insert_task(&bot, &current.name)?;
        tx.execute(
            "INSERT INTO scheduled_work(schedule,slot,chat) VALUES(?,?,?)",
            params![id, at, chat.to_string()],
        )
        .map_err(db_err)?;
        tx.execute(
            "INSERT INTO manual_schedule_runs VALUES(?,?,?)",
            params![request.to_string(), id, chat.to_string()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        self.submit_task(chat, &current.prompt, worker, Some(current.id))?;
        Ok(chat)
    }
}
