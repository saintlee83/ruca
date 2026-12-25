//! Orca's default time zone: an automation follows this computer's clock, like an alarm, unless
//! its owner named a zone.
//!
//! `bot_schedules.timezone` always has the zone the next run was planned in, which is all an
//! earlier Ruca knows. A row here says that nobody chose it. An automation from before this table
//! has none and keeps its zone. Nobody ever chose one for a bot's Look around.
use super::*;
use jiff::{Timestamp, tz::TimeZone};
#[cfg(test)]
mod tests;

/// `held` is a next run that waits longer than the rule says since the zone changed, see
/// [`Chats::follow_clock`].
pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS schedule_local_zones(schedule TEXT PRIMARY KEY, held INTEGER);
         CREATE TRIGGER IF NOT EXISTS schedule_local_zone_removed AFTER DELETE ON bot_schedules
            BEGIN DELETE FROM schedule_local_zones WHERE schedule=OLD.id; END;",
    )
    .map_err(db_err)
}

/// The next run planned as `next` in the zone `old`, now that the rule is read in another. A fixed
/// time of day stays the next one: further west, the runs made before it are not repeated when
/// their times come once more, and further east, where it may be over, the run is due at once.
/// Without one, as every hour, the runs go on from the earlier of the two times.
fn replan(rule: &Calendar, old: &str, next: u64) -> io::Result<u64> {
    let planned = Timestamp::from_millisecond(next as i64).map_err(io::Error::other)?;
    let time = TimeZone::get(old)
        .map_err(io::Error::other)?
        .to_datetime(planned);
    let zone = TimeZone::get(rule.timezone()).map_err(io::Error::other)?;
    let here = zone
        .to_ambiguous_timestamp(time)
        .compatible()
        .map_err(io::Error::other)?;
    let from = if rule.fixed_time() {
        here
    } else {
        planned.min(here)
    };
    rule.next(from.as_millisecond().max(1) as u64 - 1)
}

impl Chats {
    /// Caller holds the transaction that writes the rest of the schedule, if it changes one.
    pub(super) fn store_local_zone(&self, schedule: &str, local: bool) -> io::Result<()> {
        let sql = if local {
            "INSERT OR IGNORE INTO schedule_local_zones(schedule) VALUES(?)"
        } else {
            "DELETE FROM schedule_local_zones WHERE schedule=?"
        };
        self.db.execute(sql, [schedule]).map_err(db_err)?;
        Ok(())
    }

    /// Moves what follows this computer to its zone. Caller holds the transaction.
    pub(super) fn follow_zone(&self) -> io::Result<()> {
        // Without a zone it can name, each keeps the one it has.
        match TimeZone::try_system()
            .ok()
            .as_ref()
            .and_then(TimeZone::iana_name)
        {
            Some(zone) => self.move_to_zone(zone),
            None => Ok(()),
        }
    }

    fn move_to_zone(&self, zone: &str) -> io::Result<()> {
        let elsewhere = self
            .db
            .prepare(
                "SELECT id,next_ms,expression,timezone FROM bot_schedules
                 WHERE timezone<>?1 AND next_ms<>?2 AND id IN (SELECT schedule FROM schedule_local_zones
                    UNION SELECT schedule FROM bot_look_arounds)",
            )
            .map_err(db_err)?
            .query_map(params![zone, look_around::NEVER_MS], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .map_err(db_err)?
            .collect::<rusqlite::Result<Vec<(String, u64, String, String)>>>()
            .map_err(db_err)?;
        for (id, next, expression, old) in elsewhere {
            // One that cannot be read must not hold back the others.
            let Ok(next) =
                Calendar::parse(&expression, Some(zone)).and_then(|rule| replan(&rule, &old, next))
            else {
                continue;
            };
            self.db
                .execute(
                    "UPDATE bot_schedules SET timezone=?2,next_ms=?3 WHERE id=?1",
                    params![id, zone, next],
                )
                .map_err(db_err)?;
            self.db
                .execute(
                    "INSERT INTO schedule_local_zones(schedule,held) VALUES(?,?)
                     ON CONFLICT(schedule) DO UPDATE SET held=excluded.held",
                    params![id, next],
                )
                .map_err(db_err)?;
        }
        Ok(())
    }
}
