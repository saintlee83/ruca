//! Orca's nightly Tidy-up of a bot's memory: which bot owes one, what its last run did, and the
//! undo of that run. The window that claims a night starts the agent, whose answer goes through
//! the same check as one the owner asked for.
//!
//! Off until the owner turns it on. A night is claimed before its agent starts, so it is spent
//! also when the run fails or Ruca ends.
use super::*;
use crate::chat::{
    bots::{by_hand::WAITS, delete},
    memory::{
        self, Entry,
        tidy::{Change, Snapshot},
    },
};
use rusqlite::Transaction;

#[cfg(test)]
mod tests;

/// Orca's time of night, on this computer's clock.
const NIGHT: &str = "FREQ=DAILY;BYHOUR=3";
/// Orca's limit on failed runs in a row, after which it stays off until turned on again.
pub const FAILURES: u32 = 10;
/// Longer than an agent is given, so a run without an end after this was cut off.
const RUN_LIMIT_MS: u64 = 10 * 60 * 1000;
/// A night this far ahead was set by a clock that ran ahead. A change of the time zone moves it by less.
const AHEAD_MS: u64 = 2 * 24 * 60 * 60 * 1000;
const UNFINISHED: &str = "The last tidy-up didn’t finish, so nothing changed.";

/// `error` tells the owner about the last run, also about one that saved only a part. `first` to
/// `last` are the history entries of the last run that changed something.
pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_tidy_ups(
            bot TEXT PRIMARY KEY, on_since INTEGER, night INTEGER NOT NULL DEFAULT 0,
            failures INTEGER NOT NULL DEFAULT 0, seen INTEGER NOT NULL DEFAULT 0,
            started INTEGER, ended INTEGER, error TEXT,
            tidied INTEGER, first INTEGER, last INTEGER, undone INTEGER NOT NULL DEFAULT 0);
         CREATE TRIGGER IF NOT EXISTS bot_tidy_up_removed AFTER DELETE ON bots
            BEGIN DELETE FROM bot_tidy_ups WHERE bot=OLD.id; END;",
    )
    .map_err(db_err)
}

/// A claimed night.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Night {
    pub bot: Uuid,
    started: u64,
}

pub struct Tidied {
    pub at_ms: u64,
    /// Names this run to [`Chats::undo_tidy_up`].
    pub first: u64,
    pub changes: Vec<Entry>,
    pub undone: bool,
}

pub struct TidyUp {
    pub on: bool,
    /// It turned itself off after [`FAILURES`] failed runs in a row.
    pub gave_up: bool,
    pub running: bool,
    /// What the owner has to know about the last run.
    pub error: Option<String>,
    /// The last run that changed something.
    pub last: Option<Tidied>,
}

fn count(changes: usize) -> String {
    format!("{changes} change{}", if changes == 1 { "" } else { "s" })
}

/// Nobody sees these before they are saved. As in Orca, one run takes out at most a quarter of the
/// facts, or one. Later changes that would go past it are left out.
fn within_loss(facts: usize, changes: Vec<Change>) -> Vec<Change> {
    let mut left = (facts / 4).max(1);
    changes
        .into_iter()
        .filter(|change| {
            let lost = change.facts().len() - usize::from(change.text().is_some());
            let fits = lost <= left;
            if fits {
                left -= lost;
            }
            fits
        })
        .collect()
}

impl Chats {
    pub fn tidy_up(&self, bot: Uuid) -> io::Result<TidyUp> {
        self.bot(bot)?;
        type Row = (
            bool,
            u32,
            Option<u64>,
            Option<u64>,
            Option<String>,
            Option<(u64, u64, u64)>,
            bool,
        );
        let row: Option<Row> = self
            .db
            .query_row(
                "SELECT on_since IS NOT NULL,failures,started,ended,error,tidied,first,last,undone
                 FROM bot_tidy_ups WHERE bot=?",
                [bot.to_string()],
                |r| {
                    let last = match r.get(5)? {
                        Some(at) => Some((at, r.get(6)?, r.get(7)?)),
                        None => None,
                    };
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        last,
                        r.get(8)?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?;
        let (on, failures, started, ended, error, last, undone) = row.unwrap_or_default();
        let open = started.filter(|_| ended.is_none());
        // The clock can have moved back since the start.
        let running = open.is_some_and(|at| now().abs_diff(at) < RUN_LIMIT_MS);
        // A run counts as failed from its start until it ends well.
        let gave_up = on && !running && failures >= FAILURES;
        let last = last
            .map(|(at_ms, first, last)| {
                Ok::<_, io::Error>(Tidied {
                    at_ms,
                    first,
                    changes: self.memory_history_between(bot, first, last)?,
                    undone,
                })
            })
            .transpose()?;
        Ok(TidyUp {
            on: on && !gave_up,
            gave_up,
            running,
            error: match open {
                Some(_) if !running => Some(UNFINISHED.to_owned()),
                _ => error,
            },
            last,
        })
    }

    /// Turns a bot's nightly tidy-up on or off. It never starts one: the first is the next night's.
    pub fn set_tidy_up(&self, bot: Uuid, on: bool) -> io::Result<()> {
        let kept = self
            .db
            .execute(
                "INSERT INTO bot_tidy_ups(bot,on_since) SELECT id,?2 FROM bots WHERE id=?1
                 ON CONFLICT(bot) DO UPDATE SET on_since=excluded.on_since,failures=0,error=NULL",
                params![bot.to_string(), on.then(now)],
            )
            .map_err(db_err)?;
        if kept == 0 {
            return Err(invalid("This bot is no longer registered."));
        }
        Ok(())
    }

    /// Takes the night of one bot that owes a tidy-up at `at`, so that no other window does. One
    /// that Ruca was closed or the computer asleep for is owed until the next. While the bot is
    /// paused or at work it stays owed; without a new fact it is skipped.
    pub fn claim_tidy_up(&self, at: u64) -> io::Result<Option<Night>> {
        let night = Calendar::parse(NIGHT, None)?.latest(at)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        tx.execute(
            "UPDATE bot_tidy_ups SET night=min(night,?1),on_since=min(on_since,?1)
             WHERE night>?2 OR on_since>?2",
            params![night, at + AHEAD_MS],
        )
        .map_err(db_err)?;
        let owed = tx
            .prepare(
                "SELECT t.bot,EXISTS(SELECT 1 FROM bot_memory_facts f WHERE f.bot=t.bot AND f.text IS NOT NULL
                    AND f.version>t.seen AND NOT EXISTS(SELECT 1 FROM bot_memory_history h
                        WHERE h.seq=f.version AND h.undo_of IS NOT NULL))
                 FROM bot_tidy_ups t JOIN bots b ON b.id=t.bot
                 WHERE t.on_since<=?1 AND t.night<?1 AND t.failures<?2
                    AND t.bot NOT IN (SELECT bot FROM paused_bots)
                    AND NOT EXISTS(SELECT 1 FROM scheduler_blocked) ORDER BY t.night,t.bot",
            )
            .map_err(db_err)?
            .query_map(params![night, FAILURES], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<(String, bool)>>>()
            .map_err(db_err)?;
        let mut claimed = None;
        for (bot, new) in owed {
            if !new {
                // What the owner put back stays old news also once its history is gone.
                tx.execute(
                    "UPDATE bot_tidy_ups SET night=?2,seen=MAX(seen,COALESCE((SELECT MAX(version)
                        FROM bot_memory_facts WHERE bot=?1 AND text IS NOT NULL),0)) WHERE bot=?1",
                    params![bot, night],
                )
                .map_err(db_err)?;
                continue;
            }
            self.settle(delete::CHATS, &bot)?;
            let working = format!(
                "SELECT count(*) FROM turns WHERE state IN ('queued','running') AND NOT {WAITS} AND chat IN {}",
                delete::CHATS
            );
            if delete::count(&tx, &working, &bot)? > 0 {
                continue;
            }
            tx.execute(
                "UPDATE bot_tidy_ups SET night=?2,failures=failures+1,started=?3,ended=NULL,error=NULL
                 WHERE bot=?1",
                params![bot, night, at],
            )
            .map_err(db_err)?;
            claimed = Some(Night {
                bot: bot.parse().map_err(io::Error::other)?,
                started: at,
            });
            break;
        }
        tx.commit().map_err(db_err)?;
        Ok(claimed)
    }

    /// Saves what the agent of a claimed night proposed, or why there is nothing to save, and
    /// returns what the owner has to know. Turned off meanwhile, it saves nothing.
    pub fn finish_tidy_up(
        &self,
        night: &Night,
        proposed: Result<(Snapshot, Vec<Change>), String>,
    ) -> io::Result<Option<String>> {
        let bot = night.bot.to_string();
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let wanted: Option<bool> = tx
            .query_row(
                "SELECT COALESCE(on_since<=started,0) FROM bot_tidy_ups
                 WHERE bot=? AND started=? AND ended IS NULL",
                params![bot, night.started],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let Some(wanted) = wanted else {
            return Ok(None);
        };
        let end = |error: Option<&str>| {
            tx.execute(
                "UPDATE bot_tidy_ups SET ended=?2,error=?3 WHERE bot=?1",
                params![bot, now(), error],
            )
            .map_err(db_err)
        };
        let error = match proposed {
            _ if !wanted => None,
            Err(error) => Some(error),
            Ok((seen, changes)) => {
                let asked = changes.len();
                let changes = within_loss(seen.facts.len(), changes);
                let before = tx.query_row(
                    "SELECT COALESCE((SELECT seq FROM sqlite_sequence WHERE name='bot_memory_history'),0)",
                    [],
                    |r| r.get::<_, u64>(0),
                );
                let before = before.map_err(db_err)?;
                match self.write_tidy(&tx, night.bot, &seen, &changes) {
                    Ok(false) => Some(
                        "This bot’s facts changed during the last tidy-up, so nothing changed."
                            .to_owned(),
                    ),
                    Err(error) => {
                        // Some of the changes may be written already.
                        drop(tx);
                        let error = format!(
                            "The last tidy-up couldn’t be saved, so nothing changed. {error}"
                        );
                        return self.finish_tidy_up(night, Err(error));
                    }
                    Ok(true) => {
                        tx.execute(
                            "UPDATE bot_tidy_ups SET failures=0,seen=COALESCE((SELECT MAX(version)
                                FROM bot_memory_facts WHERE bot=?1 AND text IS NOT NULL),0) WHERE bot=?1",
                            [&bot],
                        )
                        .map_err(db_err)?;
                        // One transaction writes them, so its entries follow each other.
                        tx.execute(
                            "UPDATE bot_tidy_ups SET tidied=?2,undone=0,(first,last)=
                                (SELECT MIN(seq),MAX(seq) FROM bot_memory_history WHERE bot=?1 AND seq>?3)
                             WHERE bot=?1 AND EXISTS(SELECT 1 FROM bot_memory_history WHERE bot=?1 AND seq>?3)",
                            params![bot, now(), before],
                        )
                        .map_err(db_err)?;
                        let skipped = asked - changes.len();
                        (skipped > 0).then(|| {
                            format!(
                                "The last tidy-up wanted to take out too many facts at once, so {} left out. Use Tidy up to review everything yourself.",
                                match skipped {
                                    1 => "1 change was".to_owned(),
                                    _ => format!("{} were", count(skipped)),
                                }
                            )
                        })
                    }
                }
            }
        };
        end(error.as_deref())?;
        memory::prune(&tx, &bot)?;
        tx.commit().map_err(db_err)?;
        Ok(error)
    }

    /// Puts back what the last nightly run changed, the one that starts at `first`. As in Orca, a
    /// fact changed since then is left alone. Returns how many were.
    pub fn undo_tidy_up(&self, bot: Uuid, first: u64) -> io::Result<usize> {
        self.bot(bot)?;
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let last: u64 = tx
            .query_row(
                "SELECT last FROM bot_tidy_ups WHERE bot=? AND first=? AND NOT undone",
                params![bot.to_string(), first],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| {
                invalid(
                    "A newer tidy-up ran since, or this one is undone already. Review it again.",
                )
            })?;
        let mut left = 0;
        let mut restored = 0;
        for entry in self.memory_history_between(bot, first, last)? {
            let (alone, undone): (bool, bool) = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM bot_memory_facts WHERE id=?1 AND origin=?2)
                        AND NOT EXISTS(SELECT 1 FROM bot_memory_facts WHERE bot=?3 AND text=?4 AND id<>?1),
                        EXISTS(SELECT 1 FROM bot_memory_history WHERE undo_of=?2)",
                    params![entry.fact, entry.seq, bot.to_string(), entry.old],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(db_err)?;
            if undone {
                continue;
            }
            if alone {
                self.undo_memory_with(&tx, None, bot, entry.seq)?;
                restored += 1;
            } else {
                left += 1;
            }
        }
        if restored == 0 && left > 0 {
            return Err(invalid(
                "Memory changed since this tidy-up, so it was left as it is.",
            ));
        }
        tx.execute(
            "UPDATE bot_tidy_ups SET undone=1 WHERE bot=?",
            [bot.to_string()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(left)
    }
}
