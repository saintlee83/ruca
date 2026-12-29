//! Orca's missed-run grace, precheck and extra agent arguments of an automation.
//!
//! Only this computer's owner sets them, in the desktop or `ruca-session bot`. A paired
//! client has no request that carries them, and pausing or resuming leaves them alone.
use super::*;
#[cfg(test)]
mod tests;

/// How late past its grace a run may still start, as in Orca.
const LATE_START_TOLERANCE_MS: u64 = 2 * 60 * 1000;
/// What a precheck may take beyond its timeout: to start, to stop, and until the next pass
/// of the scheduler sees its result.
const CHECK_MARGIN_MS: u64 = 75_000;
pub const MAX_PRECHECK_SECONDS: u32 = 600;
const MAX_PRECHECK_BYTES: usize = 16 * 1024;
pub(super) const MISSED: &str = "This run could not start within its missed-run grace, for example because Ruca was closed, the computer was asleep, automations were paused or the run before it still worked.";
pub(super) const CHANGED: &str = "The automation changed before this run could launch.";

/// A run that can go on: its chat, its schedule, its branch, its time, whether its precheck comes
/// next, and whether its setup ended just now and how long ago.
type CheckedRow = (String, String, Option<String>, u64, bool, (bool, bool));

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Precheck {
    pub command: String,
    pub timeout_seconds: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Options {
    /// A schedule saved before this setting has none: its latest missed run always starts.
    #[serde(
        rename = "missed_run_grace_minutes",
        skip_serializing_if = "Option::is_none"
    )]
    pub grace_minutes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub precheck: Option<Precheck>,
    #[serde(rename = "extra_agent_args", skip_serializing_if = "Option::is_none")]
    pub extra_args: Option<String>,
    /// Orca's Reuse: a run continues the last run's conversation instead of starting one.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub reuse_session: bool,
    /// Orca's Open in Terminal: a run starts its agent in a terminal instead of in a chat.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub terminal: bool,
    /// Orca's setup for each new workspace. Only this computer's owner allows one, in the editor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup: Option<Setup>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            grace_minutes: Some(720),
            precheck: None,
            extra_args: None,
            reuse_session: false,
            terminal: false,
            setup: None,
        }
    }
}

impl Options {
    pub(super) fn missed(&self, slot: u64, at: u64) -> bool {
        self.grace_minutes.is_some_and(|minutes| {
            at.saturating_sub(slot) > u64::from(minutes) * 60_000 + LATE_START_TOLERANCE_MS
        })
    }

    fn validate(&self, provider: Provider) -> io::Result<()> {
        if let Some(precheck) = &self.precheck {
            if precheck.command.trim().is_empty()
                || precheck.command.len() > MAX_PRECHECK_BYTES
                || precheck.command.contains('\0')
            {
                return Err(invalid("Enter a precheck command of up to 16 KB."));
            }
            if !(1..=MAX_PRECHECK_SECONDS).contains(&precheck.timeout_seconds) {
                return Err(invalid("The precheck timeout must be 1 to 600 seconds."));
            }
        }
        if self.reuse_session && self.extra_args.is_some() {
            return Err(invalid(
                "Extra arguments require a fresh session for every run.",
            ));
        }
        if self.terminal && !crate::agent_report::tells(provider.name()) {
            return Err(invalid(crate::agent_report::UNTOLD));
        }
        extra_args::check(provider, self.extra_args.as_deref().unwrap_or_default())
    }
}

/// An earlier Ruca would run these automations without their precheck or arguments. For it
/// they stay disabled in both tables it knows, and the triggers refuse to enable them, as for
/// New run mode. `schedule_options.enabled` then has the real state; otherwise it is NULL.
/// `schedule_settings` is a new view because an earlier Ruca reads its own `schedule_states`.
pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS schedule_options(
            schedule TEXT PRIMARY KEY, grace_minutes INTEGER, precheck TEXT, precheck_seconds INTEGER,
            extra_args TEXT, enabled INTEGER);
         CREATE TABLE IF NOT EXISTS schedule_run_options(
            chat TEXT PRIMARY KEY, schedule TEXT NOT NULL, extra_args TEXT, branch TEXT,
            precheck TEXT, precheck_seconds INTEGER, state TEXT, stdout TEXT, stderr TEXT);
         CREATE INDEX IF NOT EXISTS schedule_run_states ON schedule_run_options(state);
         CREATE TRIGGER IF NOT EXISTS schedule_options_guard BEFORE UPDATE OF enabled ON bot_schedules
            WHEN NEW.enabled<>0 AND EXISTS(SELECT 1 FROM schedule_options WHERE schedule=NEW.id AND enabled IS NOT NULL)
            BEGIN SELECT RAISE(ABORT,'This automation has a precheck or extra arguments. Update Ruca to manage it.'); END;
         CREATE TRIGGER IF NOT EXISTS schedule_options_worktree_guard BEFORE UPDATE OF enabled ON schedule_worktrees
            WHEN NEW.enabled<>0 AND EXISTS(SELECT 1 FROM schedule_options WHERE schedule=NEW.schedule AND enabled IS NOT NULL)
            BEGIN SELECT RAISE(ABORT,'This automation has a precheck or extra arguments. Update Ruca to manage it.'); END;
         CREATE TRIGGER IF NOT EXISTS schedule_options_removed AFTER DELETE ON bot_schedules BEGIN
            DELETE FROM schedule_options WHERE schedule=OLD.id;
            UPDATE schedule_run_options SET state='canceled'
             WHERE schedule=OLD.id AND state IN ('waiting','running','passed'); END;
         CREATE VIEW IF NOT EXISTS schedule_settings AS
            SELECT s.id,s.bot,s.name,s.prompt,s.interval_ms,s.expression,s.timezone,s.next_ms,s.created,
                   COALESCE(o.enabled,w.enabled,s.enabled) AS enabled,w.schedule IS NOT NULL AS new_run,w.base,
                   o.grace_minutes,o.precheck,o.precheck_seconds,o.extra_args
            FROM bot_schedules s LEFT JOIN schedule_worktrees w ON w.schedule=s.id
            LEFT JOIN schedule_options o ON o.schedule=s.id;",
    )
    .map_err(db_err)
}

impl Chats {
    /// Replaces the run options of a time schedule and nothing else.
    pub fn set_schedule_options(&self, id: Uuid, options: &Options) -> io::Result<Schedule> {
        self.replace_options(id, options, false)
    }

    /// A command-line change waits for review, including one to a bot's automation.
    pub fn propose_schedule_options(&self, id: Uuid, options: &Options) -> io::Result<Schedule> {
        self.replace_options(id, options, true)
    }

    fn replace_options(&self, id: Uuid, options: &Options, proposed: bool) -> io::Result<Schedule> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let job = self.schedule_by_id(id)?;
        if job.options != *options {
            // Look around has no row on the Automations page to review or switch on.
            if proposed
                && self
                    .look_schedule(job.bot)?
                    .is_some_and(|look| look.id == id)
            {
                return Err(invalid("Change Look around in the bot's settings."));
            }
            let enabled = job.enabled && !proposed;
            self.store_definition(id, job.bot, job.new_run.as_ref(), options, enabled)?;
            if proposed {
                self.propose(id, false)?;
            }
        }
        let saved = self.schedule_by_id(id)?;
        tx.commit().map_err(db_err)?;
        Ok(saved)
    }

    /// Record the prompt, options, originating chat and proposal in one transaction.
    pub fn propose_bot_schedule(
        &self,
        options: &Options,
        create: impl FnOnce(&Self) -> io::Result<Uuid>,
    ) -> io::Result<Uuid> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let id = create(self)?;
        let job = self.schedule_by_id(id)?;
        self.store_definition(id, job.bot, job.new_run.as_ref(), options, false)?;
        self.propose(id, true)?;
        tx.commit().map_err(db_err)?;
        Ok(id)
    }

    /// Everything about a schedule outside its `bot_schedules` row.
    pub(super) fn store_definition(
        &self,
        id: Uuid,
        bot: Uuid,
        new_run: Option<&NewRun>,
        options: &Options,
        enabled: bool,
    ) -> io::Result<()> {
        let bot = local::BotTarget::capture(&self.bot(bot)?)?;
        options.validate(bot.provider)?;
        if options.terminal && !bot.is_workspace_helper() {
            // The bot's role and memory are of its conversations.
            return Err(invalid("A bot's automations run in a chat."));
        }
        if options.reuse_session && new_run.is_some() {
            return Err(invalid(
                "New run starts a fresh session every time. Choose a workspace to reuse one.",
            ));
        }
        if let Some(setup) = &options.setup {
            setup.check(&bot.cwd, new_run.is_some())?;
        }
        let key = id.to_string();
        self.store_reuse(&key, options.reuse_session)?;
        self.store_terminal(&key, options.terminal)?;
        for table in ["schedule_options", "schedule_setups"] {
            self.db
                .execute(&format!("DELETE FROM {table} WHERE schedule=?"), [&key])
                .map_err(db_err)?;
        }
        self.store_new_run(id, new_run, enabled)?;
        let guarded = options.precheck.is_some() || options.extra_args.is_some();
        if guarded {
            for sql in [
                "UPDATE bot_schedules SET enabled=0 WHERE id=?",
                "UPDATE schedule_worktrees SET enabled=0 WHERE schedule=?",
            ] {
                self.db.execute(sql, [&key]).map_err(db_err)?;
            }
        }
        let precheck = options.precheck.as_ref();
        self.db
            .execute(
                "INSERT INTO schedule_options(schedule,grace_minutes,precheck,precheck_seconds,extra_args,enabled)
                 VALUES(?,?,?,?,?,?)",
                params![
                    key,
                    options.grace_minutes,
                    precheck.map(|p| &p.command),
                    precheck.map(|p| p.timeout_seconds),
                    options.extra_args,
                    guarded.then_some(enabled)
                ],
            )
            .map_err(db_err)?;
        self.store_setup(&key, options.setup.as_ref(), enabled)
    }

    /// What a claimed run keeps, whatever happens to its automation later.
    pub(super) fn store_run_options(
        &self,
        job: &Schedule,
        chat: Uuid,
        branch: Option<&str>,
        scheduled: bool,
    ) -> io::Result<()> {
        // Run now is a test of the automation or an exception to its condition.
        let precheck = job.options.precheck.as_ref().filter(|_| scheduled);
        if precheck.is_none() && job.options.extra_args.is_none() && job.options.setup.is_none() {
            return Ok(());
        }
        self.reserve_setup(job, chat)?;
        self.db
            .execute(
                "INSERT INTO schedule_run_options(chat,schedule,extra_args,branch,precheck,precheck_seconds,state)
                 VALUES(?,?,?,?,?,?,?)",
                params![
                    chat.to_string(),
                    job.id.to_string(),
                    job.options.extra_args,
                    branch,
                    precheck.map(|p| &p.command),
                    precheck.map(|p| p.timeout_seconds),
                    precheck.map(|_| "waiting")
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Caller holds the transaction that moves the schedule past this slot.
    pub(super) fn record_missed_run(&self, job: &Schedule, slot: u64) -> io::Result<()> {
        let chat = self
            .insert_task(&self.bot(job.bot)?, &job.name)?
            .to_string();
        let id = job.id.to_string();
        for (sql, values) in [
            (
                "INSERT INTO scheduled_work(chat,schedule,slot) VALUES(?,?,?)",
                params![chat, id, slot],
            ),
            (
                "INSERT INTO schedule_run_options(chat,schedule,state) VALUES(?,?,?)",
                params![chat, id, "skipped_missed"],
            ),
            (
                "UPDATE bot_work SET error=?2 WHERE chat=?1",
                params![chat, MISSED],
            ),
        ] {
            self.db.execute(sql, values).map_err(db_err)?;
        }
        self.forget_old_runs(&id)
    }

    /// Prechecks and setups of this schedule stop, and runs waiting for one never start.
    pub(super) fn cancel_prechecks(&self, schedule: &str) -> io::Result<()> {
        const PENDING: &str = "state IN ('waiting','running','passed','deferred')";
        self.cancel_schedule_setups(schedule)?;
        self.db
            .execute(
                &format!(
                    "UPDATE bot_work SET error=? WHERE chat IN (
                        SELECT chat FROM schedule_run_options WHERE schedule=? AND {PENDING})"
                ),
                [CHANGED, schedule],
            )
            .map_err(db_err)?;
        self.db
            .execute(
                &format!("UPDATE schedule_run_options SET state='canceled' WHERE schedule=? AND {PENDING}"),
                [schedule],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Claims a run whose precheck passed or whose setup ended well. A run is claimed here once
    /// for each of these, also after a restart.
    pub(super) fn claim_checked(&self) -> io::Result<Option<Claim>> {
        let at = now();
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let checked = tx
            .prepare(
                "SELECT r.chat,r.schedule,r.branch,sw.slot,
                    r.state IS 'deferred' AND r.precheck IS NOT NULL AND r.stdout IS NULL,
                    u.state IS 'passed',COALESCE(u.since+?1<?2,0)
                 FROM schedule_run_options r JOIN scheduled_work sw ON sw.chat=r.chat
                 JOIN bot_work w ON w.chat=r.chat JOIN schedule_definitions s ON s.id=r.schedule
                 LEFT JOIN schedule_run_setups u ON u.chat=r.chat
                 WHERE r.chat IN (SELECT chat FROM schedule_run_options WHERE state IN ('deferred','passed')
                        UNION ALL SELECT chat FROM schedule_run_setups WHERE state='passed')
                   AND (r.state='deferred' OR u.state='passed'
                        OR r.state='passed' AND w.created+r.precheck_seconds*1000+?1>?2)
                   AND s.enabled=1 AND NOT EXISTS(SELECT 1 FROM scheduler_blocked)
                 ORDER BY sw.slot",
            )
            .map_err(db_err)?
            .query_map(params![CHECK_MARGIN_MS, at], |r| {
                let ahead = (r.get(5)?, r.get(6)?);
                let row = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, ahead);
                Ok((r.get::<_, String>(1)?, r.get::<_, u64>(3)?, row))
            })
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?;
        let claim = self.first_claim(checked, |row| self.claim_continued(row, at))?;
        tx.commit().map_err(db_err)?;
        Ok(claim)
    }

    /// The next step of a run, unless it waits longer or is skipped now. Caller holds the transaction.
    fn claim_continued(
        &self,
        (id, schedule, branch, slot_ms, precheck, (set_up, late)): CheckedRow,
        at: u64,
    ) -> io::Result<Option<Claim>> {
        let job = self.schedule_by_id(schedule.parse().map_err(io::Error::other)?)?;
        if set_up {
            self.setup_done(&id)?;
        }
        // Its time does not count towards the grace, but what passed until now does.
        if !self.ready_to_continue(&job, &id, slot_ms, at, set_up && late)? {
            return Ok(None);
        }
        self.db
            .execute(
                "UPDATE schedule_run_options SET state=iif(?2,'waiting','started') WHERE chat=?1",
                params![id, precheck],
            )
            .map_err(db_err)?;
        if precheck {
            // The pause does not count towards the time the check may take.
            self.db
                .execute(
                    "UPDATE bot_work SET created=?2 WHERE chat=?1",
                    params![id, at],
                )
                .map_err(db_err)?;
        }
        let chat: Uuid = id.parse().map_err(io::Error::other)?;
        // An edit cancels the precheck, so this is still the definition the slot was claimed with.
        let worktree = job
            .new_run
            .zip(branch)
            .map(|(new_run, branch)| -> io::Result<new_run::Planned> {
                Ok(new_run::Planned {
                    project: self.bot(job.bot)?.cwd,
                    branch,
                    path: self.info(chat)?.cwd,
                    base: new_run.base,
                })
            })
            .transpose()?;
        Ok(Some(Claim {
            reservation: Some(self.capture_reservation(job.id, chat)),
            dispatch: Dispatch {
                schedule: job.id,
                slot_ms,
                event: None,
                chat: Some(chat),
                error: None,
            },
            prompt: job.prompt,
            worktree,
            precheck,
        }))
    }

    /// Whether a precheck or a setup still runs or its run waits to go on, so the next pass should be
    /// soon. One that cannot be read does not go on.
    pub fn precheck_pending(&self) -> io::Result<bool> {
        if self.setup_pending()? {
            return Ok(true);
        }
        let runs = |states| -> io::Result<Vec<(String, String)>> {
            self.db
                .prepare(&format!(
                    "SELECT r.chat,r.schedule FROM schedule_run_options r JOIN bot_work w ON w.chat=r.chat
                     WHERE r.state IN ({states}) AND w.created+r.precheck_seconds*1000+?>?
                     AND NOT EXISTS(SELECT 1 FROM scheduler_blocked)"
                ))
                .map_err(db_err)?
                .query_map(params![CHECK_MARGIN_MS, now()], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .map_err(db_err)?
                .collect::<rusqlite::Result<_>>()
                .map_err(db_err)
        };
        Ok(!runs("'waiting','running'")?.is_empty() || self.any_readable(runs("'passed'")?)?)
    }

    /// How long a claimed run may take until its agent starts.
    pub(in crate::chat) fn start_wait(&self, chat: &str, own_worktree: bool) -> io::Result<u64> {
        if self.deferred(chat)? || self.setup_holds(chat)? {
            return Ok(u64::MAX);
        }
        let precheck: Option<u64> = self
            .db
            .query_row(
                "SELECT precheck_seconds*1000 FROM schedule_run_options WHERE chat=? AND precheck_seconds IS NOT NULL",
                [chat],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        Ok(new_run::start_wait(own_worktree) + precheck.map_or(0, |ms| ms + CHECK_MARGIN_MS))
    }

    /// The state of a run that ended before an agent could start.
    pub(in crate::chat) fn run_outcome(&self, chat: &str) -> io::Result<Option<String>> {
        self.db
            .query_row(
                "SELECT state FROM schedule_run_options WHERE chat=?
                 AND state IN ('skipped_precheck','skipped_missed','canceled')",
                [chat],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)
    }

    /// The precheck's last output, errors first as in Orca. For this computer's owner only.
    pub fn precheck_output(&self, chat: Uuid) -> io::Result<Option<String>> {
        let output = self
            .db
            .query_row(
                "SELECT stderr,stdout FROM schedule_run_options WHERE chat=?",
                [chat.to_string()],
                |r| Ok([r.get(0)?, r.get(1)?]),
            )
            .optional()
            .map_err(db_err)?;
        Ok(output.and_then(precheck::shown))
    }

    /// The conversation goes on with the arguments its run started with.
    pub(in crate::chat) fn run_extra_args(
        &self,
        chat: &str,
        provider: Provider,
    ) -> io::Result<Vec<extra_args::Extra>> {
        let text: Option<String> = self
            .db
            .query_row(
                "SELECT extra_args FROM schedule_run_options WHERE chat=?",
                [chat],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?
            .flatten();
        extra_args::parse(provider, text.as_deref().unwrap_or_default())
    }
}
