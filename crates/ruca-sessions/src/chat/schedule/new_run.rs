//! Orca's New run mode: every run works in a worktree made for it.
//!
//! The claimed slot records the chat with the worktree's planned folder before
//! Git creates anything. A run cut short in between keeps that one record: it is
//! never claimed, created or started again, and its chat cannot run elsewhere.
use super::*;
use ruca_workspace::{
    ProjectKind,
    lineage::{Checkout, CreationSource},
    simplified_path,
};

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NewRun {
    /// The branch, tag or commit each worktree starts from; the project's own base when absent.
    pub base: Option<String>,
}

/// The worktree a claimed run still has to create.
pub(super) struct Planned {
    pub(super) project: PathBuf,
    pub(super) branch: String,
    pub(super) path: PathBuf,
    pub(super) base: Option<String>,
}

/// How long a claimed run may take to start its agent. Checking out a large
/// repository comes first in a new run.
pub(in crate::chat) fn start_wait(own_worktree: bool) -> u64 {
    if own_worktree {
        10 * 60 * 1000
    } else {
        LATEST_START.as_millis() as u64
    }
}

/// An earlier Ruca knows only `bot_schedules`. There a new-run schedule stays
/// disabled and the trigger refuses to enable it, so it never runs in the
/// project's own folder. Its real state is in `schedule_worktrees`.
pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS schedule_worktrees(
            schedule TEXT PRIMARY KEY, base TEXT, enabled INTEGER NOT NULL);
         CREATE TRIGGER IF NOT EXISTS schedule_worktree_guard BEFORE UPDATE OF enabled ON bot_schedules
            WHEN NEW.enabled<>0 AND EXISTS(SELECT 1 FROM schedule_worktrees WHERE schedule=NEW.id)
            BEGIN SELECT RAISE(ABORT,'This automation runs in a new worktree each time. Update Ruca to manage it.'); END;
         CREATE TRIGGER IF NOT EXISTS schedule_worktree_removed AFTER DELETE ON bot_schedules
            BEGIN DELETE FROM schedule_worktrees WHERE schedule=OLD.id; END;",
    )
    .map_err(db_err)
}

/// Orca's `auto-<name>-<time>`, with an ID so that no two runs share a branch.
fn branch_name(name: &str, slot: u64) -> String {
    let mut slug = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.chars().take(40).collect();
    let slug = match slug.trim_end_matches('-') {
        "" => "run",
        slug => slug,
    };
    let time = i64::try_from(slot)
        .ok()
        .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
        .map_or_else(String::new, |at| at.strftime("-%Y%m%dT%H%M").to_string());
    let id = Uuid::new_v4().simple().to_string();
    format!("auto-{slug}{time}-{}", &id[..8])
}

impl Chats {
    pub(super) fn catalog(&self) -> io::Result<ruca_workspace::Store> {
        let profile = self
            .store
            .root
            .parent()
            .ok_or_else(|| invalid("The session store has no profile directory"))?;
        Ok(ruca_workspace::Store::new(profile.to_owned()))
    }

    /// Caller holds the write transaction that also claims the slot.
    pub(super) fn reserve_run(
        &self,
        job: &Schedule,
        slot: u64,
        scheduled: bool,
    ) -> io::Result<(Uuid, Option<Planned>)> {
        let mut bot = self.bot(job.bot)?;
        let planned = job
            .new_run
            .as_ref()
            .map(|new_run| -> io::Result<Planned> {
                let branch = branch_name(&job.name, slot);
                let path = self
                    .catalog()?
                    .default_worktree_path(&bot.cwd, &branch)
                    // Creation refuses this project with the reason. Keep the claim until then.
                    .unwrap_or_else(|_| self.store.root.join(&branch));
                Ok(Planned {
                    project: bot.cwd.clone(),
                    branch,
                    path,
                    base: new_run.base.clone(),
                })
            })
            .transpose()?;
        if let Some(planned) = &planned {
            bot.cwd = planned.path.clone();
        }
        // The automation's own arguments win over its bot's settings.
        for extra in extra_args::parse(
            bot.provider,
            job.options.extra_args.as_deref().unwrap_or_default(),
        )? {
            match extra.kind {
                extra_args::Kind::Model => {
                    bot.settings.model = None;
                    bot.settings.effort = None;
                    bot.settings.fast = false;
                }
                extra_args::Kind::Effort => bot.settings.effort = None,
                extra_args::Kind::Directory => {}
            }
        }
        let chat = self.insert_task(&bot, &job.name)?;
        self.db
            .execute(
                "INSERT INTO scheduled_work(schedule,slot,chat) VALUES(?,?,?)",
                params![job.id.to_string(), slot, chat.to_string()],
            )
            .map_err(db_err)?;
        self.review_run_copies(job, chat)?;
        self.store_run_options(
            job,
            chat,
            planned.as_ref().map(|p| p.branch.as_str()),
            scheduled,
        )?;
        if job.options.terminal {
            self.reserve_terminal(chat)?;
        }
        self.forget_old_runs(&job.id.to_string())?;
        Ok((chat, planned))
    }

    /// Start a claimed run once. A worktree that cannot be created fails the run. One with a
    /// setup script gets its agent with a later claim, once the script ended well.
    pub(super) fn start_run(
        &self,
        chat: Uuid,
        prompt: &str,
        worker: &Path,
        reservation: bots::resend::Reservation,
        worktree: Option<Planned>,
    ) -> io::Result<u64> {
        if let Err(e) = self.check_terminal(chat) {
            self.record_task_failure(chat, &e, None)?;
            return Err(e);
        }
        if let Some(planned) = &worktree {
            self.check_setup(chat, planned)?;
        }
        if let Some(planned) = worktree
            && let Err(e) = self
                .info(chat)
                // An agent that cannot start must not leave a worktree behind.
                .and_then(|info| info.provider.executable())
                .and_then(|_| self.create_run_worktree(chat, &planned))
        {
            let e = io::Error::new(
                e.kind(),
                format!("Could not create a worktree for this run. {e}"),
            );
            self.record_task_failure(chat, &e, None)?;
            return Err(e);
        }
        if self.start_setup(chat, worker)? {
            return Ok(0);
        }
        self.submit_task(chat, prompt, worker, Some(reservation))
    }

    pub(super) fn create_run_worktree(&self, chat: Uuid, planned: &Planned) -> io::Result<()> {
        let store = self.catalog()?;
        let project = store
            .get(&planned.project)
            .ok()
            .filter(|p| p.kind == ProjectKind::Git && p.path == simplified_path(&planned.project))
            .ok_or_else(|| {
                io::Error::other(format!(
                    "{} is not a Git project in Ruca. Edit the automation and choose a project.",
                    planned.project.display()
                ))
            })?;
        let workspace = store.create_worktree_with(
            &project,
            &planned.branch,
            None,
            planned.base.as_deref(),
            None,
        )?;
        // A chat's folder is canonical. The planned one may name the same place through a link.
        let cwd = workspace.path.canonicalize()?;
        if cwd != planned.path {
            self.db
                .execute(
                    "UPDATE chats SET cwd=? WHERE id=?",
                    params![serde_json::to_vec(cwd.as_os_str())?, chat.to_string()],
                )
                .map_err(db_err)?;
        }
        // Only the sidebar's source filter depends on this record. The run goes ahead without it.
        let _ = Checkout::read(&project.path, &workspace.path).and_then(|pin| {
            store.record_workspace_creation(&project, &workspace, &pin, CreationSource::Automation)
        });
        Ok(())
    }

    pub(in crate::chat) fn store_enabled(&self, id: &str, enabled: bool) -> io::Result<()> {
        if enabled {
            self.check_accepted(id)?;
        }
        self.cancel_prechecks(id)?;
        for sql in [
            "UPDATE schedule_setups SET enabled=? WHERE schedule=?",
            "UPDATE schedule_options SET enabled=? WHERE schedule=? AND enabled IS NOT NULL",
        ] {
            let guarded = self.db.execute(sql, params![enabled, id]).map_err(db_err)?;
            if guarded != 0 {
                return Ok(());
            }
        }
        let new_run = self
            .db
            .execute(
                "UPDATE schedule_worktrees SET enabled=? WHERE schedule=?",
                params![enabled, id],
            )
            .map_err(db_err)?;
        if new_run == 0 {
            self.db
                .execute(
                    "UPDATE bot_schedules SET enabled=? WHERE id=?",
                    params![enabled, id],
                )
                .map_err(db_err)?;
        }
        Ok(())
    }

    /// Caller holds the transaction that writes the rest of the schedule.
    pub(super) fn store_new_run(
        &self,
        id: Uuid,
        new_run: Option<&NewRun>,
        enabled: bool,
    ) -> io::Result<()> {
        let id = id.to_string();
        self.db
            .execute("DELETE FROM schedule_worktrees WHERE schedule=?", [&id])
            .map_err(db_err)?;
        if let Some(new_run) = new_run {
            self.db
                .execute("UPDATE bot_schedules SET enabled=0 WHERE id=?", [&id])
                .map_err(db_err)?;
            self.db
                .execute(
                    "INSERT INTO schedule_worktrees(schedule,base,enabled) VALUES(?,?,?)",
                    params![id, new_run.base, enabled],
                )
                .map_err(db_err)?;
        }
        self.store_enabled(&id, enabled)
    }
}
