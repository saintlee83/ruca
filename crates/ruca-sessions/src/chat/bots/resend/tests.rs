//! All schedules, folders, queues and attempts here live in one disposable profile.
//! Missing worker paths force a real pre-admission failure without running a provider.
use super::*;
use crate::chat::schedule::local::{BotTarget, Save, Target, Timing};
use std::{fs, sync::Barrier};

mod checkout;

fn register(chats: &Chats, dir: &Path) -> io::Result<Uuid> {
    chats.register_bot(
        dir,
        Provider::Claude,
        Role {
            name: "Report".into(),
            purpose: "Review the local changes".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )
}

fn fixture() -> io::Result<(tempfile::TempDir, Chats, Review)> {
    let temp = tempfile::tempdir()?;
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let cwd = temp.path().join("project");
    fs::create_dir(&cwd)?;
    let bot = register(&chats, &cwd)?;
    chats.save_prompt(bot, "Report", "original snapshot")?;
    let schedule = chats.schedule(bot, "Report", 3600, true, true)?;
    let failures = chats.dispatch_due(&temp.path().join("no-worker"))?;
    assert_eq!(failures.len(), 1);
    assert!(failures[0].error.is_some());
    let chat = failures[0].chat.unwrap();
    let task = chats.work(bot, 1)?.pop().unwrap();
    assert_eq!(task.chat, chat);
    assert_eq!(task.state, "failed");
    assert!(chats.history(chat, None, 1)?.is_empty());
    let run = task.run_id.unwrap();
    let review = chats.review_bot_run(bot, chat, run)?;
    assert_eq!(review.schedule, schedule);
    Ok((temp, chats, review))
}

#[test]
fn failed_send_is_spent_after_reopen_and_preserves_one_slot_and_original_prompt() -> io::Result<()>
{
    let (temp, chats, review) = fixture()?;
    let before = chats.schedule_by_id(review.schedule)?;
    chats.save_prompt(review.bot, "Report", "replacement saved task")?;
    let original_error = chats.work(review.bot, 1)?.remove(0).error.unwrap();
    let failure = chats
        .send_bot_run_again(&review, &temp.path().join("missing"))
        .unwrap_err();
    assert_eq!(failure.kind(), io::ErrorKind::Other);
    drop(chats);
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let again = chats.review_bot_run(review.bot, review.chat, review.run)?;
    assert_eq!(
        chats.admit_run_again(&again).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    let work = chats.work(review.bot, 10)?;
    assert_eq!(work.len(), 1);
    assert!(work[0].run_id.is_none());
    assert_eq!(work[0].state, "failed");
    let turns = chats.history(review.chat, None, 10)?;
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].prompt, "original snapshot");
    assert_eq!(chats.schedule_by_id(review.schedule)?, before);
    let history = chats.schedule_history(review.schedule, 10)?;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].chat, review.chat);
    assert_eq!(history[0].turn, Some(turns[0].number));
    let saved: String = chats
        .db
        .query_row(
            "SELECT error FROM bot_work WHERE chat=?",
            [review.chat.to_string()],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    assert_eq!(saved, original_error);
    Ok(())
}

#[test]
fn only_one_connection_claims_the_run_and_cancellation_never_rearms_it() -> io::Result<()> {
    let (temp, chats, review) = fixture()?;
    let first = Store::at(&temp.path().join("profile"))?.chats()?;
    let second = Store::at(&temp.path().join("profile"))?.chats()?;
    let barrier = Barrier::new(2);
    let attempt = |connection: Chats| {
        barrier.wait();
        connection.admit_run_again(&review).map_err(|e| e.kind())
    };
    let results = std::thread::scope(|scope| {
        let a = scope.spawn(|| attempt(first));
        let b = scope.spawn(|| attempt(second));
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert_eq!(
        results.iter().filter(|v| v.is_ok()).count(),
        1,
        "{results:?}"
    );
    assert_eq!(
        results
            .iter()
            .filter(|v| **v == Err(io::ErrorKind::AlreadyExists))
            .count(),
        1
    );
    let sid = results.into_iter().find_map(Result::ok).unwrap().0;
    let queued = chats.history(review.chat, None, 1)?.remove(0);
    assert_eq!(queued.session, sid);
    assert_eq!(
        chats.stop_owned_turns(&[queued.number], "Stopped by owner")?,
        1
    );
    assert_eq!(
        chats.admit_run_again(&review).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    let turns = chats.history(review.chat, None, 10)?;
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].state, "canceled");
    Ok(())
}

#[test]
fn exact_ids_pause_and_local_queued_work_are_checked_before_admission() -> io::Result<()> {
    let (_temp, chats, review) = fixture()?;
    let Review { bot, chat, run, .. } = review;
    for key in [
        (Uuid::new_v4(), chat, run),
        (bot, Uuid::new_v4(), run),
        (bot, chat, Uuid::new_v4()),
    ] {
        assert!(chats.review_bot_run(key.0, key.1, key.2).is_err());
    }
    chats.pause_scheduler()?;
    assert_eq!(
        chats.admit_run_again(&review).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    chats.resume_scheduler()?;
    chats.set_schedule_enabled(review.schedule, false)?;
    assert!(chats.admit_run_again(&review).is_err());
    chats.set_schedule_enabled(review.schedule, true)?;
    assert_eq!(chats.work(bot, 1)?[0].run_id, Some(run));
    chats.queue_add(chat, "Owner's draft".into())?;
    assert!(chats.admit_run_again(&review).is_err());
    assert!(chats.work(bot, 1)?[0].run_id.is_none());
    assert!(chats.history(chat, None, 1)?.is_empty());
    assert_eq!(chats.queue_list(chat)?.len(), 1);
    Ok(())
}

#[test]
fn a_due_schedule_then_a_newer_slot_block_a_stale_review() -> io::Result<()> {
    let (temp, chats, review) = fixture()?;
    let schedule = review.schedule;
    let slot = chats.schedule_history(schedule, 1)?[0].slot_ms;
    // Simulate the scheduler reaching its next slot without sleeping an hour.
    let due = slot + 1;
    chats
        .db
        .execute(
            "UPDATE bot_schedules SET next_ms=? WHERE id=?",
            params![due, schedule.to_string()],
        )
        .map_err(db_err)?;
    if now() < due {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(
        chats.admit_run_again(&review).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    let later = chats.dispatch_due(&temp.path().join("missing"))?;
    assert_eq!(later.len(), 1);
    let next = later[0].chat.unwrap();
    assert_ne!(next, review.chat);
    assert!(chats.admit_run_again(&review).is_err());
    let work = chats.work(review.bot, 10)?;
    assert_eq!(work.len(), 2);
    assert!(
        work.iter()
            .find(|row| row.chat == review.chat)
            .unwrap()
            .run_id
            .is_none()
    );
    assert!(
        work.iter()
            .find(|row| row.chat == next)
            .unwrap()
            .run_id
            .is_some()
    );
    assert!(chats.history(review.chat, None, 1)?.is_empty());
    Ok(())
}

#[test]
fn rechecked_definition_and_destination_reject_a_moved_or_deleted_schedule() -> io::Result<()> {
    let (_temp, chats, review) = fixture()?;
    let current = chats.schedule_by_id(review.schedule)?;
    let target = BotTarget::capture(&chats.bot(review.bot)?)?;
    let changed = chats.save_local_schedule(
        Save::Edit(&current),
        Target::Bot(&target),
        &current.name,
        "a different instruction",
        Timing::Interval(3600),
    )?;
    assert!(chats.admit_run_again(&review).is_err());
    let other = register(&chats, review.directory())?;
    let destination = BotTarget::capture(&chats.bot(other)?)?;
    let moved = chats.save_local_schedule(
        Save::Edit(&changed),
        Target::Bot(&destination),
        &current.name,
        &current.prompt,
        Timing::Interval(3600),
    )?;
    assert_eq!(moved.id, current.id);
    assert!(chats.admit_run_again(&review).is_err());
    assert!(
        chats
            .review_bot_run(other, review.chat, review.run)
            .is_err()
    );
    assert!(chats.work(other, 1)?.is_empty());
    assert_eq!(chats.schedule_history(moved.id, 10)?[0].bot, review.bot);
    chats.delete_schedule(moved.id)?;
    assert!(chats.admit_run_again(&review).is_err());
    assert!(chats.history(review.chat, None, 1)?.is_empty());
    Ok(())
}

#[test]
fn workspace_identity_and_bot_context_are_checked_again_at_send() -> io::Result<()> {
    let (temp, chats, review) = fixture()?;
    let original = temp.path().join("old-workspace");
    fs::rename(review.directory(), &original)?;
    fs::create_dir(review.directory())?;
    assert!(chats.admit_run_again(&review).is_err());
    fs::remove_dir(review.directory())?;
    fs::rename(original, review.directory())?;
    assert_eq!(chats.work(review.bot, 1)?[0].run_id, Some(review.run));
    let git = review.directory().join(".git");
    fs::create_dir(&git)?;
    assert!(chats.admit_run_again(&review).is_err());
    fs::remove_dir(git)?;
    let role = chats.bot(review.bot)?.role;
    let changed = chats.update_bot_role(
        review.bot,
        &role.revision()?,
        Role {
            purpose: "Different".into(),
            ..chats.bot(review.bot)?.role
        },
    )?;
    assert!(chats.admit_run_again(&review).is_err());
    chats.update_bot_role(review.bot, &changed.role.revision()?, role)?;
    chats.edit_memory(review.bot, None, Some("A new fact"), None)?;
    assert!(chats.admit_run_again(&review).is_err());
    assert!(chats.history(review.chat, None, 1)?.is_empty());
    Ok(())
}

#[test]
fn legacy_errors_and_any_original_provider_turn_are_not_recoverable() -> io::Result<()> {
    let (_temp, chats, review) = fixture()?;
    let saved = chats.capture_reservation(review.schedule, review.chat);
    chats
        .db
        .execute("DROP TABLE bot_unstarted_runs", [])
        .map_err(db_err)?;
    assert!(chats.work(review.bot, 1)?[0].run_id.is_none());
    assert!(
        chats
            .review_bot_run(review.bot, review.chat, review.run)
            .is_err()
    );
    chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,'failed',?)",
            params![
                review.chat.to_string(),
                Uuid::new_v4().to_string(),
                "Already sent",
                now()
            ],
        )
        .map_err(db_err)?;
    chats.record_task_failure(
        review.chat,
        &io::Error::other("provider failed"),
        Some(saved),
    )?;
    assert!(!inbox::has(&chats.db, "bot_unstarted_runs")?);
    assert!(chats.work(review.bot, 1)?[0].run_id.is_none());
    assert_eq!(chats.history(review.chat, None, 10)?.len(), 1);
    Ok(())
}

#[test]
fn a_run_of_a_bot_with_settings_is_sent_again_unless_the_bot_is_paused() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let bot = register(&chats, temp.path())?;
    let mut settings = settings::Settings {
        model: Some("opus".into()),
        fast: true,
        permission: Some("ask".into()),
        ..Default::default()
    };
    chats.set_bot_settings(bot, &settings)?;
    chats.save_prompt(bot, "Report", "Look")?;
    chats.schedule(bot, "Report", 3600, true, true)?;
    chats.dispatch_due(&temp.path().join("no-worker"))?;
    let task = chats.work(bot, 1)?.remove(0);
    let review = chats.review_bot_run(bot, task.chat, task.run_id.unwrap())?;
    // Another choice for the chat than the one its bot gave it still ends the offer.
    settings.model = Some("sonnet".into());
    chats.set_bot_settings(bot, &settings)?;
    assert!(chats.admit_run_again(&review).is_err());
    settings.model = Some("opus".into());
    // Its bot's fast mode can have been turned off because of what it costs.
    settings.fast = false;
    chats.set_bot_settings(bot, &settings)?;
    assert!(chats.admit_run_again(&review).is_err());
    settings.fast = true;
    chats.set_bot_settings(bot, &settings)?;
    chats.pause_bot(bot, true)?;
    let refused = chats.admit_run_again(&review).unwrap_err().to_string();
    assert_eq!(refused, "Report is paused. Resume it to run this.");
    chats.pause_bot(bot, false)?;
    chats.admit_run_again(&review)?;
    Ok(())
}
