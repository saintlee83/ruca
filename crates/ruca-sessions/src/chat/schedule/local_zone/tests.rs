use super::*;
use crate::chat::schedule::local::{Save, Target, Timing};

struct Fixture {
    root: tempfile::TempDir,
    chats: Chats,
}

fn ms(at: &str) -> u64 {
    at.parse::<Timestamp>().unwrap().as_millisecond() as u64
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
        Ok(Self { root, chats })
    }

    fn save(&self, action: Save<'_>, expression: &str, zone: Option<&str>) -> io::Result<Schedule> {
        let target = Target::Workspace {
            cwd: self.root.path(),
            provider: Provider::Claude,
        };
        let timing = Timing::Calendar {
            expression,
            timezone: zone,
        };
        self.chats
            .save_schedule(action, target, "Audit", "Audit", timing, None)
    }

    /// One planned in `zone`, for after its slot `last` ran.
    fn planned(&self, expression: &str, zone: &str, last: &str) -> io::Result<Uuid> {
        let job = self.save(Save::Create { enabled: true }, expression, None)?;
        let next = Calendar::parse(expression, Some(zone))?.next(ms(last))?;
        self.chats
            .db
            .execute(
                "UPDATE bot_schedules SET timezone=?,next_ms=? WHERE id=?",
                params![zone, next, job.id.to_string()],
            )
            .unwrap();
        self.chats.reserve_run(&job, ms(last), true)?;
        self.chats
            .db
            .execute("UPDATE bot_work SET error='ended'", [])
            .unwrap();
        Ok(job.id)
    }

    fn next(&self, id: Uuid) -> u64 {
        self.chats.schedule_by_id(id).unwrap().next_ms
    }

    /// One pass of the scheduler in `zone`. Returns the slot it came to and whether that ran.
    fn pass(&self, zone: &str, at: &str) -> io::Result<Option<(u64, bool)>> {
        self.chats.move_to_zone(zone)?;
        let claim = self.chats.claim_due(ms(at))?.map(|claim| claim.dispatch);
        Ok(claim.map(|claim| (claim.slot_ms, claim.chat.is_some())))
    }
}

const SEOUL: &str = "Asia/Seoul";
const PARIS: &str = "Europe/Paris";

#[test]
fn a_daily_run_keeps_its_time_of_day_and_comes_once_a_day_across_zones() -> io::Result<()> {
    let daily = "0 9 * * *";
    // Westward after the run of the 25th: 9:00 comes once more that day, without another.
    let f = Fixture::new()?;
    let job = f.planned(daily, SEOUL, "2026-12-25T00:00:00Z")?;
    let slot = ms("2026-12-26T08:00:00Z");
    for at in ["2026-12-25T01:00:00Z", "2026-12-25T08:30:00Z"] {
        assert_eq!(f.pass(PARIS, at)?, None);
        assert_eq!(f.next(job), slot);
    }
    assert_eq!(f.pass(PARIS, "2026-12-26T08:00:01Z")?, Some((slot, true)));
    assert_eq!(f.next(job), ms("2026-12-27T08:00:00Z"));

    // Westward before it: it comes at 9:00 there, that day.
    let f = Fixture::new()?;
    let job = f.planned(daily, SEOUL, "2026-12-24T00:00:00Z")?;
    assert_eq!(f.pass(PARIS, "2026-12-24T21:00:00Z")?, None);
    assert_eq!(f.next(job), ms("2026-12-25T08:00:00Z"));

    // Twice a day, between the two: only the second is left of that day.
    let f = Fixture::new()?;
    let job = f.planned("0 9,17 * * *", SEOUL, "2026-12-25T00:00:00Z")?;
    let slot = ms("2026-12-25T16:00:00Z");
    assert_eq!(f.pass(PARIS, "2026-12-25T08:00:01Z")?, None);
    assert_eq!(f.next(job), slot);
    assert_eq!(f.pass(PARIS, "2026-12-25T16:00:01Z")?, Some((slot, true)));
    assert_eq!(f.next(job), ms("2026-12-26T08:00:00Z"));

    // Eastward past the 9:00 it was still to run at: it runs late, as after sleep.
    let f = Fixture::new()?;
    let job = f.planned(daily, PARIS, "2026-12-24T08:00:00Z")?;
    let slot = ms("2026-12-25T00:00:00Z");
    assert_eq!(f.pass(SEOUL, "2026-12-25T03:00:00Z")?, Some((slot, true)));
    assert_eq!(f.next(job), ms("2026-12-26T00:00:00Z"));
    // Too late for its grace, it is in the history as missed.
    let f = Fixture::new()?;
    let job = f.planned(daily, PARIS, "2026-12-24T08:00:00Z")?;
    f.chats
        .db
        .execute("UPDATE schedule_options SET grace_minutes=60", [])
        .unwrap();
    assert_eq!(f.pass(SEOUL, "2026-12-25T03:00:00Z")?, Some((slot, false)));
    assert_eq!(f.chats.schedule_history(job, 1)?[0].state, "skipped_missed");
    Ok(())
}

#[test]
fn a_time_the_clock_change_skips_is_not_carried_over_as_the_later_one() -> io::Result<()> {
    let new_york = "America/New_York";
    for (expression, slot) in [
        ("30 2 * * *", "2025-03-09T09:30:00Z"),
        ("FREQ=DAILY;BYHOUR=2;BYMINUTE=30", "2025-03-09T09:30:00Z"),
        // Both come at 3:30 that day, and the first of them is still to run.
        ("30 2,3 * * *", "2025-03-09T09:30:00Z"),
        ("30 3 * * *", "2025-03-09T10:30:00Z"),
    ] {
        let f = Fixture::new()?;
        let job = f.planned(expression, new_york, "2025-03-08T08:30:00Z")?;
        assert_eq!(f.next(job), ms("2025-03-09T07:30:00Z"), "{expression}");
        assert_eq!(f.pass("America/Phoenix", "2025-03-09T05:00:00Z")?, None);
        assert_eq!(f.next(job), ms(slot), "{expression}");
    }
    // Skipped over midnight, it comes on the next day, but is a run of the day before.
    let f = Fixture::new()?;
    let job = f.planned("30 23 * * *", "America/Nuuk", "2025-03-29T01:30:00Z")?;
    let before = f.next(job);
    assert_eq!(f.pass("UTC", "2025-03-29T12:00:00Z")?, None);
    assert_eq!(
        (before, f.next(job)),
        (ms("2025-03-30T01:30:00Z"), ms("2025-03-29T23:30:00Z"))
    );
    Ok(())
}

#[test]
fn an_hourly_run_goes_on_every_hour_across_zones() -> io::Result<()> {
    for (from, to) in [(SEOUL, PARIS), (PARIS, SEOUL)] {
        let f = Fixture::new()?;
        f.planned("0 * * * *", from, "2026-12-25T03:00:00Z")?;
        // The slot that ran does not run again.
        let again = f.pass(to, "2026-12-25T03:30:00Z")?;
        assert!(again.is_none_or(|(_, ran)| !ran), "{again:?}");
        let slot = ms("2026-12-25T04:00:00Z");
        assert_eq!(f.pass(to, "2026-12-25T04:00:00Z")?, Some((slot, true)));
    }
    Ok(())
}

#[test]
fn only_an_automation_without_a_named_zone_follows_the_computer() -> io::Result<()> {
    let f = Fixture::new()?;
    let create = || Save::Create { enabled: true };
    let named = f.save(create(), "0 9 * * *", Some("Asia/Tokyo"))?;
    let local = f.save(create(), "0 9 * * *", None)?;
    assert_eq!(named.timezone.as_deref(), Some("Asia/Tokyo"));
    assert_eq!(local.timezone, None);
    f.chats.move_to_zone("Pacific/Auckland")?;
    assert_eq!(f.chats.schedule_by_id(named.id)?, named);
    // An editor that was open meanwhile can still save.
    let moved = f.save(Save::Edit(&local), "0 9 * * *", None)?;
    assert_eq!(moved.timezone, None);
    // The owner names a zone, and takes it back.
    let chosen = f.save(Save::Edit(&moved), "0 9 * * *", Some("UTC"))?;
    f.chats.move_to_zone("Pacific/Auckland")?;
    assert_eq!(f.chats.schedule_by_id(chosen.id)?, chosen);
    let back = f.save(Save::Edit(&chosen), "0 9 * * *", None)?;
    assert_eq!(back.timezone, None);

    f.chats.save_prompt(named.bot, "notes", "Read the notes")?;
    for (zone, kept) in [(None, None), (Some("UTC"), Some("UTC"))] {
        let id = f
            .chats
            .schedule_calendar(named.bot, "notes", "0 9 * * *", zone, true)?;
        assert_eq!(f.chats.schedule_by_id(id)?.timezone.as_deref(), kept);
    }

    // Nobody chose the zone of a Look around, also not before it was recorded.
    f.chats
        .set_look_around(named.bot, Some(look_around::Every::Morning))?;
    f.chats.move_to_zone("Pacific/Auckland")?;
    let zone: String = f
        .chats
        .db
        .query_row(
            "SELECT timezone FROM bot_schedules WHERE id IN (SELECT schedule FROM bot_look_arounds)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(zone, "Pacific/Auckland");
    Ok(())
}
