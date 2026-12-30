//! What the command line made or changed. An agent can run it, so such an automation is off, and
//! nothing but the window of Ruca switches it on: there its user has read what it runs.
use super::{local::BotTarget, *};
#[cfg(test)]
mod tests;

/// Why an automation is off until its user switches it on in the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Proposed {
    /// The command line made it, and nobody has switched it on yet.
    Created,
    /// The user's own automation, which the command line changed since.
    Changed,
}

/// Where the user does what a command may not.
pub const SWITCH_ON: &str = "Its user switches it on in Ruca: Automations, a click on its name, and Switch on below what it runs.";
const IN_THE_WINDOW: &str = "The command line made or changed this automation, so it stays off.";

/// An earlier Ruca does not know this table and shows the automation as paused. The triggers keep
/// it from resuming one, in each table that can hold the state.
pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS schedule_proposals(schedule TEXT PRIMARY KEY, made INTEGER NOT NULL);
         CREATE TRIGGER IF NOT EXISTS schedule_proposal_removed AFTER DELETE ON bot_schedules
            BEGIN DELETE FROM schedule_proposals WHERE schedule=OLD.id; END;",
    )
    .map_err(db_err)?;
    for (table, id) in [
        ("bot_schedules", "id"),
        ("schedule_worktrees", "schedule"),
        ("schedule_options", "schedule"),
        ("schedule_setups", "schedule"),
    ] {
        db.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS {table}_proposal_guard BEFORE UPDATE OF enabled ON {table}
                WHEN NEW.enabled<>0 AND EXISTS(SELECT 1 FROM schedule_proposals WHERE schedule=NEW.{id})
                BEGIN SELECT RAISE(ABORT,'The command line made or changed this automation. Update Ruca to switch it on.'); END;"
        ))
        .map_err(db_err)?;
    }
    Ok(())
}

/// What `schedule_proposals.made` says: 0 for a change, 1 for a new one, 2 for a new one that its
/// user edited since.
pub(super) fn stored(made: Option<bool>) -> Option<Proposed> {
    made.map(|made| match made {
        true => Proposed::Created,
        false => Proposed::Changed,
    })
}

fn denied(why: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, why.into())
}

impl Chats {
    /// Caller holds the transaction that made or changed the automation and switched it off. One
    /// that the command line made stays so when it changes it.
    pub(super) fn propose(&self, schedule: Uuid, made: bool) -> io::Result<()> {
        self.db
            .execute(
                "INSERT OR IGNORE INTO schedule_proposals(schedule,made) VALUES(?,?)",
                params![schedule.to_string(), made],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Its user edited it in the window, so no command may remove it any more. It still waits.
    pub(super) fn keep_edited(&self, schedule: Uuid) -> io::Result<()> {
        self.db
            .execute(
                "UPDATE schedule_proposals SET made=2 WHERE schedule=? AND made=1",
                [schedule.to_string()],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Every way to switch an automation on leads through here.
    pub(super) fn check_accepted(&self, schedule: &str) -> io::Result<()> {
        let proposed: bool = self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM schedule_proposals WHERE schedule=?)",
                [schedule],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if proposed {
            return Err(denied(format!("{IN_THE_WINDOW} {SWITCH_ON}")));
        }
        Ok(())
    }

    /// The user read what this automation runs, for whom and where, and switches it on. Only the
    /// window calls this: no command and no paired device may.
    pub fn switch_on_proposed(&self, read: &Schedule, target: &BotTarget) -> io::Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        self.checked_schedule(read)?;
        if BotTarget::capture(&self.bot(read.bot)?)? != *target {
            return Err(invalid(
                "The bot of this automation changed. Read again what it runs.",
            ));
        }
        if read.options.terminal {
            self.review_terminal_role(read.id, target, &read.prompt)?;
        }
        let id = read.id.to_string();
        tx.execute("DELETE FROM schedule_proposals WHERE schedule=?", [&id])
            .map_err(db_err)?;
        self.store_state(read.id, true)?;
        tx.commit().map_err(db_err)
    }

    /// Removes an automation that the command line made and its user neither edited nor switched on.
    pub fn remove_proposed(&self, read: &Schedule) -> io::Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        self.checked_schedule(read)?;
        let removable: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM schedule_proposals WHERE schedule=? AND made=1)",
                [read.id.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if !removable {
            return Err(denied(
                "Only an automation that the command line made and that its user neither edited nor switched on can be removed here. Its user deletes this one in Ruca: Automations, a right-click on its name, Delete.",
            ));
        }
        self.delete_schedule(read.id)?;
        tx.commit().map_err(db_err)
    }

    /// Whether the caller may start a run now. A chat that has to ask must not get around its
    /// question with an automation that may do more. As with `respond-to-approval`, this stops an
    /// agent that does not hide who it is: nothing in the same account can tell for certain.
    pub fn check_run_caller(&self, job: &Schedule) -> io::Result<()> {
        if !Self::called_by_agent() || self.no_wider_than(job, self.proven_chat()?)? {
            return Ok(());
        }
        Err(denied(
            "The permissions of this automation can be wider than those of your chat. Its user starts it in Ruca: Automations, a right-click on its name, Run now.",
        ))
    }

    fn no_wider_than(&self, job: &Schedule, chat: Option<Uuid>) -> io::Result<bool> {
        let Some(chat) = chat else {
            return Ok(false);
        };
        let (info, own) = (self.info(chat)?, self.stored_options(chat)?.permission);
        if self.plan_mode(chat)? == Some(true) {
            return Ok(false);
        }
        if own.as_deref() == Some("full-access") {
            return Ok(true);
        }
        // Run now skips the precheck. A script runs unasked, a continued conversation has permissions of its own, a
        // terminal the user's settings for it, and an argument can open another folder.
        let options = &job.options;
        if options.setup.is_some()
            || options.reuse_session
            || options.terminal
            || options.extra_args.is_some()
        {
            return Ok(false);
        }
        let bot = self.bot(job.bot)?;
        let same_place =
            job.new_run.is_none() && info.cwd == bot.cwd && info.provider == bot.provider;
        // Without a mode both have what the agent's own settings say for this folder.
        let asks = bot.settings.permission.as_deref() == Some("ask");
        Ok(same_place && (asks || own.is_none()))
    }
}
