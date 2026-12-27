//! The project's setup script in the worktree of a new run, before its agent starts.
//!
//! The script comes from the repository, can change with any commit, and runs while nobody
//! watches. So it runs only while it is the text its owner read and allowed in the automation's
//! editor, for that project. The worker reads the script of the run's own worktree, compares it,
//! and runs the text it compared. What that text calls can still change.
use super::*;
use precheck::Finished;
use ruca_workspace::{Project, index::activity, repo_hooks::CommandText, simplified_path};
#[cfg(all(test, unix))]
mod tests;

pub(super) const WORKER: &str = "--ruca-setup-worker";
/// shortcut: one limit for every project. Make it a field of the editor when a setup needs longer.
const LIMIT_SECONDS: u32 = 30 * 60;
const MAX_SCRIPT_BYTES: usize = 64 * 1024;
/// For a worker to start and take its lock.
const START_LIMIT: u64 = 60 * 1000;
const CHANGED: &str = "The setup script is not the one you allowed for this automation, so neither it nor the agent ran. Edit the automation, read the script as it is now, and allow it.";
const CLOSED: &str =
    "Ruca was closed while the setup script ran, so it was stopped and no agent started.";
const DELETED: &str =
    "The worktree was deleted while the setup script ran, so it was stopped and no agent started.";
pub(super) const STOPPED: &str = "You stopped this run before its agent started.";
const CUT_SHORT: &str = "The setup script was cut short, as by a restart of the computer, so no agent started. Its worktree may be only partly set up.";

/// The script is about to start, or runs.
const OPEN: &str = "'waiting','running'";

/// The run was canceled meanwhile and says why.
fn over() -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, options::CHANGED)
}

/// The runs of `?1`, a run or an automation, whose agent has not started and that did not fail.
fn pending(column: &str, id: &str) -> String {
    format!(
        "SELECT u.chat FROM schedule_run_setups u JOIN bot_work w ON w.chat=u.chat
         WHERE u.{column}={id} AND u.state IN ('planned','waiting','running','passed') AND w.error IS NULL"
    )
}

/// The script its owner allowed to run in every new worktree of this project without a question.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Setup {
    pub project: PathBuf,
    pub script: String,
}

impl Setup {
    pub(super) fn check(&self, project: &Path, new_run: bool) -> io::Result<()> {
        if !cfg!(unix) {
            return Err(invalid("Setup requires a POSIX shell on this host."));
        }
        if !new_run {
            return Err(invalid(
                "A setup script runs only in the worktree of a New run.",
            ));
        }
        if self.project != project {
            return Err(invalid(
                "The setup script was allowed for another project. Read this project's script and allow it.",
            ));
        }
        if self.script.trim().is_empty()
            || self.script.len() > MAX_SCRIPT_BYTES
            || self.script.contains('\0')
        {
            return Err(invalid("A setup script must be text of at most 64 KiB."));
        }
        Ok(())
    }
}

/// How far a run came with its setup script.
pub struct RunSetup {
    /// The script is about to start, runs, or ended well and its agent is next.
    pub active: bool,
    /// The end of what it printed, errors first.
    pub output: Option<String>,
}

/// An earlier Ruca would start the agent without the setup. For it these automations stay
/// disabled in the tables it knows, whose triggers refuse to enable them, as for a precheck.
/// `schedule_setups.enabled` has the real state, and `schedule_definitions` is a new view
/// because an earlier Ruca reads `schedule_settings`. It also knows no state of
/// `schedule_run_setups`, so it never starts the agent of a run that is being set up.
/// `bot_item_close_guard` reads the new view, so it is made again.
pub(super) fn schema(db: &Connection) -> io::Result<()> {
    let guards: String = [
        ("bot_schedules", "id"),
        ("schedule_worktrees", "schedule"),
        ("schedule_options", "schedule"),
    ]
    .map(|(table, id)| {
        format!(
            "CREATE TRIGGER IF NOT EXISTS schedule_setup_guard_{table} BEFORE UPDATE OF enabled ON {table}
                WHEN NEW.enabled<>0 AND EXISTS(SELECT 1 FROM schedule_setups WHERE schedule=NEW.{id})
                BEGIN SELECT RAISE(ABORT,'This automation runs a setup script first. Update Ruca to manage it.'); END;"
        )
    })
    .concat();
    let pending = pending("schedule", "OLD.id");
    db.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS schedule_setups(
            schedule TEXT PRIMARY KEY, project BLOB NOT NULL, script TEXT NOT NULL, enabled INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS schedule_run_setups(
            chat TEXT PRIMARY KEY, schedule TEXT NOT NULL, project BLOB NOT NULL, script TEXT NOT NULL,
            state TEXT NOT NULL, since INTEGER, stdout TEXT, stderr TEXT);
         CREATE INDEX IF NOT EXISTS schedule_run_setup_states ON schedule_run_setups(state);
         {guards}
         CREATE TRIGGER IF NOT EXISTS schedule_setup_removed AFTER DELETE ON bot_schedules BEGIN
            DELETE FROM schedule_setups WHERE schedule=OLD.id;
            UPDATE schedule_run_options SET state='canceled' WHERE chat IN ({pending});
            UPDATE schedule_run_setups SET state='canceled' WHERE chat IN ({pending}); END;
         CREATE VIEW IF NOT EXISTS schedule_definitions AS
            SELECT s.id,s.bot,s.name,s.prompt,s.interval_ms,s.expression,s.timezone,s.next_ms,s.created,
                   COALESCE(u.enabled,s.enabled) AS enabled,s.new_run,s.base,
                   s.grace_minutes,s.precheck,s.precheck_seconds,s.extra_args,
                   iif(s.new_run,u.project,NULL) AS setup_project,iif(s.new_run,u.script,NULL) AS setup_script
            FROM schedule_settings s LEFT JOIN schedule_setups u ON u.schedule=s.id;
         DROP TRIGGER IF EXISTS bot_item_close_guard;"
    ))
    .map_err(db_err)
}

fn stored_path(path: &[u8]) -> io::Result<PathBuf> {
    Ok(PathBuf::from(serde_json::from_slice::<OsString>(path)?))
}

/// What the view gives of an automation's setup.
pub(super) fn stored(
    project: Option<Vec<u8>>,
    script: Option<String>,
) -> io::Result<Option<Setup>> {
    project
        .zip(script)
        .map(|(project, script)| {
            Ok(Setup {
                project: stored_path(&project)?,
                script,
            })
        })
        .transpose()
}

/// Whether the process that started this worker is gone.
fn orphaned(starter: u32) -> bool {
    #[cfg(unix)]
    let now = std::os::unix::process::parent_id();
    // No setup script is allowed there.
    #[cfg(not(unix))]
    let now = starter;
    now != starter
}

impl Chats {
    /// Caller holds the transaction that writes the rest of the schedule, and has deleted what
    /// was stored of its setup.
    pub(super) fn store_setup(
        &self,
        schedule: &str,
        setup: Option<&Setup>,
        enabled: bool,
    ) -> io::Result<()> {
        let Some(setup) = setup else {
            return Ok(());
        };
        for sql in [
            "UPDATE bot_schedules SET enabled=0 WHERE id=?",
            "UPDATE schedule_worktrees SET enabled=0 WHERE schedule=?",
            "UPDATE schedule_options SET enabled=0 WHERE schedule=? AND enabled IS NOT NULL",
        ] {
            self.db.execute(sql, [schedule]).map_err(db_err)?;
        }
        self.db
            .execute(
                "INSERT INTO schedule_setups(schedule,project,script,enabled) VALUES(?,?,?,?)",
                params![
                    schedule,
                    serde_json::to_vec(setup.project.as_os_str())?,
                    setup.script,
                    enabled
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// What a claimed run keeps. Caller holds the transaction that claims the slot.
    pub(super) fn reserve_setup(&self, job: &Schedule, run: Uuid) -> io::Result<()> {
        let Some(setup) = &job.options.setup else {
            return Ok(());
        };
        self.db
            .execute(
                "INSERT INTO schedule_run_setups(chat,schedule,project,script,state) VALUES(?,?,?,?,'planned')",
                params![
                    run.to_string(),
                    job.id.to_string(),
                    serde_json::to_vec(setup.project.as_os_str())?,
                    setup.script
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    fn setup_state(&self, run: &str) -> io::Result<Option<String>> {
        self.db
            .query_row(
                "SELECT state FROM schedule_run_setups WHERE chat=?",
                [run],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)
    }

    /// The script this run is set up with, or nothing when it has none. `read` finds the one the
    /// project has where the run works. Any other ends the run, and so does one that cannot be read.
    fn allowed_setup(
        &self,
        run: Uuid,
        read: impl FnOnce(&ruca_workspace::Store, &Project) -> io::Result<Option<CommandText>>,
    ) -> io::Result<Option<String>> {
        let allowed = self
            .db
            .query_row(
                "SELECT project,script,state='canceled' FROM schedule_run_setups WHERE chat=?",
                [run.to_string()],
                |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, String>(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_err)?;
        let Some((project, script, canceled)) = allowed else {
            return Ok(None);
        };
        if canceled {
            return Err(over());
        }
        let found = stored_path(&project).and_then(|project| {
            let store = self.catalog()?;
            read(&store, &store.get(&project)?)
        });
        let (why, changed) = match found {
            Ok(Some(found)) if found.content == script => return Ok(Some(script)),
            Ok(_) => (CHANGED.to_owned(), true),
            Err(e) => (
                format!("Could not read the project's setup script, so nothing ran. {e}"),
                false,
            ),
        };
        self.end_setup(run, Finished::without(&why), changed)?;
        Err(io::Error::other(why))
    }

    /// Before Git makes anything, so that a script that changed leaves no worktree behind.
    pub(super) fn check_setup(&self, run: Uuid, planned: &new_run::Planned) -> io::Result<()> {
        self.allowed_setup(run, |store, project| {
            // An earlier Ruca can have moved the automation to another project.
            if project.path != planned.project {
                return Ok(None);
            }
            store.new_worktree_setup(project, planned.base.as_deref())
        })
        .map(drop)
    }

    /// Starts the setup of a run in its new worktree. Whether it has one that still has to run.
    pub(super) fn start_setup(&self, run: Uuid, worker: &Path) -> io::Result<bool> {
        let id = run.to_string();
        if matches!(self.setup_state(&id)?.as_deref(), None | Some("done")) {
            return Ok(false);
        }
        let ready = self
            .db
            .execute(
                "UPDATE schedule_run_setups SET state='waiting',since=? WHERE chat=? AND state='planned'",
                params![now(), id],
            )
            .map_err(db_err)?;
        if ready != 1 {
            return Err(over());
        }
        // Its worktree exists by now, so the branch goes: the next claim makes no other.
        self.db
            .execute(
                "UPDATE schedule_run_options SET branch=NULL WHERE chat=?",
                [&id],
            )
            .map_err(db_err)?;
        let started = self
            .info(run)
            .and_then(|info| self.start_worker(WORKER, run, &info.cwd, worker));
        if let Err(e) = &started {
            self.end_setup(
                run,
                Finished::without(&format!("Setup could not start: {e}")),
                false,
            )?;
        }
        started.map(|()| true)
    }

    /// A worker holds this for as long as it lives. A time would not do: the computer can sleep.
    fn setup_lock(&self, run: &str) -> PathBuf {
        self.store
            .root
            .join("setup-runs")
            .join(format!("{run}.lock"))
    }

    /// The work of one setup worker. `starter` is the process of the scheduler that started it.
    pub(super) fn run_setup(&self, run: Uuid, starter: u32) -> io::Result<()> {
        let id = run.to_string();
        let path = self.setup_lock(&id);
        crate::private::directory(path.parent().expect("a folder of locks"))?;
        // Who asks whether it lives holds the lock for a moment.
        let alive = loop {
            if let Some(lock) = crate::private::try_lock(&path, true)? {
                break lock;
            }
            if self.setup_state(&id)?.as_deref() != Some("waiting") {
                return Err(invalid("setup already started"));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let done = self.set_up(run, starter);
        let _ = std::fs::remove_file(&path);
        drop(alive);
        done
    }

    fn set_up(&self, run: Uuid, starter: u32) -> io::Result<()> {
        let id = run.to_string();
        let claimed = self
            .db
            .execute(
                "UPDATE schedule_run_setups SET state='running' WHERE chat=? AND state='waiting'",
                [&id],
            )
            .map_err(db_err)?;
        if claimed != 1 {
            return Err(invalid("setup already started"));
        }
        let folder = self.info(run)?.cwd;
        let mut variables = Vec::new();
        let script = self.allowed_setup(run, |store, project| {
            if activity::closed(store.profile_dir(), &folder)? {
                return Err(io::Error::other("The worktree is being deleted."));
            }
            variables.extend(project.script_variables(&folder));
            store.worktree_setup(project, &folder)
        });
        // Otherwise the run has ended with the reason.
        let Ok(Some(script)) = script else {
            return Ok(());
        };
        let stop = || {
            // A busy database says nothing. The time limit still holds.
            if let Ok(state) = self.setup_state(&id)
                && state.as_deref() != Some("running")
            {
                return Some("Setup canceled.");
            }
            if orphaned(starter) {
                return Some(CLOSED);
            }
            (!folder.exists()).then_some(DELETED)
        };
        let finished = precheck::execute("Setup", &script, &variables, LIMIT_SECONDS, stop)
            .unwrap_or_else(|e| Finished::without(&format!("Setup failed: {e}")));
        self.end_setup(run, finished, false)
    }

    /// Records how the setup of a run ended, unless the run was canceled before.
    fn end_setup(&self, run: Uuid, finished: Finished, changed: bool) -> io::Result<()> {
        let id = run.to_string();
        let tx = crate::outlast(|| {
            rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
        })?;
        let ended = if finished.problem.is_none() {
            "passed"
        } else {
            "failed"
        };
        let recorded = tx
            .execute(
                "UPDATE schedule_run_setups SET state=?,since=? WHERE chat=? AND state IN ('planned','waiting','running')",
                params![ended, now(), id],
            )
            .map_err(db_err)?;
        tx.execute(
            "UPDATE schedule_run_setups SET stdout=?,stderr=? WHERE chat=?",
            params![finished.stdout, finished.stderr, id],
        )
        .map_err(db_err)?;
        if recorded == 1 && finished.problem.is_some() {
            tx.execute(
                "UPDATE bot_work SET error=? WHERE chat=?",
                params![finished.problem, id],
            )
            .map_err(db_err)?;
            if changed {
                // An earlier Ruca knows this state too.
                tx.execute(
                    "UPDATE schedule_run_options SET state='skipped_missed' WHERE chat=?",
                    [&id],
                )
                .map_err(db_err)?;
            }
        }
        tx.commit().map_err(db_err)
    }

    /// Ends the runs that are being set up, of an automation or the one run. A script that runs
    /// sees it and stops. Caller holds the transaction. Whether there was any.
    fn cancel_setups(&self, column: &str, id: &str, why: &str) -> io::Result<bool> {
        let pending = pending(column, "?1");
        self.db
            .execute(
                &format!(
                    "UPDATE schedule_run_options SET state='canceled' WHERE chat IN ({pending})"
                ),
                [id],
            )
            .map_err(db_err)?;
        let canceled = self
            .db
            .execute(
                &format!(
                    "UPDATE schedule_run_setups SET state='canceled' WHERE chat IN ({pending})"
                ),
                [id],
            )
            .map_err(db_err)?;
        self.db
            .execute(
                &format!(
                    "UPDATE bot_work SET error=?2 WHERE error IS NULL AND chat IN (
                        SELECT chat FROM schedule_run_setups WHERE {column}=?1 AND state='canceled')"
                ),
                [id, why],
            )
            .map_err(db_err)?;
        Ok(canceled > 0)
    }

    pub(super) fn cancel_schedule_setups(&self, schedule: &str) -> io::Result<()> {
        self.cancel_setups("schedule", schedule, options::CHANGED)
            .map(drop)
    }

    /// Stops the setup of one run, whose agent then never starts. The automation goes on.
    pub fn stop_setup(&self, run: Uuid) -> io::Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if !self.cancel_setups("chat", &run.to_string(), STOPPED)? {
            return Err(invalid("This run is not being set up any more."));
        }
        tx.commit().map_err(db_err)
    }

    /// The runs in these states: each with the folder its script runs in, and whether its worker
    /// lives or, unless it was canceled, may still start.
    fn setups(&self, states: &str) -> io::Result<Vec<(String, PathBuf, bool)>> {
        let rows = self
            .db
            .prepare(&format!(
                "SELECT u.chat,iif(u.state='canceled',0,u.since),c.cwd
                 FROM schedule_run_setups u JOIN chats c ON c.id=u.chat WHERE u.state IN ({states})"
            ))
            .map_err(db_err)?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, u64>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            })
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_err)?;
        let mut open = Vec::new();
        for (run, since, cwd) in rows {
            let held = match crate::private::try_lock(&self.setup_lock(&run), false) {
                Ok(lock) => lock.is_none(),
                Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                Err(e) => return Err(e),
            };
            let alive = held || now().abs_diff(since) < START_LIMIT;
            open.push((run, stored_path(&cwd)?, alive));
        }
        Ok(open)
    }

    /// Settles the setups whose worker is gone without a word, as after a crash, so that only
    /// live ones count as running and the run says why it ended. A worker that starts after that
    /// does nothing. Whether any lives.
    pub(in crate::chat) fn settle_setups(&self) -> io::Result<bool> {
        let mut any = false;
        for (run, _, alive) in self.setups(OPEN)? {
            any |= alive;
            if !alive {
                // No transaction of its own: a caller can hold one.
                let settled = self
                    .db
                    .execute(
                        &format!(
                            "UPDATE schedule_run_setups SET state='interrupted' WHERE chat=? AND state IN ({OPEN})"
                        ),
                        [&run],
                    )
                    .map_err(db_err)?;
                if settled == 1 {
                    self.db
                        .execute(
                            "UPDATE bot_work SET error=? WHERE chat=? AND error IS NULL",
                            [CUT_SHORT, &run],
                        )
                        .map_err(db_err)?;
                }
            }
        }
        Ok(any)
    }

    /// Whether a setup script runs, or is about to, in this folder or below it. One that was
    /// canceled goes on for a moment.
    pub fn sets_up_in(&self, folder: &Path) -> io::Result<bool> {
        let open = self.setups(&format!("{OPEN},'canceled'"))?;
        Ok(open
            .iter()
            .any(|(_, cwd, alive)| *alive && simplified_path(cwd).starts_with(folder)))
    }

    /// Whether the agent of this run waits for its setup, however long that takes.
    pub(super) fn setup_holds(&self, run: &str) -> io::Result<bool> {
        Ok(match self.setup_state(run)?.as_deref() {
            Some("passed") => true,
            Some("waiting" | "running") => {
                let open = self.setups(OPEN)?;
                open.iter().any(|(id, _, alive)| *alive && id == run)
            }
            _ => false,
        })
    }

    /// Whether any setup runs or has ended well with its agent still to start.
    pub(super) fn setup_pending(&self) -> io::Result<bool> {
        let passed = self
            .db
            .prepare(
                // Only one that `claim_checked` takes: an earlier Ruca can leave others behind.
                "SELECT u.chat,u.schedule FROM schedule_run_setups u JOIN bot_work w ON w.chat=u.chat
                    JOIN schedule_definitions s ON s.id=u.schedule WHERE u.state='passed' AND s.enabled=1
                    AND NOT EXISTS(SELECT 1 FROM scheduler_blocked)",
            )
            .map_err(db_err)?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db_err)?;
        Ok(self.settle_setups()? || self.any_readable(passed)?)
    }

    /// Caller holds the transaction that claims the run, whose setup ended well.
    pub(super) fn setup_done(&self, run: &str) -> io::Result<()> {
        self.db
            .execute(
                "UPDATE schedule_run_setups SET state='done' WHERE chat=? AND state='passed'",
                [run],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// How the setup of a run goes or went. For this computer's owner only.
    pub fn run_setup_of(&self, run: Uuid) -> io::Result<Option<RunSetup>> {
        let id = run.to_string();
        let output = self
            .db
            .query_row(
                "SELECT stderr,stdout FROM schedule_run_setups WHERE chat=?",
                [&id],
                |r| Ok([r.get(0)?, r.get(1)?]),
            )
            .optional()
            .map_err(db_err)?;
        let Some(output) = output else {
            return Ok(None);
        };
        Ok(Some(RunSetup {
            active: self.setup_holds(&id)?,
            output: precheck::shown(output),
        }))
    }
}
