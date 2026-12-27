//! No worker starts here. `tests/schedule_options.rs` runs the scheduler with a fake agent.
use super::*;
use crate::chat::schedule::local::{Save, Target, Timing};

const HOUR: u64 = 3_600_000;

fn save(
    chats: &Chats,
    cwd: &Path,
    provider: Provider,
    options: Option<Options>,
) -> io::Result<Schedule> {
    chats.save_schedule(
        Save::Create { enabled: true },
        Target::Workspace { cwd, provider },
        "Audit",
        "Audit",
        Timing::Interval(60),
        options,
    )
}

fn guarded() -> Options {
    Options {
        grace_minutes: Some(30),
        precheck: Some(Precheck {
            command: "true".into(),
            timeout_seconds: 5,
        }),
        extra_args: Some("--model opus".into()),
        reuse_session: false,
        terminal: false,
        setup: None,
    }
}

fn enabled_for_earlier_ruca(chats: &Chats, id: Uuid) -> bool {
    chats
        .db
        .query_row(
            "SELECT s.enabled OR COALESCE(w.enabled,0) FROM bot_schedules s
             LEFT JOIN schedule_worktrees w ON w.schedule=s.id WHERE s.id=?",
            [id.to_string()],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn a_run_past_its_grace_is_recorded_as_skipped_and_one_within_it_starts() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let chats = crate::Store::at(&temp.path().join("profile"))?.chats()?;
    let daily = |grace_minutes| {
        chats.save_schedule(
            Save::Create { enabled: true },
            Target::Workspace {
                cwd: temp.path(),
                provider: Provider::Codex,
            },
            "Audit",
            "Audit",
            Timing::Interval(24 * 3600),
            Some(Options {
                grace_minutes,
                ..Default::default()
            }),
        )
    };
    let late = daily(Some(60))?;
    let at = late.next_ms + HOUR + LATE_START_TOLERANCE_MS;
    let claim = chats.claim_due(at + 1)?.unwrap().dispatch;
    assert_eq!((claim.schedule, claim.chat), (late.id, None));
    let runs = chats.schedule_history(late.id, 10)?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].state, "skipped_missed");
    assert_eq!(runs[0].slot_ms, late.next_ms);
    assert_eq!(runs[0].error.as_deref(), Some(MISSED));
    // It moved on, holds nothing up and is not a conversation.
    assert!(chats.claim_due(at + 1)?.is_none());
    assert!(!chats.prior_job_active(&late.id.to_string(), at)?);
    assert!(chats.list()?.is_empty());
    assert_eq!(chats.work(late.bot, 5)?[0].state, "skipped_missed");
    chats.set_schedule_enabled(late.id, false)?;

    let kept = daily(Some(60))?;
    let at = kept.next_ms + HOUR + LATE_START_TOLERANCE_MS;
    assert!(chats.claim_due(at)?.unwrap().dispatch.chat.is_some());
    chats.set_schedule_enabled(kept.id, false)?;

    // One saved before this setting has no limit.
    let old = daily(Some(0))?;
    chats
        .db
        .execute(
            "DELETE FROM schedule_options WHERE schedule=?",
            [old.id.to_string()],
        )
        .unwrap();
    assert_eq!(chats.schedule_by_id(old.id)?.options.grace_minutes, None);
    let at = old.next_ms + 23 * HOUR;
    assert!(chats.claim_due(at)?.unwrap().dispatch.chat.is_some());
    Ok(())
}

#[test]
fn an_earlier_ruca_sees_a_guarded_schedule_disabled_and_cannot_enable_it() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let chats = crate::Store::at(&temp.path().join("profile"))?.chats()?;
    let job = save(&chats, temp.path(), Provider::Claude, Some(guarded()))?;
    assert!(job.enabled);
    assert!(!enabled_for_earlier_ruca(&chats, job.id));
    let enable = "UPDATE bot_schedules SET enabled=1 WHERE id=?";
    let refused = chats
        .db
        .execute(enable, [job.id.to_string()])
        .unwrap_err()
        .to_string();
    assert!(refused.contains("Update Ruca"), "{refused}");
    // The same for a New run, which an earlier Ruca enables in its own table.
    chats
        .db
        .execute(
            "INSERT INTO schedule_worktrees(schedule,enabled) VALUES(?,0)",
            [job.id.to_string()],
        )
        .unwrap();
    assert!(
        chats
            .db
            .execute(
                "UPDATE schedule_worktrees SET enabled=1 WHERE schedule=?",
                [job.id.to_string()]
            )
            .is_err()
    );
    // Pausing and resuming keep the options and the guard.
    for enabled in [false, true] {
        chats.set_schedule_enabled(job.id, enabled)?;
        let now = chats.schedule_by_id(job.id)?;
        assert_eq!((now.enabled, now.options), (enabled, guarded()));
        assert!(!enabled_for_earlier_ruca(&chats, job.id));
    }
    // Without them it is an ordinary schedule again.
    let plain = chats.set_schedule_options(job.id, &Options::default())?;
    assert!(plain.enabled && enabled_for_earlier_ruca(&chats, job.id));
    chats.set_schedule_options(job.id, &guarded())?;
    chats.delete_schedule(job.id)?;
    let left: u32 = chats
        .db
        .query_row("SELECT count(*) FROM schedule_options", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
    Ok(())
}

#[test]
fn an_edit_that_does_not_know_the_options_keeps_them_and_checks_the_agent() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let chats = crate::Store::at(&temp.path().join("profile"))?.chats()?;
    let job = save(&chats, temp.path(), Provider::Claude, Some(guarded()))?;
    let edit = |job: &Schedule, provider| {
        chats.save_local_schedule(
            Save::Edit(job),
            Target::Workspace {
                cwd: temp.path(),
                provider,
            },
            "Renamed",
            "Audit",
            Timing::Interval(60),
        )
    };
    let saved = edit(&job, Provider::Claude)?;
    assert_eq!(
        (saved.name.as_str(), &saved.options),
        ("Renamed", &guarded())
    );
    let error = edit(&saved, Provider::Gemini).unwrap_err().to_string();
    assert!(error.contains("aren't supported"), "{error}");
    assert_eq!(chats.schedule_by_id(job.id)?, saved);
    let default = save(&chats, temp.path(), Provider::Claude, None)?;
    assert_eq!(default.options.grace_minutes, Some(720));
    Ok(())
}

#[test]
fn a_run_waits_for_its_precheck_and_never_starts_twice_or_after_a_change() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().join("profile");
    let open = || crate::Store::at(&profile).unwrap().chats().unwrap();
    let chats = open();
    let job = save(&chats, temp.path(), Provider::Claude, Some(guarded()))?;
    let pass = |chat: Uuid| {
        chats
            .db
            .execute(
                "UPDATE schedule_run_options SET state='passed' WHERE chat=?",
                [chat.to_string()],
            )
            .unwrap();
    };
    let claim = chats.claim_due(job.next_ms)?.unwrap();
    assert!(claim.precheck);
    let chat = claim.dispatch.chat.unwrap();
    // The process ends here. Another one neither repeats the slot nor starts the agent.
    let next = open();
    assert!(next.claim_due(job.next_ms)?.is_none());
    assert!(next.claim_checked()?.is_none());
    assert!(next.precheck_pending()?);
    assert_eq!(next.schedule_history(job.id, 5)?[0].state, "queued");
    pass(chat);
    let checked = next.claim_checked()?.unwrap();
    assert_eq!(checked.dispatch.chat, Some(chat));
    assert!(!checked.precheck);
    assert!(chats.claim_checked()?.is_none());
    assert!(!chats.precheck_pending()?);

    // A changed automation drops a run that passed but did not start yet.
    let later = chats.reserve_run(&job, job.next_ms + HOUR, true)?.0;
    pass(later);
    chats.set_schedule_enabled(job.id, false)?;
    chats.set_schedule_enabled(job.id, true)?;
    assert!(chats.claim_checked()?.is_none());
    assert_eq!(chats.run_outcome(&later.to_string())?.unwrap(), "canceled");

    // Run now does not wait for the condition. Its arguments still apply.
    let manual = chats.reserve_run(&job, job.next_ms + 2 * HOUR, false)?.0;
    assert!(!chats.precheck_pending()?);
    let extra = chats.run_extra_args(&manual.to_string(), Provider::Claude)?;
    assert_eq!(extra.len(), 1);
    Ok(())
}

#[test]
fn one_that_cannot_be_read_does_not_stop_the_others() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let chats = crate::Store::at(&temp.path().join("profile"))?.chats()?;
    let add = |name: &str, options| {
        let cwd = temp.path().join(name);
        std::fs::create_dir(&cwd)?;
        save(&chats, &cwd, Provider::Claude, options)
    };
    let set = |sql: &str, id: Uuid| {
        let changed = chats.db.execute(sql, [id.to_string()]).unwrap();
        assert_eq!(changed, 1, "{sql}");
    };
    // The oldest time comes first in each pass.
    let first = "UPDATE bot_schedules SET next_ms=next_ms-1000 WHERE id=?";
    let unreadable = "UPDATE bots SET role='{'||role WHERE id=?";
    let passed = "UPDATE schedule_run_options SET state='passed' WHERE chat=?";
    let claimed = |claim: Option<Claim>| {
        let run = claim.unwrap().dispatch;
        (run.schedule, run.unread().is_none())
    };

    // A new automation reads every bot, so all are here before one cannot be read.
    let (broken, other) = (add("a", None)?, add("b", None)?);
    let (checked, next) = (add("c", Some(guarded()))?, add("d", Some(guarded()))?);
    let due = add("e", None)?;
    let away = "UPDATE bot_schedules SET next_ms=next_ms+600000 WHERE id=?";
    let back = "UPDATE bot_schedules SET next_ms=next_ms-600000 WHERE id=?";
    for later in [&checked, &next, &due] {
        set(away, later.id);
    }
    set(first, broken.id);
    set(unreadable, broken.bot);
    let slot = chats.schedule_by_id(broken.id)?.next_ms;
    let at = other.next_ms;
    assert_eq!(claimed(chats.claim_due(at)?), (other.id, true));
    // It is told when nothing else starts, keeps its time and has no run.
    for _ in 0..2 {
        assert_eq!(claimed(chats.claim_due(at)?), (broken.id, false));
    }
    assert_eq!(chats.schedule_by_id(broken.id)?.next_ms, slot);
    assert!(chats.schedule_history(broken.id, 5)?.is_empty());

    // The same for runs whose precheck passed.
    set(back, checked.id);
    set(back, next.id);
    set(first, checked.id);
    for _ in 0..2 {
        let run = chats.claim_due(next.next_ms)?.unwrap().dispatch;
        set(passed, run.chat.unwrap());
    }
    set(unreadable, checked.bot);
    assert_eq!(claimed(chats.claim_checked()?), (next.id, true));
    assert_eq!(claimed(chats.claim_checked()?), (checked.id, false));
    // It does not go on, so no pass comes sooner for it, until it is mended.
    assert!(!chats.precheck_pending()?);
    set(
        "UPDATE bots SET role=substr(role,2) WHERE id=?",
        checked.bot,
    );
    assert!(chats.precheck_pending()?);
    set(unreadable, checked.bot);

    // One that waits after its precheck does not hold back what is due either. No worker is there.
    set(back, due.id);
    set(
        "UPDATE bot_schedules SET next_ms=next_ms-60000 WHERE id=?",
        due.id,
    );
    let runs = chats.dispatch_due(temp.path())?;
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].schedule, due.id);
    assert!(runs[0].chat.is_some() && runs[1].unread().is_some());

    // A database that is busy or full is the fault of none of them, unlike an ID that is none.
    let fails = |code| {
        let e = || rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None);
        chats.first_claim([("a".into(), 1, ())], |()| Err(db_err(e())))
    };
    use rusqlite::ffi::{SQLITE_BUSY, SQLITE_CONSTRAINT, SQLITE_CORRUPT, SQLITE_FULL};
    for code in [SQLITE_BUSY, SQLITE_CORRUPT, SQLITE_FULL] {
        let tx = chats.db.unchecked_transaction().unwrap();
        assert!(fails(code).is_err());
        drop(tx);
    }
    assert_eq!(claimed(fails(SQLITE_CONSTRAINT)?), (Uuid::nil(), false));
    Ok(())
}
