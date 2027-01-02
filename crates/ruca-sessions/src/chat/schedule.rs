//! Local interval and calendar jobs. Each claimed slot owns one durable chat before dispatch.
use super::{bots::by_hand::WAITS, *};
mod calendar;
pub mod cancel;
pub(super) mod extra_args;
pub mod flags;
mod keep_runs;
pub mod local;
mod local_zone;
pub mod look_around;
mod management;
pub(super) mod new_run;
mod news;
pub mod options;
pub(crate) mod precheck;
mod proposed;
mod reuse;
pub mod setup;
mod terminal;
pub mod tidy_up;
pub use management::{Run, SchedulePlan, preview_calendar, utc};
pub(crate) mod guard;
pub(crate) mod pressure;
use calendar::Calendar;
pub use extra_args::check as check_extra_args;
pub use guard::{Pause, PauseReason};
pub use new_run::NewRun;
pub use news::{Trouble, What};
pub use options::{Options, Precheck};
pub use precheck::ended as child_ended;
pub use proposed::{Proposed, SWITCH_ON};
pub use reuse::ChatRun;
pub use setup::{RunSetup, Setup};
pub(super) use terminal::Prepare;
pub use terminal::WaitingRun;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Schedule {
    pub id: Uuid,
    pub bot: Uuid,
    pub name: String,
    pub prompt: String,
    /// Local copies are excluded from schedule RPCs.
    #[serde(skip)]
    pub files: Vec<copies::Saved>,
    #[serde(skip)]
    pub files_need_review: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub every_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schedule: Option<String>,
    /// The zone its owner named. A calendar schedule without one follows this computer's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    pub next_ms: u64,
    pub enabled: bool,
    /// Set while it waits for its user, who has not switched on what the command line wrote.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposed: Option<Proposed>,
    pub last_chat: Option<Uuid>,
    /// Set when every run gets a worktree of its own instead of the bot's workspace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_run: Option<NewRun>,
    #[serde(flatten)]
    pub options: Options,
}

#[derive(Serialize)]
pub struct Dispatch {
    pub schedule: Uuid,
    pub slot_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<events::Event>,
    pub chat: Option<Uuid>,
    pub error: Option<String>,
}
impl Dispatch {
    /// Why this automation does not start, if what is stored of it or its bot cannot be read. It
    /// has no run and stays due, and the others go on.
    pub fn unread(&self) -> Option<&str> {
        self.error.as_deref().filter(|_| self.chat.is_none())
    }
}
/// The id of a schedule that is due, its interval, its next time, its rule and the zone of that.
type DueRow = (String, Option<u64>, u64, Option<String>, Option<String>);
struct Claim {
    dispatch: Dispatch,
    prompt: String,
    reservation: Option<bots::resend::Reservation>,
    worktree: Option<new_run::Planned>,
    /// Its precheck comes first. The run is claimed again once that passes.
    precheck: bool,
}

impl Claim {
    fn unread(schedule: &str, slot_ms: u64, error: io::Error) -> Self {
        Self {
            dispatch: Dispatch {
                // Its ID can be what cannot be read.
                schedule: schedule.parse().unwrap_or_default(),
                slot_ms,
                event: None,
                chat: None,
                error: Some(error.to_string()),
            },
            prompt: String::new(),
            reservation: None,
            worktree: None,
            precheck: false,
        }
    }
}

/// Whether the database itself failed, and not what one of its rows holds.
fn of_database(e: &io::Error) -> bool {
    use rusqlite::ErrorCode::*;
    let Some(e) = e.get_ref() else { return false };
    if e.is::<ChatTrouble>() {
        return true;
    }
    matches!(
        e.downcast_ref()
            .and_then(rusqlite::Error::sqlite_error_code),
        Some(
            DatabaseBusy
                | DatabaseLocked
                | DiskFull
                | SystemIoFailure
                | DatabaseCorrupt
                | NotADatabase
                | ReadOnly
                | CannotOpen
                | OutOfMemory
        )
    )
}

/// How far a clock is corrected in passing. A schedule that waits longer than its cadence allows by
/// more than this was planned by a clock that has been set back since.
const CLOCK_SLACK_MS: u64 = 60_000;
/// No two time zones are further apart.
const ZONES_APART_MS: u64 = 26 * 60 * 60 * 1000;

/// Whether the database has what [`added_schema`] adds.
pub(super) fn has_added(db: &Connection) -> io::Result<bool> {
    let ready = db
        .query_row(
            "SELECT count(*)=60 FROM sqlite_master WHERE name IN
             ('ended_unstarted_runs','bot_item_close_guard','schedule_run_turns',
              'bot_group_answers_seen','chat_prompt_cache','bot_look_suggestions',
              'bot_look_sources','look_sources_removed','bot_skill_projects','skill_projects_removed',
              'owner_file_copies','item_copy_removed','schedule_copy_removed',
              'schedule_copy_reviews','schedule_copy_review_removed','schedule_copy_destinations',
              'bot_memory_chats','bot_look_seen','bot_settings','bot_look_chats','chat_asks',
              'chat_async_questions','chat_async_current','chat_async_turn_removed','chat_async_chat_removed',
              'chat_plans','chat_steers','chat_mcp_servers','chat_rewinds','chat_subagent_stops',
              'bot_tidy_ups','bot_tools','forget_chat_answers','chat_file_snapshots',
              'chat_extra_snapshots','chat_extra_snapshots_removed',
              'chat_dock_cleared','run_chats','schedule_terminal_runs','schedule_terminal_sessions',
              'turns_finished','schedule_local_zones','chat_forks','chat_options_fast',
              'bot_settings_fast','chat_tool_outputs','chat_turn_retries','chat_rewind_undos',
              'chat_cli_sessions','schedule_run_setups','turns_steered','chat_unsent_files',
              'chat_unsent_file_gone','chat_by_hand','chat_by_hand_reworded','chats_of_folder',
              'chat_sent_drafts','schedule_proposals','schedule_terminal_roles','terminal_role_removed')",
            [],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    Ok(ready)
}

/// What automations, bot items, group rooms and chats gained without a new schema version, which would
/// lock out an earlier Ruca.
pub(super) fn added_schema(db: &Connection) -> io::Result<()> {
    // One commit for all of it: each waits for the disk.
    let tx =
        rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate).map_err(db_err)?;
    new_run::schema(&tx)?;
    options::schema(&tx)?;
    terminal::schema(&tx)?;
    reuse::schema(&tx)?;
    setup::schema(&tx)?;
    proposed::schema(&tx)?;
    local_zone::schema(&tx)?;
    super::items::guard::schema(&tx)?;
    super::groups::seen::schema(&tx)?;
    super::idle_compaction::schema(&tx)?;
    look_around::schema(&tx)?;
    tidy_up::schema(&tx)?;
    super::bots::made_in::schema(&tx)?;
    super::bots::by_hand::schema(&tx)?;
    super::asks::schema(&tx)?;
    super::plans::schema(&tx)?;
    super::options::schema(&tx)?;
    super::queued::steers::schema(&tx)?;
    super::subagents::stops::schema(&tx)?;
    super::subagents::dock::schema(&tx)?;
    super::mcp_servers::schema(&tx)?;
    super::async_questions::schema(&tx)?;
    super::bots::settings::schema(&tx)?;
    super::bots::own_tools::schema(&tx)?;
    super::bots::own_skills::projects::schema(&tx)?;
    super::rewind::schema(&tx)?;
    super::outputs::schema(&tx)?;
    super::retries::schema(&tx)?;
    super::attachments::added(&tx)?;
    super::copies::schema(&tx)?;
    super::sent_drafts::schema(&tx)?;
    // A window asks every few seconds which turns finished. Without it each look reads every
    // turn ever stored, as the time stands behind the steps in a row.
    // `chats_of_folder`: without it a look at one folder's chats goes through those of all others.
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS turns_finished ON turns(finished);
         CREATE INDEX IF NOT EXISTS chats_of_folder ON chats(cwd,created);",
    )
    .map_err(db_err)?;
    tx.commit().map_err(db_err)
}

pub(super) fn initialize(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    let (legacy,current) = tx.query_row(
        "SELECT count(*),count(*) FILTER (WHERE name='expression') FROM pragma_table_info('bot_schedules')",
        [],
        |row| Ok((row.get::<_, i64>(0)? > 0, row.get::<_, i64>(1)? > 0)),
    )?;
    if !current {
        if legacy {
            tx.execute_batch("ALTER TABLE bot_schedules RENAME TO interval_schedules_v1;")?;
        }
        tx.execute_batch(
            "CREATE TABLE bot_schedules (
            id TEXT PRIMARY KEY, bot TEXT NOT NULL, name TEXT NOT NULL, prompt TEXT NOT NULL,
            interval_ms INTEGER CHECK(interval_ms>=1000), expression TEXT, timezone TEXT,
            next_ms INTEGER NOT NULL, enabled INTEGER NOT NULL, created INTEGER NOT NULL,
            CHECK ((interval_ms IS NOT NULL AND expression IS NULL AND timezone IS NULL)
                OR (interval_ms IS NULL AND expression IS NOT NULL AND timezone IS NOT NULL))
        );",
        )?;
        if legacy {
            tx.execute_batch("INSERT INTO bot_schedules(id,bot,name,prompt,interval_ms,next_ms,enabled,created)
                SELECT id,bot,name,prompt,interval_ms,next_ms,enabled,created FROM interval_schedules_v1;
                DROP TABLE interval_schedules_v1;")?;
        }
        tx.execute_batch("CREATE INDEX schedules_due ON bot_schedules(enabled,next_ms);")?;
    }
    Ok(())
}

enum Cadence {
    Interval(u64),
    Calendar { expression: String, rule: Calendar },
}

impl Cadence {
    fn stored(
        interval: Option<u64>,
        expression: Option<String>,
        zone: Option<String>,
    ) -> io::Result<Self> {
        match (interval, expression, zone) {
            (Some(n), None, None) if n >= 1000 => Ok(Self::Interval(n)),
            (None, Some(expression), Some(zone)) => {
                let rule = Calendar::parse(&expression, Some(&zone))?;
                Ok(Self::Calendar { expression, rule })
            }
            _ => Err(invalid("invalid stored schedule cadence")),
        }
    }

    fn next(&self, at: u64) -> io::Result<u64> {
        match self {
            Self::Interval(step) => at
                .checked_add(*step)
                .ok_or_else(|| invalid("schedule timestamp overflow")),
            Self::Calendar { rule, .. } => rule.next(at),
        }
    }
}

impl Chats {
    /// Set or inspect the profile-wide pause on new schedule and event claims.
    pub fn scheduler_pause(&self, paused: Option<bool>) -> io::Result<Option<u64>> {
        let state = match paused {
            None => self.scheduler_status()?,
            Some(true) => Some(self.pause_scheduler()?),
            Some(false) => {
                self.resume_scheduler_state()?;
                None
            }
        };
        Ok(state.map(|s| s.since))
    }
    pub fn resume_scheduler(&self) -> io::Result<Option<u64>> {
        Ok(self.resume_scheduler_state()?.map(|s| s.since))
    }

    pub fn schedule(
        &self,
        bot: Uuid,
        saved: &str,
        every_seconds: u64,
        start_now: bool,
        enabled: bool,
    ) -> io::Result<Uuid> {
        if !(1..=366 * 24 * 3600).contains(&every_seconds) {
            return Err(invalid("schedule interval must be 1 second to 366 days"));
        }
        self.insert_schedule(
            bot,
            saved,
            Cadence::Interval(every_seconds * 1000),
            start_now,
            enabled,
        )
    }

    pub fn schedule_calendar(
        &self,
        bot: Uuid,
        saved: &str,
        expression: &str,
        timezone: Option<&str>,
        enabled: bool,
    ) -> io::Result<Uuid> {
        let rule = Calendar::parse(expression, timezone)?;
        let id = self.insert_schedule(
            bot,
            saved,
            Cadence::Calendar {
                expression: expression.trim().into(),
                rule,
            },
            false,
            enabled,
        )?;
        self.store_local_zone(&id.to_string(), timezone.is_none())?;
        Ok(id)
    }

    fn insert_schedule(
        &self,
        bot: Uuid,
        saved: &str,
        cadence: Cadence,
        start_now: bool,
        enabled: bool,
    ) -> io::Result<Uuid> {
        let prompt = self.saved_prompt(bot, saved)?;
        let id = Uuid::new_v4();
        let created = now();
        let next = if start_now {
            created
        } else {
            cadence.next(created)?
        };
        let (interval, expression, zone) = match &cadence {
            Cadence::Interval(step) => (Some(*step), None, None),
            Cadence::Calendar { expression, rule } => {
                (None, Some(expression.as_str()), Some(rule.timezone()))
            }
        };
        self.db.execute(
            "INSERT INTO bot_schedules(id,bot,name,prompt,interval_ms,expression,timezone,next_ms,enabled,created)
             VALUES(?,?,?,?,?,?,?,?,?,?)",
            params![id.to_string(),bot.to_string(),saved,prompt,interval,expression,zone,next,enabled,created],
        ).map_err(db_err)?;
        self.store_definition(id, bot, None, &Options::default(), enabled)?;
        Ok(id)
    }

    pub fn set_schedule_enabled(&self, id: Uuid, enabled: bool) -> io::Result<()> {
        self.set_schedule_state(id, enabled, None)
    }

    pub fn set_reviewed_schedule_enabled(
        &self,
        expected: &Schedule,
        enabled: bool,
    ) -> io::Result<()> {
        self.set_schedule_state(expected.id, enabled, Some(expected))
    }

    fn set_schedule_state(
        &self,
        id: Uuid,
        enabled: bool,
        expected: Option<&Schedule>,
    ) -> io::Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if let Some(expected) = expected {
            self.checked_schedule(expected)?;
        }
        self.store_state(id, enabled)?;
        tx.commit().map_err(db_err)
    }

    /// Caller holds the transaction.
    fn store_state(&self, id: Uuid, enabled: bool) -> io::Result<()> {
        let id = id.to_string();
        let time_job = self
            .db
            .query_row(
                "SELECT interval_ms,expression,timezone,enabled FROM schedule_definitions WHERE id=?",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, bool>(3)?)),
            )
            .optional()
            .map_err(db_err)?;
        let Some((interval, expression, zone, was_enabled)) = time_job else {
            return self.set_event_enabled(&id, enabled);
        };
        if enabled != was_enabled {
            let next = if enabled {
                // The bot may have another agent than when the arguments were written.
                let job = self.schedule_by_id(id.parse().map_err(io::Error::other)?)?;
                if job.files_need_review {
                    return Err(invalid(
                        "Edit this automation in Ruca and review the saved files before resuming.",
                    ));
                }
                extra_args::check(
                    self.bot(job.bot)?.provider,
                    job.options.extra_args.as_deref().unwrap_or_default(),
                )?;
                Some(Cadence::stored(interval, expression, zone)?.next(now())?)
            } else {
                None
            };
            self.db
                .execute(
                    "UPDATE bot_schedules SET next_ms=COALESCE(?1,next_ms) WHERE id=?2",
                    params![next, id],
                )
                .map_err(db_err)?;
            self.store_enabled(&id, enabled)?;
        }
        Ok(())
    }

    pub fn delete_reviewed_schedule(&self, expected: &Schedule) -> io::Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        self.checked_schedule(expected)?;
        self.delete_schedule(expected.id)?;
        tx.commit().map_err(db_err)
    }

    /// Removes a time schedule. The chats it started stay, with the record of which it was.
    pub fn delete_schedule(&self, id: Uuid) -> io::Result<()> {
        let removed = self
            .db
            .execute("DELETE FROM bot_schedules WHERE id=?", [id.to_string()])
            .map_err(db_err)?;
        if removed == 0 {
            return Err(invalid("no such schedule"));
        }
        for table in ["scheduled_work", "manual_schedule_runs"] {
            let removed = keep_runs::REMOVED;
            self.db
                .execute(
                    &format!("DELETE FROM {table} WHERE schedule=? AND {removed}"),
                    [id.to_string()],
                )
                .map_err(db_err)?;
        }
        Ok(())
    }

    /// The automations. A bot's Look around has its own place, `look_around`.
    pub fn schedules(&self, bot: Option<Uuid>) -> io::Result<Vec<Schedule>> {
        self.schedule_rows(bot, None)
    }
    pub fn schedule_by_id(&self, id: Uuid) -> io::Result<Schedule> {
        self.schedule_rows(None, Some(id))?
            .pop()
            .ok_or_else(|| invalid("Unknown time schedule"))
    }
    fn schedule_rows(&self, bot: Option<Uuid>, id: Option<Uuid>) -> io::Result<Vec<Schedule>> {
        let mut q=self.db.prepare("SELECT id,bot,name,prompt,interval_ms/1000,next_ms,enabled,
            (SELECT COALESCE(t.chat,sw.chat) FROM scheduled_work sw JOIN bot_work w ON w.chat=sw.chat
             LEFT JOIN schedule_run_turns t ON t.run=sw.chat WHERE sw.schedule=s.id AND w.bot=s.bot ORDER BY sw.rowid DESC LIMIT 1), expression,
            iif(EXISTS(SELECT 1 FROM schedule_local_zones z WHERE z.schedule=s.id),NULL,timezone), new_run, base, grace_minutes, precheck, precheck_seconds, extra_args,
            EXISTS(SELECT 1 FROM schedule_reuse r WHERE r.schedule=s.id) AND NOT new_run AND extra_args IS NULL,
            EXISTS(SELECT 1 FROM schedule_terminals t WHERE t.schedule=s.id), setup_project, setup_script,
            (SELECT made FROM schedule_proposals p WHERE p.schedule=s.id)
            FROM schedule_definitions s WHERE (?1 IS NULL OR bot=?1)
            AND (id=?2 OR ?2 IS NULL AND NOT EXISTS(SELECT 1 FROM bot_look_arounds l WHERE l.schedule=s.id)) ORDER BY created DESC,id").map_err(db_err)?;
        let mut rows = q
            .query([bot.map(|id| id.to_string()), id.map(|i| i.to_string())])
            .map_err(db_err)?;
        let mut jobs = vec![];
        while let Some(r) = rows.next().map_err(db_err)? {
            let uuid = |n| -> io::Result<Uuid> {
                r.get::<_, String>(n)
                    .map_err(db_err)?
                    .parse()
                    .map_err(io::Error::other)
            };
            let (id, bot) = (uuid(0)?, uuid(1)?);
            let files = copies::stored(&self.db, "schedule", &id.to_string())?;
            let files_need_review =
                !files.is_empty() && self.approved_copy_target(id, bot)?.is_none();
            jobs.push(Schedule {
                id,
                bot,
                name: r.get(2).map_err(db_err)?,
                prompt: r.get(3).map_err(db_err)?,
                files,
                files_need_review,
                every_seconds: r.get(4).map_err(db_err)?,
                schedule: r.get(8).map_err(db_err)?,
                timezone: r.get(9).map_err(db_err)?,
                next_ms: r.get(5).map_err(db_err)?,
                enabled: r.get(6).map_err(db_err)?,
                proposed: proposed::stored(r.get(20).map_err(db_err)?),
                last_chat: r
                    .get::<_, Option<String>>(7)
                    .map_err(db_err)?
                    .map(|s| s.parse())
                    .transpose()
                    .map_err(io::Error::other)?,
                new_run: if r.get(10).map_err(db_err)? {
                    Some(NewRun {
                        base: r.get(11).map_err(db_err)?,
                    })
                } else {
                    None
                },
                options: Options {
                    grace_minutes: r.get(12).map_err(db_err)?,
                    precheck: r
                        .get::<_, Option<String>>(13)
                        .map_err(db_err)?
                        .zip(r.get(14).map_err(db_err)?)
                        .map(|(command, timeout_seconds)| Precheck {
                            command,
                            timeout_seconds,
                        }),
                    extra_args: r.get(15).map_err(db_err)?,
                    reuse_session: r.get(16).map_err(db_err)?,
                    terminal: r.get(17).map_err(db_err)?,
                    setup: setup::stored(r.get(18).map_err(db_err)?, r.get(19).map_err(db_err)?)?,
                },
            });
        }
        Ok(jobs)
    }

    fn prior_job_active(&self, schedule: &str, at: u64) -> io::Result<bool> {
        let latest=self.db.query_row("SELECT sw.chat,bw.created,bw.error,
            EXISTS(SELECT 1 FROM chats c JOIN bots b ON b.id=bw.bot WHERE c.id=sw.chat AND c.cwd<>b.cwd)
            FROM scheduled_work sw JOIN bot_work bw ON bw.chat=sw.chat WHERE schedule=? ORDER BY sw.rowid DESC LIMIT 1",
            [schedule],|r|Ok((r.get::<_,String>(0)?,r.get::<_,u64>(1)?,r.get::<_,Option<String>>(2)?,r.get::<_,bool>(3)?))).optional().map_err(db_err)?;
        let Some((id, created, error, own_worktree)) = latest else {
            return Ok(false);
        };
        if let Some(run) = self.terminal_run(&id)? {
            return Ok(run.active());
        }
        let (chat, turn) = self.run_turn(&id)?;
        if let Some(canceled) = self.schedule_cancellation(schedule, &id)?
            && !self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM turns WHERE chat=? AND number>?)",
                    params![chat, canceled.turn],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(db_err)?
        {
            // The run no longer owns a completion watch. Never treat a
            // newer manual follow-up in that chat as part of this cancel.
            return Ok(false);
        }
        self.reconcile(chat.parse().map_err(io::Error::other)?)?;
        // With Reuse a later turn in that conversation is not this run's. The next run waits for it.
        let reuse = self
            .schedule_by_id(schedule.parse().map_err(io::Error::other)?)?
            .options
            .reuse_session;
        let state = self
            .db
            .query_row(
                &format!("SELECT iif({WAITS},'waiting',state) FROM turns WHERE chat=?1 AND (?2 IS NULL OR number=?2) ORDER BY number DESC LIMIT 1"),
                params![chat, turn.filter(|_| reuse)],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(db_err)?;
        Ok(match state {
            Some(s) => matches!(s.as_str(), "queued" | "running"),
            None => {
                // Either way, as the clock can have moved back.
                error.is_none() && at.abs_diff(created) < self.start_wait(&id, own_worktree)?
            }
        })
    }

    /// Brings back the schedules that a clock running ahead put off until long after their next slot.
    /// One that a change of the time zone put off waits for up to that change longer.
    /// Caller holds the transaction.
    fn follow_clock(&self, at: u64) -> io::Result<()> {
        let waiting = self
            .db
            .prepare(
                "SELECT id,next_ms,interval_ms,expression,timezone,
                    next_ms IS (SELECT held FROM schedule_local_zones WHERE schedule=id)
                 FROM schedule_definitions WHERE enabled=1 AND next_ms>?1 AND next_ms<>?2",
            )
            .map_err(db_err)?
            .query_map([at + CLOCK_SLACK_MS, look_around::NEVER_MS], |r| {
                let cadence = (r.get(2)?, r.get(3)?, r.get(4)?);
                let ahead = if r.get(5)? { ZONES_APART_MS } else { 0 } + CLOCK_SLACK_MS;
                Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?, cadence, ahead))
            })
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?;
        for (id, next, (interval, expression, zone), ahead) in waiting {
            // One that cannot be read must not hold back the others.
            let latest = Cadence::stored(interval, expression, zone)
                .and_then(|cadence| cadence.next(at + ahead));
            if let Ok(latest) = latest
                && next > latest
            {
                self.db
                    .execute(
                        "UPDATE bot_schedules SET next_ms=? WHERE id=?",
                        params![latest, id],
                    )
                    .map_err(db_err)?;
            }
        }
        Ok(())
    }

    fn claim_due(&self, at: u64) -> io::Result<Option<Claim>> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        self.follow_clock(at)?;
        let due: Vec<DueRow> = tx
            .prepare(
                "SELECT id,interval_ms,next_ms,expression,timezone
             FROM schedule_definitions WHERE enabled=1 AND next_ms<=? AND NOT EXISTS(SELECT 1 FROM scheduler_blocked)
                AND bot NOT IN (SELECT bot FROM paused_bots)
             ORDER BY next_ms,id",
            )
            .map_err(db_err)?
            .query_map([at], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .map_err(db_err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_err)?;
        let rows = due.into_iter().map(|row| (row.0.clone(), row.2, row));
        let claim = self.first_claim(rows, |row| self.claim_slot(row, at))?;
        tx.commit().map_err(db_err)?;
        Ok(claim)
    }

    /// The first of these, each with its schedule and time, that starts now. One that cannot be read
    /// must not hold back the others: what its claim wrote is undone, and it is told of only when
    /// none of them starts. A database that fails is the fault of none. Caller holds the transaction.
    fn first_claim<R>(
        &self,
        rows: impl IntoIterator<Item = (String, u64, R)>,
        claim: impl Fn(R) -> io::Result<Option<Claim>>,
    ) -> io::Result<Option<Claim>> {
        let run = |sql| self.db.execute_batch(sql).map_err(db_err);
        let mut unread = None;
        for (schedule, slot_ms, row) in rows {
            run("SAVEPOINT claim")?;
            match claim(row) {
                Ok(claimed) => {
                    run("RELEASE claim")?;
                    if claimed.is_some() {
                        return Ok(claimed);
                    }
                }
                Err(e) if of_database(&e) => return Err(e),
                Err(e) => {
                    run("ROLLBACK TO claim; RELEASE claim")?;
                    unread = unread.or(Some((schedule, slot_ms, e)));
                }
            }
        }
        Ok(unread.map(|(schedule, slot_ms, e)| Claim::unread(&schedule, slot_ms, e)))
    }

    /// Whether one of these runs, each with its schedule, can be read with its automation and bot.
    /// The others do not go on.
    fn any_readable(&self, runs: Vec<(String, String)>) -> io::Result<bool> {
        let read = |run: &str, schedule: &str| {
            self.info(run.parse().map_err(io::Error::other)?)?;
            let job = self.schedule_by_id(schedule.parse().map_err(io::Error::other)?)?;
            self.bot(job.bot)
        };
        for (run, schedule) in runs {
            match read(&run, &schedule) {
                Ok(_) => return Ok(true),
                Err(e) if of_database(&e) => return Err(e),
                Err(_) => {}
            }
        }
        Ok(false)
    }

    /// The run of a schedule that is due, unless its last run or its conversation still works.
    /// Caller holds the transaction.
    fn claim_slot(
        &self,
        (id, interval, next, expression, zone): DueRow,
        at: u64,
    ) -> io::Result<Option<Claim>> {
        // It stays due while its last run works, and starts once for its latest slot after that.
        if self.prior_job_active(&id, at)? {
            return Ok(None);
        }
        let job = self.schedule_by_id(id.parse().map_err(io::Error::other)?)?;
        if job.files_need_review {
            return Ok(None);
        }
        // As in Orca, a run waits behind the user's turn in its conversation too.
        match self.free_conversation(&job) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            free => free?,
        };
        // So does one whose agent would only say that it is not signed in.
        let signed_out = self.signed_out_agents()?;
        if !signed_out.is_empty() && signed_out.contains(&self.bot(job.bot)?.provider) {
            return Ok(None);
        }
        let schedule = job.id;
        let cadence = Cadence::stored(interval, expression, zone)?;
        let slot = match &cadence {
            Cadence::Interval(step) => next + (at - next) / step * step,
            Cadence::Calendar { rule, .. } => rule.latest(at)?.max(next),
        };
        self.db
            .execute(
                "UPDATE bot_schedules SET next_ms=? WHERE id=?",
                params![cadence.next(slot)?, id],
            )
            .map_err(db_err)?;
        // The clock came to this time once before, and a time slot starts one run.
        let claimed: bool = self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM scheduled_work WHERE schedule=? AND slot=?)",
                params![id, slot],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let (chat, worktree) = if claimed {
            (None, None)
        } else if job.options.missed(slot, at) {
            self.record_missed_run(&job, slot)?;
            (None, None)
        } else {
            let (chat, worktree) = self.reserve_run(&job, slot, true)?;
            (Some(chat), worktree)
        };
        let reservation = chat.map(|id| self.capture_reservation(schedule, id));
        Ok(Some(Claim {
            reservation,
            dispatch: Dispatch {
                schedule,
                slot_ms: slot,
                event: None,
                chat,
                error: None,
            },
            precheck: chat.is_some() && job.options.precheck.is_some(),
            prompt: job.prompt,
            worktree,
        }))
    }

    /// Dispatch up to eight time slots and eight pending event tasks. A missing chat means the slot was past its missed-run
    /// grace or ran before, or that the automation cannot be read: see [`Dispatch::unread`]. A run with a precheck or a
    /// setup script appears again when the next of these or its agent starts.
    pub fn dispatch_due(&self, worker: &Path) -> io::Result<Vec<Dispatch>> {
        // First, for the room it makes. What goes wrong there holds nothing back and is told once.
        let closed = self.close_finished_terminals();
        let mut events = self.dispatch_slots(worker, true)?;
        if self.scheduler_status()?.is_none() {
            events.extend(self.dispatch_pending_events(worker)?);
        }
        match closed {
            // The caller goes on with what this pass began, such as a precheck.
            Err(e) if events.iter().any(|run| run.unread().is_none()) => {
                eprintln!("ruca-session scheduler: {e}")
            }
            closed => closed?,
        }
        Ok(events)
    }

    /// Start only what comes next in runs whose precheck or setup ended well.
    pub fn dispatch_checked(&self, worker: &Path) -> io::Result<Vec<Dispatch>> {
        self.dispatch_slots(worker, false)
    }

    fn dispatch_slots(&self, worker: &Path, due: bool) -> io::Result<Vec<Dispatch>> {
        self.sample_scheduler_pressure()?;
        if self.scheduler_status()?.is_some() {
            return Ok(Vec::new());
        }
        if due {
            let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
                .map_err(db_err)?;
            self.follow_zone()?;
            tx.commit().map_err(db_err)?;
        }
        let at = now();
        let mut events = vec![];
        for _ in 0..8 {
            if self.store.is_closing() {
                break;
            }
            let mut claim = self.claim_checked()?;
            if due && claim.as_ref().is_none_or(|c| c.dispatch.unread().is_some()) {
                claim = self.claim_due(at)?.or(claim);
            }
            let Some(Claim {
                mut dispatch,
                prompt,
                reservation,
                worktree,
                precheck,
            }) = claim
            else {
                break;
            };
            if dispatch.unread().is_some() {
                // It comes last.
                events.push(dispatch);
                break;
            }
            if let Some((id, reservation)) = dispatch.chat.zip(reservation) {
                let started = if precheck {
                    self.start_precheck(id, worker)
                } else {
                    self.start_run(id, &prompt, worker, reservation, worktree)
                        .map(drop)
                };
                dispatch.chat = Some(self.run_chat(id)?);
                dispatch.error = started.err().map(|e| e.to_string());
            }
            events.push(dispatch);
            self.sample_scheduler_pressure()?;
        }
        Ok(events)
    }
}

#[cfg(test)]
mod pause_tests;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migrates_interval_rows_and_preserves_dispatch_history() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE bot_schedules(id TEXT PRIMARY KEY,bot TEXT NOT NULL,name TEXT NOT NULL,prompt TEXT NOT NULL,interval_ms INTEGER NOT NULL CHECK(interval_ms>=1000),next_ms INTEGER NOT NULL,enabled INTEGER NOT NULL,created INTEGER NOT NULL);
            CREATE INDEX schedules_due ON bot_schedules(enabled,next_ms);
            CREATE TABLE scheduled_work(schedule TEXT,slot INTEGER,chat TEXT);
            INSERT INTO bot_schedules VALUES('job','bot','notes','snapshot',1000,11000,1,10000);
            INSERT INTO scheduled_work VALUES('job',10000,'chat');").unwrap();
        let tx = db.unchecked_transaction().unwrap();
        initialize(&tx).unwrap();
        initialize(&tx).unwrap();
        tx.commit().unwrap();
        let row = db
            .query_row(
                "SELECT interval_ms,next_ms,created,enabled,expression,timezone,sw.chat
            FROM bot_schedules s JOIN scheduled_work sw ON s.id=sw.schedule WHERE id='job'",
                [],
                |r| {
                    Ok((
                        r.get::<_, u64>(0)?,
                        r.get::<_, u64>(1)?,
                        r.get::<_, u64>(2)?,
                        r.get::<_, bool>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(row, (1000, 11000, 10000, true, None, None, "chat".into()));
        assert!(
            db.execute(
                "UPDATE bot_schedules SET expression='* * * * *' WHERE id='job'",
                []
            )
            .is_err()
        );
    }

    #[test]
    fn scheduler_restart_preserves_claims_and_coalesces_missed_intervals() {
        // After claim_due returns, simulate process death before any provider was started.
        #[cfg(windows)]
        let dir = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
        #[cfg(not(windows))]
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        let (id, first, at) = {
            let chats = Store::at(&profile).unwrap().chats().unwrap();
            let bot = chats
                .register_bot(
                    dir.path(),
                    Provider::Codex,
                    bots::Role {
                        name: "Notes".into(),
                        purpose: "Summarize work.".into(),
                        watches: None,
                        does: None,
                        reports: None,
                    },
                )
                .unwrap();
            chats.save_prompt(bot, "notes", "Local notes").unwrap();
            let id = chats.schedule(bot, "notes", 1, true, true).unwrap();
            let initial = chats.schedules(Some(bot)).unwrap()[0].next_ms;
            let at = initial + 3500;
            let controller = Store::at(&profile).unwrap().chats().unwrap();
            assert!(controller.scheduler_pause(Some(true)).unwrap().is_some());
            assert!(chats.claim_due(at).unwrap().is_none());
            assert_eq!(chats.schedules(Some(bot)).unwrap()[0].next_ms, initial);
            assert!(controller.scheduler_pause(Some(false)).unwrap().is_none());
            let c = chats.claim_due(at).unwrap().unwrap().dispatch;
            assert_eq!(c.slot_ms, initial + 3000);
            (id, c.chat.unwrap(), at)
        };
        let chats = Store::at(&profile).unwrap().chats().unwrap();
        assert!(chats.claim_due(at).unwrap().is_none());
        assert_eq!(chats.schedules(None).unwrap()[0].last_chat, Some(first));
        // In-flight startup gets its grace period, and the slots behind it become one run.
        assert!(chats.claim_due(at + 1000).unwrap().is_none());
        let next = chats.claim_due(at + 30_000).unwrap().unwrap().dispatch;
        assert_ne!(first, next.chat.unwrap());
        assert!(next.slot_ms > at + 29_000);
        chats.set_schedule_enabled(id, false).unwrap();
        assert!(chats.claim_due(at + 60_000).unwrap().is_none());
        assert!(!chats.schedules(None).unwrap()[0].enabled);
    }
}
