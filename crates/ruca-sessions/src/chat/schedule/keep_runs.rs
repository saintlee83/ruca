//! Orca's limit on the run history: an automation keeps its last 100 runs.
//!
//! Only records go. A chat with messages stays with the row that says which automation made it,
//! and so does the newest run of each terminal, which opens it. The time slot of a removed run
//! stays for a while, because a clock that is set back may come to it again.
use super::*;
use bots::delete;
#[cfg(test)]
mod tests;

pub(super) const KEPT: u32 = 100;
/// The slot of a removed run is still in `scheduled_work`, with this before the chat it had.
pub(super) const REMOVED: &str = "chat LIKE '-%'";
/// Removed with each new run, so that a long history from an earlier Ruca goes little by little.
const AT_ONCE: u32 = 20;
/// shortcut: a clock set back by more than this can start a run again for the slot of one that is
/// no longer in the history. Keep the slots for longer if that ever happens.
const SLOTS_KEPT_MS: u64 = 7 * 24 * 60 * 60 * 1000;

impl Chats {
    /// Caller holds the transaction that adds a run.
    pub(super) fn forget_old_runs(&self, schedule: &str) -> io::Result<()> {
        let old = self
            .db
            .prepare(&format!(
                "SELECT sw.chat FROM scheduled_work sw WHERE sw.schedule=?1 AND NOT sw.{REMOVED}
                   AND sw.rowid<(SELECT rowid FROM scheduled_work WHERE schedule=?1 AND NOT {REMOVED}
                        ORDER BY rowid DESC LIMIT 1 OFFSET ?2)
                   AND sw.chat IN (SELECT chat FROM ended_unstarted_runs)
                   AND NOT EXISTS(SELECT 1 FROM turns WHERE chat=sw.chat)
                   AND NOT EXISTS(SELECT 1 FROM schedule_run_options o WHERE o.chat=sw.chat
                        AND o.state IN ('waiting','running','passed','deferred'))
                   AND NOT EXISTS(SELECT 1 FROM schedule_run_turns r JOIN turns t ON t.number=r.turn
                        WHERE r.run=sw.chat AND t.state IN ('queued','running'))
                   AND NOT EXISTS(SELECT 1 FROM schedule_terminal_runs t WHERE t.run=sw.chat
                        AND t.session IS NOT NULL AND NOT EXISTS(
                            SELECT 1 FROM schedule_terminal_runs n JOIN scheduled_work later ON later.chat=n.run
                            WHERE n.session=t.session AND later.rowid>sw.rowid))
                 ORDER BY sw.rowid LIMIT ?3"
            ))
            .map_err(db_err)?
            .query_map(params![schedule, KEPT - 1, AT_ONCE], |r| r.get(0))
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<String>>>()
            .map_err(db_err)?;
        for run in old {
            // Its request, asked again, still finds that it ran.
            self.db
                .execute(
                    "UPDATE manual_schedule_runs SET chat='-'||chat WHERE chat=?",
                    [&run],
                )
                .map_err(db_err)?;
            self.db
                .execute(
                    "UPDATE scheduled_work SET chat='-'||chat WHERE chat=?",
                    [&run],
                )
                .map_err(db_err)?;
            for table in [
                "schedule_run_turns",
                "schedule_terminal_runs",
                "schedule_copy_reviews",
            ] {
                self.db
                    .execute(&format!("DELETE FROM {table} WHERE run=?"), [&run])
                    .map_err(db_err)?;
            }
            delete::release(&self.db, &run, None)?;
        }
        self.db
            .execute(
                &format!("DELETE FROM scheduled_work WHERE schedule=? AND {REMOVED} AND slot<?"),
                params![schedule, now().saturating_sub(SLOTS_KEPT_MS)],
            )
            .map_err(db_err)?;
        Ok(())
    }
}
