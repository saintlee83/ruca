//! Orca's Reuse: a run goes on in the conversation of the automation's last run.
//!
//! A run keeps a record of its own, like any other, and `schedule_run_turns` names the
//! conversation and the turn it was sent as. The record of a run that continued another
//! conversation has an empty chat, which no list shows.
use super::*;
#[cfg(test)]
mod tests;

const BUSY: &str = "The conversation this automation continues is busy with another turn. Run it again when that turn is over.";

/// `ended_unstarted_runs` is replaced so that an earlier Ruca hides the empty chats too. It
/// otherwise ignores Reuse and starts a new conversation each time, as it always did.
pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS schedule_reuse(schedule TEXT PRIMARY KEY);
         CREATE TRIGGER IF NOT EXISTS schedule_reuse_removed AFTER DELETE ON bot_schedules
            BEGIN DELETE FROM schedule_reuse WHERE schedule=OLD.id;
            UPDATE schedule_run_options SET state='canceled' WHERE schedule=OLD.id AND state='deferred'; END;
         CREATE TABLE IF NOT EXISTS schedule_run_turns(
            run TEXT PRIMARY KEY, chat TEXT NOT NULL, turn INTEGER NOT NULL UNIQUE);
         CREATE INDEX IF NOT EXISTS schedule_run_chats ON schedule_run_turns(chat,turn);
         CREATE TABLE IF NOT EXISTS manual_schedule_runs(
            request TEXT PRIMARY KEY,schedule TEXT NOT NULL,chat TEXT UNIQUE NOT NULL);
         DROP VIEW IF EXISTS ended_unstarted_runs;
         CREATE VIEW ended_unstarted_runs AS
            SELECT chat FROM schedule_run_options r
            WHERE state IN ('skipped_precheck','skipped_missed','canceled')
              AND NOT EXISTS(SELECT 1 FROM turns WHERE chat=r.chat)
            UNION ALL SELECT run FROM schedule_run_turns WHERE chat<>run
            UNION ALL SELECT run FROM schedule_terminal_runs;",
    )
    .map_err(db_err)
}

/// A turn of a conversation that an automation sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatRun {
    pub id: Uuid,
    pub turn: u64,
    pub schedule: Uuid,
    /// The automation's name when it ran.
    pub name: String,
    /// Started with Run now rather than by the schedule.
    pub manual: bool,
    pub slot_ms: u64,
    /// The Automations page still lists it: not deleted since, and not a bot's Look around.
    pub exists: bool,
}

impl Chats {
    /// The turns among `turns` that automations sent to this conversation. Runs of an earlier
    /// Ruca are left out: it did not record which turn was theirs.
    pub fn chat_runs(
        &self,
        chat: Uuid,
        turns: std::ops::RangeInclusive<u64>,
    ) -> io::Result<Vec<ChatRun>> {
        let mut q = self
            .db
            .prepare_cached(
                "SELECT t.run,t.turn,sw.schedule,w.title,sw.slot,
                    EXISTS(SELECT 1 FROM manual_schedule_runs WHERE chat=t.run),
                    EXISTS(SELECT 1 FROM bot_schedules WHERE id=sw.schedule)
                        AND NOT EXISTS(SELECT 1 FROM bot_look_arounds WHERE schedule=sw.schedule)
                 FROM schedule_run_turns t JOIN scheduled_work sw ON sw.chat=t.run
                 JOIN bot_work w ON w.chat=t.run WHERE t.chat=? AND t.turn BETWEEN ? AND ?",
            )
            .map_err(db_err)?;
        let id = |r: &rusqlite::Row<'_>, n| {
            r.get::<_, String>(n)?
                .parse()
                .map_err(|_| rusqlite::Error::InvalidQuery)
        };
        q.query_map(params![chat.to_string(), turns.start(), turns.end()], |r| {
            Ok(ChatRun {
                id: id(r, 0)?,
                turn: r.get(1)?,
                schedule: id(r, 2)?,
                name: r.get(3)?,
                slot_ms: r.get(4)?,
                manual: r.get(5)?,
                exists: r.get(6)?,
            })
        })
        .map_err(db_err)?
        .collect::<rusqlite::Result<_>>()
        .map_err(db_err)
    }

    /// Caller holds the transaction that writes the rest of the schedule.
    pub(super) fn store_reuse(&self, schedule: &str, reuse: bool) -> io::Result<()> {
        let sql = if reuse {
            "INSERT OR IGNORE INTO schedule_reuse(schedule) VALUES(?)"
        } else {
            "DELETE FROM schedule_reuse WHERE schedule=?"
        };
        self.db.execute(sql, [schedule]).map_err(db_err)?;
        Ok(())
    }

    /// Caller holds the transaction that admits the turn.
    pub(in crate::chat) fn record_run_turn(
        &self,
        run: Uuid,
        chat: Uuid,
        turn: u64,
    ) -> io::Result<files::Publication> {
        let copies = self.attach_run_copies(run, chat, turn)?;
        self.db
            .execute(
                "INSERT INTO schedule_run_turns(run,chat,turn) VALUES(?,?,?)",
                params![run.to_string(), chat.to_string(), turn],
            )
            .map_err(db_err)?;
        Ok(copies)
    }

    /// The conversation a run was sent in, and as which turn. A run sent by an earlier Ruca
    /// has the first turn of its own chat, and one not sent yet has none.
    pub(in crate::chat) fn run_turn(&self, run: &str) -> io::Result<(String, Option<u64>)> {
        let sent = self
            .db
            .query_row(
                "SELECT chat,turn FROM schedule_run_turns WHERE run=?",
                [run],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        if let Some(sent) = sent {
            return Ok(sent);
        }
        let first = self
            .db
            .query_row("SELECT min(number) FROM turns WHERE chat=?", [run], |r| {
                r.get(0)
            })
            .map_err(db_err)?;
        Ok((run.to_owned(), first))
    }

    /// The conversation a run was sent in: its own, or the one it continued.
    pub fn run_chat(&self, run: Uuid) -> io::Result<Uuid> {
        let (chat, _) = self.run_turn(&run.to_string())?;
        chat.parse().map_err(io::Error::other)
    }

    /// The newest conversation of this automation that its bot can go on with. Like Orca, one
    /// that is gone, or that belongs to another agent or workspace than the automation now
    /// names, is passed over. So is one started with extra arguments, which Reuse excludes.
    pub(in crate::chat) fn conversation(&self, job: &Schedule) -> io::Result<Option<Uuid>> {
        // A terminal run goes on in a terminal, see `continue_terminal`.
        if !job.options.reuse_session || job.options.terminal {
            return Ok(None);
        }
        self.db
            .query_row(
                "SELECT c.id FROM scheduled_work sw JOIN bot_work w ON w.chat=sw.chat
                 JOIN bots b ON b.id=w.bot
                 LEFT JOIN schedule_run_turns t ON t.run=sw.chat
                 JOIN chats c ON c.id=COALESCE(t.chat,sw.chat)
                 WHERE sw.schedule=?1 AND w.bot=?2 AND c.cwd=b.cwd AND c.provider=b.provider
                   AND c.thread IS NOT NULL
                   AND NOT EXISTS(SELECT 1 FROM schedule_run_options o
                        WHERE o.chat=c.id AND o.extra_args IS NOT NULL)
                 ORDER BY sw.rowid DESC LIMIT 1",
                [job.id.to_string(), job.bot.to_string()],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(db_err)?
            .map(|id| id.parse().map_err(io::Error::other))
            .transpose()
    }

    /// Whether a run whose precheck passed, or could not start yet, can go on now. While its bot is paused or the user's
    /// turn runs in its conversation it is deferred, which keeps the precheck's answer, until its
    /// grace is over. That also counts for one that is `late` for another reason.
    /// Caller holds the transaction.
    pub(super) fn ready_to_continue(
        &self,
        job: &Schedule,
        run: &str,
        slot: u64,
        at: u64,
        late: bool,
    ) -> io::Result<bool> {
        let deferred = self.deferred(run)?;
        let busy = self.bot(job.bot)?.paused
            || match self.free_conversation(job) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => true,
                other => other.map(|_| false)?,
            };
        if !busy && !deferred && !late {
            return Ok(true);
        }
        if job.options.missed(slot, at) {
            self.db
                .execute(
                    "UPDATE schedule_run_options SET state='skipped_missed' WHERE chat=?",
                    [run],
                )
                .map_err(db_err)?;
            self.db
                .execute(
                    "UPDATE bot_work SET error=? WHERE chat=?",
                    [options::MISSED, run],
                )
                .map_err(db_err)?;
            return Ok(false);
        }
        if busy && !deferred {
            self.db
                .execute(
                    "UPDATE schedule_run_options SET state='deferred' WHERE chat=?",
                    [run],
                )
                .map_err(db_err)?;
        }
        Ok(!busy)
    }

    pub(super) fn deferred(&self, run: &str) -> io::Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM schedule_run_options WHERE chat=? AND state='deferred')",
                [run],
                |r| r.get(0),
            )
            .map_err(db_err)
    }

    /// The user's turn, or a pause of the bot, can also start between the claim of a run and its
    /// own turn. The run then
    /// waits like one that found it before. Run now reports the busy conversation instead.
    /// A worktree of its own exists by now, so the branch goes: the next claim makes no other.
    pub(in crate::chat) fn defer_claimed(&self, schedule: Uuid, run: Uuid) -> io::Result<bool> {
        let job = self.schedule_by_id(schedule)?;
        if !self.bot(job.bot)?.paused
            && !matches!(self.free_conversation(&job), Err(e) if e.kind() == io::ErrorKind::WouldBlock)
        {
            return Ok(false);
        }
        let changed = self
            .db
            .execute(
                "INSERT INTO schedule_run_options(chat,schedule,state)
                 SELECT ?1,?2,'deferred' WHERE NOT EXISTS(SELECT 1 FROM manual_schedule_runs WHERE chat=?1)
                 ON CONFLICT(chat) DO UPDATE SET state='deferred',branch=NULL
                    WHERE state='started' OR state IS NULL",
                [run.to_string(), schedule.to_string()],
            )
            .map_err(db_err)?;
        Ok(changed == 1)
    }

    /// The conversation the next run continues, refused while another turn runs in it.
    pub(in crate::chat) fn free_conversation(&self, job: &Schedule) -> io::Result<Option<Uuid>> {
        let Some(chat) = self.conversation(job)? else {
            return Ok(None);
        };
        self.reconcile(chat)?;
        let busy: bool = self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM turns WHERE chat=? AND state IN ('queued','running'))",
                [chat.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        if busy {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, BUSY));
        }
        Ok(Some(chat))
    }
}
