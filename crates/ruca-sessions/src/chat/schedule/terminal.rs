//! Orca's automations that open in a terminal: a run starts its agent in a terminal session of
//! the workspace instead of in a chat.
//!
//! The run keeps its record like any other, whose empty chat no list shows. What the agent says
//! of its state is written here by the session's own worker, see [`crate::agent_run`], so no
//! window has to be open. Whoever reads a run also settles one whose terminal has ended.
use super::*;
use crate::{agent_report, agent_run::Offer};
use std::collections::HashSet;

/// Orca's limits: for an agent to start on its prompt, and for word that it is done.
const START_LIMIT: u64 = 2 * 60 * 1000;
const WATCH_LIMIT: u64 = 6 * 60 * 60 * 1000;
/// What may pass between the claim of a session and its folder.
const PUBLISH_LIMIT: u64 = 60 * 1000;
/// Orca's care for what finished runs leave open: the newest of an automation stay.
const KEPT: u32 = 3;
const CLOSE_AFTER: u64 = 10 * 60 * 1000;
/// For a terminal to end before the next one takes its place.
const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// How many earlier runs may be looked at for a terminal that is still there.
const LOOK_BACK: u32 = 20;

/// Each terminal with its newest run, which it belongs to: a session gets the next one only once
/// the one before has ended.
const NEWEST: &str = "SELECT run,session,state,finished,closed,max(rowid)
    FROM schedule_terminal_runs WHERE session IS NOT NULL GROUP BY session";

const BUSY: &str =
    "Session busy. The agent of the last run is working or waiting for an answer in its terminal.";
const NOT_STARTED: &str = "The agent has not started on the prompt. It may wait for you to sign in or to trust the folder.";
const NEVER_HEARD: &str = "Ruca heard nothing from the agent within 6 hours, and nobody opened its terminal, so Ruca closed it.";

const UNSENT: &str = "Ruca ended before the prompt reached the terminal.";

/// An earlier Ruca ignores the choice and runs these automations in a chat, as it always did.
pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS schedule_terminals(schedule TEXT PRIMARY KEY);
         CREATE TRIGGER IF NOT EXISTS schedule_terminal_removed AFTER DELETE ON bot_schedules
            BEGIN DELETE FROM schedule_terminals WHERE schedule=OLD.id; END;
         CREATE TABLE IF NOT EXISTS schedule_terminal_roles(schedule TEXT PRIMARY KEY, revision TEXT NOT NULL);
         CREATE TRIGGER IF NOT EXISTS terminal_role_removed AFTER DELETE ON schedule_terminals
            BEGIN DELETE FROM schedule_terminal_roles WHERE schedule=OLD.schedule; END;
         CREATE TABLE IF NOT EXISTS schedule_terminal_runs(
            run TEXT PRIMARY KEY, session TEXT, state TEXT, started INTEGER,
            finished INTEGER, error TEXT, closed INTEGER NOT NULL DEFAULT 0);",
    )
    .map_err(db_err)?;
    // The first version of this table allowed one run for each session.
    let single: bool = db
        .query_row(
            "SELECT sql LIKE '%UNIQUE%' FROM sqlite_schema WHERE name='schedule_terminal_runs'",
            [],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    if single {
        // The view is made again with the rest of the schema.
        db.execute_batch(
            "DROP VIEW IF EXISTS ended_unstarted_runs;
             ALTER TABLE schedule_terminal_runs RENAME TO schedule_terminal_runs_v1;
             CREATE TABLE schedule_terminal_runs(
                run TEXT PRIMARY KEY, session TEXT, state TEXT, started INTEGER,
                finished INTEGER, error TEXT, closed INTEGER NOT NULL DEFAULT 0);
             INSERT INTO schedule_terminal_runs SELECT run,session,state,started,finished,error,closed
                FROM schedule_terminal_runs_v1;
             DROP TABLE schedule_terminal_runs_v1;",
        )
        .map_err(db_err)?;
    }
    db.execute_batch(
        "CREATE INDEX IF NOT EXISTS schedule_terminal_sessions ON schedule_terminal_runs(session);",
    )
    .map_err(db_err)
}

/// Readies the folder of a run for the command that is about to start there.
pub(in crate::chat) type Prepare = Box<dyn Fn(&Path, &[OsString]) + Send>;

/// A run whose terminal was opened.
pub(in crate::chat) struct TerminalRun {
    pub(in crate::chat) session: Uuid,
    /// `starting`, `running`, `waiting`, `completed`, `failed` or `interrupted`.
    pub(in crate::chat) state: String,
    pub(in crate::chat) error: Option<String>,
}

impl TerminalRun {
    pub(in crate::chat) fn active(&self) -> bool {
        matches!(self.state.as_str(), "starting" | "running" | "waiting")
    }
}

/// A run that goes on only once the user did something in its terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitingRun {
    pub session: Uuid,
    /// The automation's name when it ran.
    pub name: String,
    pub workspace: PathBuf,
}

/// How a run ended whose agent did not say so, if it did.
fn ending(
    session: io::Result<crate::Info>,
    state: &str,
    age: u64,
) -> Option<(&'static str, Option<String>)> {
    use crate::State;
    let said = |state, why: &str| Some((state, Some(why.to_owned())));
    match session {
        Err(e) if e.kind() == io::ErrorKind::NotFound && age > PUBLISH_LIMIT => {
            said("interrupted", "The terminal of this run is gone.")
        }
        Ok(info) if info.state == State::Exited => match info.exit_code {
            _ if state == "starting" => {
                said("failed", "The agent ended before it started on the prompt.")
            }
            Some(0) => Some(("completed", None)),
            code => {
                let code = code.map_or_else(String::new, |code| format!(" with exit code {code}"));
                said("failed", &format!("The agent ended{code}."))
            }
        },
        Ok(info) if info.state == State::Stopped => said(
            "interrupted",
            "The terminal was closed before the agent was done.",
        ),
        Ok(info) if info.state == State::Lost => said(
            "interrupted",
            "The terminal ended before the agent was done.",
        ),
        Ok(info) if info.state == State::Failed => Some(("failed", info.error)),
        _ if age > WATCH_LIMIT => said(
            "interrupted",
            "Ruca stopped watching this run after 6 hours without word that it was done. The agent may still be running in its terminal.",
        ),
        _ => None,
    }
}

/// Whether the agent takes this for a command when it is pasted: ! runs one in a shell. Codex has
/// commands with / of its own, but sends one it is started with to the model.
fn is_command(provider: Provider, prompt: &str) -> bool {
    // The paste leaves out control characters.
    let start = prompt.trim_start_matches(|c: char| c.is_whitespace() || c.is_control());
    start.starts_with('!')
        || matches!(
            provider,
            Provider::Codex | Provider::Copilot | Provider::Gemini
        ) && start.starts_with('/')
}

impl Chats {
    /// Called with the folder and the command of each terminal run, right before it starts.
    pub fn before_terminal_runs(&mut self, prepare: impl Fn(&Path, &[OsString]) + Send + 'static) {
        self.before_terminal = Some(Box::new(prepare));
    }

    /// Caller holds the transaction that writes the rest of the schedule.
    pub(super) fn store_terminal(&self, schedule: &str, terminal: bool) -> io::Result<()> {
        let sql = if terminal {
            "INSERT OR IGNORE INTO schedule_terminals(schedule) VALUES(?)"
        } else {
            "DELETE FROM schedule_terminals WHERE schedule=?"
        };
        self.db.execute(sql, [schedule]).map_err(db_err)?;
        Ok(())
    }

    /// Only the window records a role for terminal launches. An edit by a
    /// different client or a subsequent change to the bot needs a new review.
    pub(super) fn review_terminal_role(
        &self,
        id: Uuid,
        target: &local::BotTarget,
        prompt: &str,
    ) -> io::Result<()> {
        let id = id.to_string();
        if target.is_workspace_helper() {
            self.db
                .execute(
                    "DELETE FROM schedule_terminal_roles WHERE schedule=?",
                    [&id],
                )
                .map_err(db_err)?;
        } else {
            target.terminal_prompt(prompt)?;
            self.db
                .execute(
                    "INSERT OR REPLACE INTO schedule_terminal_roles(schedule,revision) VALUES(?,?)",
                    params![id, target.terminal_revision()?],
                )
                .map_err(db_err)?;
        }
        Ok(())
    }

    fn terminal_target(&self, job: &Schedule) -> io::Result<local::BotTarget> {
        let target = local::BotTarget::capture(&self.bot(job.bot)?)?;
        let approved: Option<String> = self
            .db
            .query_row(
                "SELECT revision FROM schedule_terminal_roles WHERE schedule=?",
                [job.id.to_string()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let wanted = (!target.is_workspace_helper())
            .then(|| target.terminal_revision())
            .transpose()?;
        if approved != wanted {
            return Err(invalid(
                "The bot role changed. Open this automation in Ruca, review the terminal message and save it again.",
            ));
        }
        Ok(target)
    }

    /// Caller holds the transaction that claims the slot.
    pub(super) fn reserve_terminal(&self, run: Uuid) -> io::Result<()> {
        self.db
            .execute(
                "INSERT INTO schedule_terminal_runs(run) VALUES(?)",
                [run.to_string()],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Whether the run was claimed for a terminal, opened or not.
    pub(in crate::chat) fn runs_in_terminal(&self, run: &str) -> io::Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM schedule_terminal_runs WHERE run=?)",
                [run],
                |r| r.get(0),
            )
            .map_err(db_err)
    }

    /// The agent's own command with what a chat of this automation gives it, never through a shell.
    fn terminal_command(&self, run: Uuid, prompt: &str) -> io::Result<Vec<OsString>> {
        let provider = self.info(run)?.provider;
        let agent = provider.installed()?;
        let options = self.stored_options(run)?;
        let mut argv = agent.command();
        let own = argv.len();
        argv.extend(
            super::super::options::permission_args(provider, options.permission.as_deref())
                .iter()
                .map(OsString::from),
        );
        if let Some(model) = &options.model {
            argv.extend(["--model".into(), model.into()]);
        }
        if provider == Provider::Codex
            && let Some(effort) = &options.reasoning_effort
        {
            let effort = format!("model_reasoning_effort=\"{effort}\"");
            argv.extend(["--config".into(), effort.into()]);
        }
        for extra in self.run_extra_args(&run.to_string(), provider)? {
            argv.extend(extra.argv.iter().map(OsString::from));
        }
        // OpenCode takes a value that starts with a dash for another option.
        let dashed = matches!(
            provider,
            Provider::OpenCode | Provider::Copilot | Provider::Gemini
        ) && prompt.starts_with('-');
        let prompt = format!("{}{prompt}", if dashed { " " } else { "" });
        argv.extend(agent.argv(Some(&prompt))?.into_iter().skip(own));
        Ok(argv)
    }

    /// Whether a run that was claimed for a terminal can have one that Ruca hears.
    pub(super) fn check_terminal(&self, run: Uuid) -> io::Result<()> {
        if !self.runs_in_terminal(&run.to_string())? {
            return Ok(());
        }
        let schedule: String = self
            .db
            .query_row(
                "SELECT schedule FROM scheduled_work WHERE chat=?",
                [run.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let job = self.schedule_by_id(schedule.parse().map_err(io::Error::other)?)?;
        let target = self.terminal_target(&job)?;
        target.terminal_prompt(&job.prompt)?;
        let provider = self.info(run)?.provider;
        let profile = self.store.root.parent();
        match profile.and_then(|profile| agent_report::unavailable(profile, provider)) {
            Some(why) => Err(io::Error::new(io::ErrorKind::Unsupported, why)),
            None => Ok(()),
        }
    }

    /// Binds a claimed run to a terminal, at most once: a run that has a session never gets
    /// another, also when Ruca ends in between. Nor does a session get a run while it has one.
    pub(super) fn claim_terminal(
        &self,
        job: &Schedule,
        run: Uuid,
        session: Uuid,
        message: &str,
    ) -> io::Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let current = self.checked_schedule(job)?;
        let target = self.terminal_target(&current)?;
        if !current.options.terminal || target.terminal_prompt(&current.prompt)? != message {
            return Err(invalid(
                "The automation changed before the terminal started.",
            ));
        }
        // The conditions a chat's turn is admitted with.
        let claimed = tx
            .execute(
                "UPDATE schedule_terminal_runs SET session=?2,state='starting',started=?3
                 WHERE run=?1 AND session IS NULL AND NOT EXISTS(
                    SELECT 1 FROM schedule_terminal_runs WHERE session=?2 AND finished IS NULL)
                 AND EXISTS(
                    SELECT 1 FROM scheduled_work sw JOIN schedule_definitions s ON s.id=sw.schedule
                    JOIN bot_work w ON w.chat=sw.chat
                    WHERE sw.chat=?1 AND s.id=?4 AND s.enabled=1 AND s.bot NOT IN (SELECT bot FROM paused_bots)
                      AND s.bot=w.bot AND s.name=w.title AND s.prompt=?5
                      AND sw.rowid=(SELECT max(rowid) FROM scheduled_work WHERE schedule=?4))",
                params![
                    run.to_string(),
                    session.to_string(),
                    now(),
                    job.id.to_string(),
                    current.prompt
                ],
            )
            .map_err(db_err)?;
        if claimed != 1 {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "triggered work is no longer eligible",
            ));
        }
        let lease = self.prepare_scheduler_lease(&tx)?;
        tx.commit().map_err(db_err)?;
        if lease.is_some() {
            *self.scheduler_run.borrow_mut() = lease;
        }
        Ok(())
    }

    /// The terminal of the last run that this automation can go on in. As in Orca, one that is
    /// gone, or that belongs to another agent or folder than the automation now names, is passed
    /// over. So is one whose run did not complete, or started with extra arguments.
    fn live_terminal(&self, job: &Schedule, run: Uuid) -> io::Result<Option<crate::Session>> {
        let earlier = self
            .db
            .prepare(
                "SELECT t.session,t.state='completed' AND w.bot=b.id AND c.cwd=b.cwd AND c.provider=b.provider
                    AND NOT EXISTS(SELECT 1 FROM schedule_run_options o
                        WHERE o.chat=t.run AND o.extra_args IS NOT NULL)
                 FROM schedule_terminal_runs t JOIN scheduled_work sw ON sw.chat=t.run
                 JOIN bot_work w ON w.chat=t.run JOIN chats c ON c.id=t.run JOIN bots b ON b.id=?2
                 WHERE sw.schedule=?1 AND t.run<>?3 AND t.session IS NOT NULL
                 ORDER BY sw.rowid DESC LIMIT ?4",
            )
            .map_err(db_err)?
            .query_map(
                params![
                    job.id.to_string(),
                    job.bot.to_string(),
                    run.to_string(),
                    LOOK_BACK
                ],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
            )
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?;
        let folder = crate::control::open_directory(&self.info(run)?.cwd)?;
        let mut seen = HashSet::new();
        for (id, usable) in earlier {
            // A terminal belongs to its newest run.
            if !seen.insert(id.clone()) || !usable {
                continue;
            }
            let opened = self.store.open(id.parse().map_err(io::Error::other)?);
            let live = opened.and_then(|session| {
                let here = session.info()?.state == crate::State::Running
                    && session.launch_directory_matches(&folder)? == Some(true);
                Ok(here.then_some(session))
            });
            match live {
                Ok(None) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Ok(session) => return Ok(session),
                // Its agent may be at work, so an older one does not take its place either.
                Err(_) => return Ok(None),
            }
        }
        Ok(None)
    }

    /// Orca's Reuse: sends the run to the terminal of the last one, or tells that it needs a
    /// new one. An agent that is known to be busy there gets no second one beside it.
    fn continue_terminal(&self, job: &Schedule, run: Uuid, prompt: &str) -> io::Result<bool> {
        if !job.options.reuse_session || is_command(self.info(run)?.provider, prompt) {
            return Ok(false);
        }
        let Some(mut session) = self.live_terminal(job, run)? else {
            return Ok(false);
        };
        // First, so that a run that was sent always has its terminal.
        self.claim_terminal(job, run, session.id(), prompt)?;
        let offer = match session.offer(run, prompt) {
            Ok(Offer::Sent) => return Ok(true),
            Ok(offer) => offer,
            Err(e) => {
                self.record_terminal(&run.to_string(), "failed", Some(&e.to_string()))?;
                return Err(io::Error::other(e));
            }
        };
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        tx.execute(
            "UPDATE schedule_terminal_runs SET session=NULL,state=NULL,started=NULL,finished=NULL,error=NULL
             WHERE run=?",
            [run.to_string()],
        )
        .map_err(db_err)?;
        if offer == Offer::Busy {
            // The state of a run whose chat was busy for too long.
            tx.execute(
                "INSERT INTO schedule_run_options(chat,schedule,state) VALUES(?,?,'skipped_missed')
                 ON CONFLICT(chat) DO UPDATE SET state=excluded.state",
                [run.to_string(), job.id.to_string()],
            )
            .map_err(db_err)?;
            tx.execute(
                "UPDATE bot_work SET error=? WHERE chat=?",
                [BUSY, &run.to_string()],
            )
            .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)?;
        if offer == Offer::Busy {
            return Err(io::Error::new(io::ErrorKind::ResourceBusy, BUSY));
        }
        Ok(false)
    }

    /// Sends a claimed run to the terminal it goes on in, or opens one for it.
    pub(in crate::chat) fn start_terminal(
        &self,
        schedule: Uuid,
        run: Uuid,
        prompt: &str,
        worker: &Path,
    ) -> io::Result<()> {
        let info = self.info(run)?;
        let job = self.schedule_by_id(schedule)?;
        if job.prompt != prompt || !job.options.terminal {
            return Err(invalid(
                "The automation changed before the terminal started.",
            ));
        }
        let target = self.terminal_target(&job)?;
        let message = target.terminal_prompt(prompt)?;
        let prompt = message.as_str();
        if self.continue_terminal(&job, run, prompt)? {
            return Ok(());
        }
        let argv = self.terminal_command(run, prompt)?;
        let worker = worker.canonicalize()?;
        let variables = shell_env::of_terminal();
        if let Some(prepare) = &self.before_terminal {
            prepare(&info.cwd, &argv);
        }
        let session = Uuid::new_v4();
        self.claim_terminal(&job, run, session, prompt)?;
        let purpose = Some(crate::Purpose::Automation(&info.cwd, run, &variables));
        let started = self
            .store
            .start_as(session, &info.cwd, &argv, &worker, purpose, None);
        match started {
            Ok(started) => {
                if let Some(lease) = self.scheduler_run.borrow_mut().as_mut()
                    && let Some(child) = started.worker
                {
                    lease.monitor.started(session, child);
                }
                Ok(())
            }
            Err(e) => {
                let state = crate::not_started(&e);
                self.record_terminal(&run.to_string(), state, Some(&e.to_string()))?;
                Err(io::Error::other(e))
            }
        }
    }

    /// Keeps the state of the run. The first end counts: what the user goes on
    /// to do in the terminal is not the run's.
    pub(crate) fn record_terminal(
        &self,
        run: &str,
        state: &str,
        error: Option<&str>,
    ) -> io::Result<()> {
        let ended = !matches!(state, "running" | "waiting");
        self.db
            .execute(
                "UPDATE schedule_terminal_runs SET state=?2,error=?3,finished=?4
                 WHERE run=?1 AND finished IS NULL",
                params![run, state, error, ended.then(now)],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// The run in its terminal, ended if that has. `None` before one was opened, and for a chat.
    pub(in crate::chat) fn terminal_run(&self, run: &str) -> io::Result<Option<TerminalRun>> {
        let read = || {
            self.db
                .query_row(
                    "SELECT session,state,error,started,finished IS NOT NULL
                     FROM schedule_terminal_runs WHERE run=? AND session IS NOT NULL",
                    [run],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?,
                            r.get::<_, u64>(3)?,
                            r.get::<_, bool>(4)?,
                        ))
                    },
                )
                .optional()
                .map_err(db_err)
        };
        let Some(mut row) = read()? else {
            return Ok(None);
        };
        let session: Uuid = row.0.parse().map_err(io::Error::other)?;
        if !row.4 {
            let age = now().saturating_sub(row.3);
            let open = self.store.open(session);
            // Ruca can end after it chose the terminal and before it sent the prompt there.
            let unsent = row.1 == "starting"
                && age > PUBLISH_LIMIT
                && open
                    .as_ref()
                    .is_ok_and(|s| matches!(s.followed_run(), Ok(Some((sent, _))) if sent != run));
            let info = open.as_ref().map_err(|e| io::Error::from(e.kind()));
            let info = info.and_then(crate::Session::info);
            // The worker writes what it last heard before it says that the terminal ended.
            row = read()?.unwrap_or(row);
            if !row.4
                && let Some((state, mut error)) = if unsent {
                    Some(("interrupted", Some(UNSENT.to_owned())))
                } else {
                    ending(info, &row.1, age)
                }
            {
                // Nobody answered what kept the agent from starting, and nobody will hear of it.
                if row.1 == "starting"
                    && !unsent
                    && let Ok(open) = &open
                    && matches!(open.stop_unused(), Ok(true))
                {
                    error = Some(NEVER_HEARD.into());
                }
                self.record_terminal(run, state, error.as_deref())?;
                row = read()?.unwrap_or(row);
            }
            if row.1 == "starting" && age > START_LIMIT {
                (row.1, row.2) = ("waiting".into(), Some(NOT_STARTED.into()));
            }
        }
        Ok(Some(TerminalRun {
            session,
            state: row.1,
            error: row.2,
        }))
    }

    /// Whether an automation's run works, or worked, in this terminal session.
    pub fn is_run_terminal(&self, session: Uuid) -> io::Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM schedule_terminal_runs WHERE session=?)",
                [session.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)
    }

    /// The runs whose terminal waits for the user.
    pub fn waiting_runs(&self) -> io::Result<Vec<WaitingRun>> {
        let open = self
            .db
            .prepare(
                "SELECT t.run,w.title FROM schedule_terminal_runs t JOIN bot_work w ON w.chat=t.run
                 WHERE t.session IS NOT NULL AND t.finished IS NULL",
            )
            .map_err(db_err)?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?)))
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?;
        let mut waiting = Vec::new();
        for (run, name) in open {
            if let Some(found) = self.terminal_run(&run)?
                && found.state == "waiting"
            {
                waiting.push(WaitingRun {
                    session: found.session,
                    name,
                    workspace: self.info(run.parse().map_err(io::Error::other)?)?.cwd,
                });
            }
        }
        Ok(waiting)
    }

    /// Ends the agents that older runs left idle in terminals nobody ever used. What they
    /// printed stays readable.
    pub(super) fn close_finished_terminals(&self) -> io::Result<()> {
        let old = self
            .db
            .prepare(&format!(
                "SELECT session FROM (
                    SELECT t.session,t.state,t.finished,t.closed,
                        row_number() OVER (PARTITION BY sw.schedule ORDER BY sw.rowid DESC) AS place
                    FROM ({NEWEST}) t JOIN scheduled_work sw ON sw.chat=t.run)
                 WHERE place>?1 AND NOT closed AND state IN ('completed','failed') AND finished<?2"
            ))
            .map_err(db_err)?
            .query_map(params![KEPT, now().saturating_sub(CLOSE_AFTER)], |r| {
                r.get::<_, String>(0)
            })
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?;
        let mut failed = None;
        for id in old {
            let stopped = match self.store.unused(&id) {
                // Looked at again at the next pass.
                Ok(Some(session)) if agent_report::at_work(&session) => continue,
                Ok(Some(session)) => self.close_terminal(&session).map(drop),
                Ok(None) => Ok(()),
                Err(e) => Err(e),
            };
            // Also one that cannot be read, or each pass would tell of it again.
            self.mark_closed(&id)?;
            if let Err(e) = stopped {
                failed.get_or_insert(e);
            }
        }
        failed.map_or(Ok(()), |e| {
            let why = format!("Could not close the terminal of a finished run, so it stays: {e}");
            Err(io::Error::new(e.kind(), why))
        })
    }

    /// Ends the terminal of a finished run if still nobody used it. Whether it did. A run that is
    /// claimed for it waits for this and then finds that it ends, or was first and keeps it open.
    fn close_terminal(&self, session: &crate::Session) -> io::Result<bool> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let stopped = self.mark_closed(&session.id().to_string())? && session.stop_unused()?;
        tx.commit().map_err(db_err)?;
        Ok(stopped)
    }

    /// Not while a run goes on there. Whether none does.
    fn mark_closed(&self, session: &str) -> io::Result<bool> {
        self.db
            .execute(
                "UPDATE schedule_terminal_runs SET closed=1 WHERE session=?1 AND NOT EXISTS(
                    SELECT 1 FROM schedule_terminal_runs WHERE session=?1 AND finished IS NULL)",
                [session],
            )
            .map(|changed| changed > 0)
            .map_err(db_err)
    }
}

impl crate::Store {
    /// The session of a finished run, if it still runs and nobody ever used it.
    fn unused(&self, id: &str) -> io::Result<Option<crate::Session>> {
        match self.open(id.parse().map_err(io::Error::other)?) {
            Ok(session) => {
                let running = session.info()?.state == crate::State::Running;
                Ok((running && !session.used()?).then_some(session))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Ends as many of the terminals finished runs left open as one more needs under the terminal
    /// limit, the oldest first, or none when they are too few. Whether there may be room now.
    pub(crate) fn make_room(&self) -> io::Result<bool> {
        let running: std::collections::HashSet<_> = self
            .list()?
            .into_iter()
            .filter(|row| matches!(row.state, crate::State::Starting | crate::State::Running))
            .map(|row| row.id.to_string())
            .collect();
        let limit = self.capacity(None)?.max_terminals.map(usize::from);
        let excess = limit.map_or(0, |limit| (running.len() + 1).saturating_sub(limit));
        let chats = self.chats()?;
        // One that was closed and still runs is about to end, so it comes first.
        let finished = chats
            .db
            .prepare(&format!(
                "SELECT session FROM ({NEWEST}) WHERE state IN ('completed','failed')
                 ORDER BY closed DESC,finished"
            ))
            .map_err(db_err)?
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?;
        let unused: Vec<_> = finished
            .into_iter()
            .filter(|id| running.contains(id))
            // One that cannot be read is left alone.
            .filter_map(|id| self.unused(&id).ok()?)
            .filter(|session| !agent_report::at_work(session))
            .take(excess)
            .collect();
        if unused.len() < excess {
            return Ok(false);
        }
        let deadline = std::time::Instant::now() + CLOSE_WAIT;
        let mut stopped = Vec::new();
        for session in unused {
            if chats.close_terminal(&session)? {
                stopped.push(session);
            }
        }
        // One that takes longer leaves no room, and the start says so.
        Ok(stopped.iter().all(|s| self.stops_by(s, deadline)))
    }

    /// Waits until the session has ended, but no longer than until Ruca closes.
    fn stops_by(&self, session: &crate::Session, deadline: std::time::Instant) -> bool {
        while !self.is_closing() {
            let look = std::time::Instant::now() + std::time::Duration::from_millis(200);
            let look = look.min(deadline);
            match session.wait_stopped(look) {
                Err(e) if e.kind() == io::ErrorKind::TimedOut && look < deadline => {}
                ended => return ended.is_ok(),
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_the_agent_would_take_for_a_command_is_known() {
        for (provider, prompt, command) in [
            (Provider::Claude, "\n !ls", true),
            (Provider::Claude, "\u{1}!ls", true),
            (Provider::Claude, "Stop!", false),
            (Provider::Claude, "/audit", false),
            (Provider::Codex, "/review", true),
        ] {
            assert_eq!(is_command(provider, prompt), command, "{prompt:?}");
        }
    }
}
