//! No worker starts here. `tests/schedule_options.rs` runs the scheduler with a fake agent.
use super::*;
use crate::chat::schedule::local::{Save, Target, Timing};

struct Fixture {
    root: tempfile::TempDir,
    chats: Chats,
}

fn reuse() -> Options {
    Options {
        reuse_session: true,
        ..Default::default()
    }
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        for folder in ["app", "other"] {
            std::fs::create_dir(root.path().join(folder))?;
        }
        let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
        Ok(Self { root, chats })
    }

    fn save(
        &self,
        action: Save<'_>,
        folder: &str,
        provider: Provider,
        options: Options,
    ) -> io::Result<Schedule> {
        let cwd = self.root.path().join(folder);
        let target = Target::Workspace {
            cwd: &cwd,
            provider,
        };
        let timing = Timing::Interval(3600);
        self.chats
            .save_schedule(action, target, "Audit", "Audit", timing, Some(options))
    }

    fn turn(&self, chat: Uuid, prompt: &str, state: &str) -> u64 {
        self.chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,?,?)",
                params![
                    chat.to_string(),
                    Uuid::new_v4().to_string(),
                    prompt,
                    state,
                    now()
                ],
            )
            .unwrap();
        self.chats.db.last_insert_rowid() as u64
    }

    fn finish(&self, turn: u64) {
        self.chats
            .db
            .execute("UPDATE turns SET state='completed' WHERE number=?", [turn])
            .unwrap();
    }

    /// A run claimed for the next slot and sent, as a started agent leaves it.
    fn run(&self, job: &Schedule, state: &str) -> io::Result<(Uuid, Uuid, u64)> {
        let at = self.chats.schedule_by_id(job.id)?.next_ms;
        let run = self.chats.claim_due(at)?.unwrap().dispatch.chat.unwrap();
        let chat = self.chats.free_conversation(job)?.unwrap_or(run);
        let turn = self.turn(chat, &job.prompt, state);
        drop(self.chats.record_run_turn(run, chat, turn)?);
        self.chats
            .db
            .execute(
                "UPDATE chats SET thread='2bf93430-f394-4fc1-8769-bb49ee59e99a' WHERE id=?",
                [chat.to_string()],
            )
            .unwrap();
        Ok((run, chat, turn))
    }
}

const CREATE: Save<'static> = Save::Create { enabled: true };

#[test]
fn runs_that_share_a_conversation_keep_their_own_turn_and_outcome() -> io::Result<()> {
    let f = Fixture::new()?;
    let job = f.save(CREATE, "app", Provider::Claude, reuse())?;
    let (first, chat, _) = f.run(&job, "completed")?;
    assert_eq!(first, chat);
    f.turn(chat, "A question in between", "failed");
    let (second, continued, turn) = f.run(&job, "running")?;
    assert_eq!(continued, chat);
    assert_ne!(second, first);

    let runs = f.chats.schedule_history(job.id, 10)?;
    let seen: Vec<_> = runs
        .iter()
        .map(|r| (r.id, r.chat, r.state.as_str()))
        .collect();
    assert_eq!(
        seen,
        [(second, chat, "running"), (first, chat, "completed")]
    );
    assert_eq!(f.chats.schedule_by_id(job.id)?.last_chat, Some(chat));
    let work = f.chats.work(job.bot, 10)?;
    assert!(work.iter().all(|task| task.chat == chat));
    let state = |slot| &work.iter().find(|t| t.slot_ms == Some(slot)).unwrap().state;
    assert_eq!(state(runs[0].slot_ms), "running");
    assert_eq!(state(runs[1].slot_ms), "completed");
    // The empty chat of the second run's record is in no list.
    let listed: Vec<_> = f.chats.list()?.iter().map(|c| c.id).collect();
    assert_eq!(listed, [chat]);

    let canceled = f.chats.cancel_schedule_run(job.id, second)?;
    assert_eq!(canceled["run"]["id"], second.to_string());
    assert_eq!(canceled["run"]["chat"], chat.to_string());
    assert_eq!(canceled["run"]["turn"], turn);
    let runs = f.chats.schedule_history(job.id, 10)?;
    assert_eq!(
        (runs[0].state.as_str(), runs[1].state.as_str()),
        ("canceled", "completed")
    );
    Ok(())
}

#[test]
fn a_run_waits_for_the_users_turn_and_other_automations_do_not() -> io::Result<()> {
    let f = Fixture::new()?;
    let job = f.save(CREATE, "app", Provider::Claude, reuse())?;
    let (_, chat, _) = f.run(&job, "completed")?;
    let mine = f.turn(chat, "My question", "running");
    let due = f.chats.schedule_by_id(job.id)?;
    assert!(f.chats.claim_due(due.next_ms)?.is_none());
    // The slot is not spent, and nothing is recorded for it.
    assert_eq!(f.chats.schedule_by_id(job.id)?, due);
    assert_eq!(f.chats.schedule_history(job.id, 10)?.len(), 1);

    let plain = f.save(CREATE, "app", Provider::Claude, Options::default())?;
    let claim = f.chats.claim_due(plain.next_ms.max(due.next_ms))?.unwrap();
    assert_eq!(claim.dispatch.schedule, plain.id);

    f.finish(mine);
    let claim = f.chats.claim_due(due.next_ms)?.unwrap().dispatch;
    assert_eq!((claim.schedule, claim.slot_ms), (job.id, due.next_ms));
    assert!(claim.chat.is_some());
    Ok(())
}

#[test]
fn no_run_waits_for_an_answer_of_its_owner() -> io::Result<()> {
    let f = Fixture::new()?;
    let keeps = |chat| f.chats.keeps_to_its_run(chat, Provider::Claude);
    // A run goes on in this chat, so a turn there never stops to ask.
    let job = f.save(CREATE, "app", Provider::Claude, reuse())?;
    let (_, chat, _) = f.run(&job, "completed")?;
    assert!(keeps(chat)?);
    f.chats.set_schedule_enabled(job.id, false)?;
    assert!(!keeps(chat)?);

    let f = Fixture::new()?;
    let job = f.save(CREATE, "app", Provider::Claude, Options::default())?;
    let (_, chat, _) = f.run(&job, "completed")?;
    assert!(!f.chats.keeps_to_its_run(chat, Provider::Claude)?);
    let due = || -> io::Result<Option<Uuid>> {
        let next = f.chats.schedule_by_id(job.id)?.next_ms;
        Ok(f.chats.claim_due(next)?.and_then(|c| c.dispatch.chat))
    };
    let mine = f.turn(chat, "My question", "running");
    assert_eq!(due()?, None);
    f.chats
        .db
        .execute(
            "INSERT INTO chat_asks(item,chat,session,created,label,state)
             SELECT 'i',chat,session,1,'Bash','pending' FROM turns WHERE number=?",
            [mine],
        )
        .unwrap();
    assert!(due()?.is_some_and(|run| run != chat));
    Ok(())
}

#[test]
fn one_slot_waits_behind_a_run_that_still_works() -> io::Result<()> {
    const HOUR: u64 = 3_600_000;
    for options in [reuse(), Options::default()] {
        let f = Fixture::new()?;
        let job = f.save(CREATE, "app", Provider::Claude, options)?;
        f.run(&job, "completed")?;
        let (_, _, turn) = f.run(&job, "running")?;
        let due = f.chats.schedule_by_id(job.id)?;
        for at in [due.next_ms, due.next_ms + 3 * HOUR] {
            assert!(f.chats.claim_due(at)?.is_none());
            // Nothing is spent, and nothing recorded.
            assert_eq!(f.chats.schedule_by_id(job.id)?, due);
        }
        f.finish(turn);
        // Two schedulers start one run for all that came due, for the time of the latest.
        let at = due.next_ms + 3 * HOUR + 1000;
        let claim = f.chats.claim_due(at)?.unwrap().dispatch;
        assert_eq!(claim.slot_ms, due.next_ms + 3 * HOUR);
        assert!(claim.chat.is_some());
        let other = crate::Store::at(&f.root.path().join("profile"))?.chats()?;
        assert!(other.claim_due(at)?.is_none());
        assert_eq!(f.chats.schedule_history(job.id, 10)?.len(), 3);
    }
    Ok(())
}

#[test]
fn a_conversation_of_another_agent_workspace_or_model_is_not_continued() -> io::Result<()> {
    let f = Fixture::new()?;
    let model = Options {
        extra_args: Some("--model opus".into()),
        ..Default::default()
    };
    let job = f.save(CREATE, "app", Provider::Claude, model)?;
    f.run(&job, "completed")?;
    let job = f.save(Save::Edit(&job), "app", Provider::Claude, reuse())?;
    assert_eq!(f.chats.free_conversation(&job)?, None);

    let (_, chat, _) = f.run(&job, "completed")?;
    assert_eq!(f.chats.free_conversation(&job)?, Some(chat));
    let moved = f.save(Save::Edit(&job), "other", Provider::Claude, reuse())?;
    assert_eq!(f.chats.free_conversation(&moved)?, None);
    let agent = f.save(Save::Edit(&moved), "app", Provider::Codex, reuse())?;
    assert_eq!(f.chats.free_conversation(&agent)?, None);
    let back = f.save(Save::Edit(&agent), "app", Provider::Claude, reuse())?;
    assert_eq!(f.chats.free_conversation(&back)?, Some(chat));

    // Clearing its context, or losing the chat, leaves nothing to go on with.
    for sql in [
        "UPDATE chats SET thread=NULL WHERE id=?",
        "DELETE FROM chats WHERE id=?",
    ] {
        f.chats.db.execute(sql, [chat.to_string()]).unwrap();
        assert_eq!(f.chats.free_conversation(&back)?, None);
    }
    Ok(())
}

#[test]
fn reuse_is_refused_where_every_run_must_be_fresh() -> io::Result<()> {
    let f = Fixture::new()?;
    let extra = Options {
        extra_args: Some("--model opus".into()),
        ..reuse()
    };
    let error = f.save(CREATE, "app", Provider::Claude, extra).unwrap_err();
    assert!(error.to_string().contains("fresh session"), "{error}");
    let project = f.root.path().join("app");
    let new_run = f.chats.save_schedule(
        CREATE,
        Target::NewRun {
            project: &project,
            provider: Provider::Claude,
            base: None,
        },
        "Audit",
        "Audit",
        Timing::Interval(3600),
        Some(reuse()),
    );
    assert!(new_run.unwrap_err().to_string().contains("New run"));
    assert!(f.chats.schedules(None)?.is_empty());
    Ok(())
}

#[test]
fn a_profile_from_before_reuse_gains_it_without_changing_its_automations() -> io::Result<()> {
    let f = Fixture::new()?;
    let job = f.save(CREATE, "app", Provider::Claude, Options::default())?;
    let at = job.next_ms;
    let old = f.chats.claim_due(at)?.unwrap().dispatch.chat.unwrap();
    f.turn(old, &job.prompt, "completed");
    f.chats
        .db
        .execute_batch(
            "DROP VIEW ended_unstarted_runs; DROP TRIGGER schedule_reuse_removed;
             DROP TABLE schedule_reuse; DROP TABLE schedule_run_turns;
             CREATE VIEW ended_unstarted_runs AS SELECT chat FROM schedule_run_options WHERE 0;",
        )
        .unwrap();
    let chats = crate::Store::at(&f.root.path().join("profile"))?.chats()?;
    let after = chats.schedule_by_id(job.id)?;
    assert!(!after.options.reuse_session);
    assert_eq!(after.last_chat, Some(old));
    let runs = chats.schedule_history(job.id, 5)?;
    assert_eq!((runs[0].id, runs[0].chat), (old, old));
    assert_eq!(runs[0].state, "completed");
    Ok(())
}

#[test]
fn a_chat_says_which_of_its_turns_an_automation_sent() -> io::Result<()> {
    let f = Fixture::new()?;
    let job = f.save(CREATE, "app", Provider::Claude, reuse())?;
    let (first, chat, sent) = f.run(&job, "completed")?;
    let mine = f.turn(chat, &job.prompt, "completed");
    let (second, _, again) = f.run(&job, "completed")?;
    f.chats
        .db
        .execute(
            "INSERT INTO manual_schedule_runs VALUES('request',?,?)",
            [job.id.to_string(), second.to_string()],
        )
        .unwrap();
    let runs = f.chats.chat_runs(chat, 0..=again)?;
    let expected = ChatRun {
        id: first,
        turn: sent,
        schedule: job.id,
        name: "Audit".into(),
        manual: false,
        slot_ms: job.next_ms,
        exists: true,
    };
    assert_eq!(runs[0], expected);
    assert_eq!(
        (runs[1].id, runs[1].turn, runs[1].manual),
        (second, again, true)
    );
    assert_eq!(runs.len(), 2);
    assert!(f.chats.chat_runs(chat, mine..=mine)?.is_empty());
    // What the user said there is the message in between.
    let said = f.chats.said(chat, Default::default())?.said;
    assert_eq!(said.iter().map(|s| s.turn).collect::<Vec<_>>(), [mine]);
    f.chats.delete_schedule(job.id)?;
    assert!(
        f.chats
            .chat_runs(chat, 0..=again)?
            .iter()
            .all(|r| !r.exists)
    );
    Ok(())
}

#[test]
fn a_checked_run_waits_for_the_users_turn_within_its_grace() -> io::Result<()> {
    let f = Fixture::new()?;
    let checked = Options {
        precheck: Some(Precheck {
            command: "true".into(),
            timeout_seconds: 5,
        }),
        ..reuse()
    };
    let job = f.save(CREATE, "app", Provider::Claude, checked)?;
    let (first, chat, _) = f.run(&job, "completed")?;
    // A finished precheck always left its output, also an empty one.
    let state = |run: Uuid, to: &str| {
        let sql = "UPDATE schedule_run_options SET state=?,stdout='' WHERE chat=?";
        f.chats.db.execute(sql, [to, &run.to_string()]).unwrap()
    };
    let claim = || -> io::Result<Uuid> {
        let next = f.chats.schedule_by_id(job.id)?.next_ms;
        Ok(f.chats.claim_due(next)?.unwrap().dispatch.chat.unwrap())
    };
    state(first, "started");
    let run = claim()?;
    let mine = f.turn(chat, "My question", "running");
    state(run, "passed");
    assert!(f.chats.claim_checked()?.is_none());
    // It waits for longer than a start may take, and keeps its place.
    f.chats
        .db
        .execute(
            "UPDATE bot_work SET created=1 WHERE chat=?",
            [run.to_string()],
        )
        .unwrap();
    let latest = || -> io::Result<Run> { Ok(f.chats.schedule_history(job.id, 1)?.remove(0)) };
    assert_eq!((latest()?.id, latest()?.state.as_str()), (run, "queued"));
    assert!(!f.chats.precheck_pending()?);
    let next = f.chats.schedule_by_id(job.id)?.next_ms;
    assert!(f.chats.claim_due(next)?.is_none());
    // Another automation's checked run is not held up.
    let other = Options {
        reuse_session: false,
        ..job.options.clone()
    };
    let other = f.save(CREATE, "app", Provider::Claude, other)?;
    let theirs = f.chats.claim_due(other.next_ms)?.unwrap().dispatch;
    assert_eq!(theirs.schedule, other.id);
    state(theirs.chat.unwrap(), "passed");
    let started = f.chats.claim_checked()?.unwrap().dispatch;
    assert_eq!(started.schedule, other.id);
    assert!(f.chats.claim_checked()?.is_none());

    f.finish(mine);
    let claimed = f.chats.claim_checked()?.unwrap();
    assert_eq!(claimed.dispatch.chat, Some(run));
    // The user was faster than the start of the claimed run.
    let mine = f.turn(chat, "Another question", "running");
    let error = f
        .chats
        .submit_task(run, &job.prompt, Path::new("worker"), claimed.reservation)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    assert_eq!(
        (latest()?.state.as_str(), latest()?.error),
        ("queued", None)
    );
    f.finish(mine);
    assert!(f.chats.claim_checked()?.is_some());

    f.turn(chat, "One more question", "running");
    state(run, "deferred");
    f.chats
        .db
        .execute(
            "UPDATE scheduled_work SET slot=1000 WHERE chat=?",
            [run.to_string()],
        )
        .unwrap();
    assert!(f.chats.claim_checked()?.is_none());
    let runs = f.chats.schedule_history(job.id, 5)?;
    let skipped = runs.iter().find(|r| r.id == run).unwrap();
    assert_eq!(skipped.state, "skipped_missed");
    assert!(skipped.error.as_ref().unwrap().contains("grace"));
    Ok(())
}

#[test]
fn a_run_without_a_precheck_waits_too_and_ends_with_its_automation() -> io::Result<()> {
    let f = Fixture::new()?;
    let job = f.save(CREATE, "app", Provider::Claude, reuse())?;
    let (_, chat, _) = f.run(&job, "completed")?;
    let next = f.chats.schedule_by_id(job.id)?.next_ms;
    let claim = f.chats.claim_due(next)?.unwrap();
    let run = claim.dispatch.chat.unwrap();
    f.turn(chat, "My question", "running");
    f.chats
        .submit_task(run, &job.prompt, Path::new("worker"), claim.reservation)
        .unwrap_err();
    assert_eq!(f.chats.schedule_history(job.id, 1)?[0].state, "queued");
    f.chats.delete_schedule(job.id)?;
    let work = f.chats.work(job.bot, 10)?;
    assert!(work.iter().any(|t| t.state == "canceled"));
    Ok(())
}

#[test]
fn the_run_claimed_last_is_the_latest_also_after_the_clock_went_back() -> io::Result<()> {
    let f = Fixture::new()?;
    let job = f.save(CREATE, "app", Provider::Claude, reuse())?;
    let claimed = |job: &Schedule, slot| f.chats.reserve_run(job, slot, true).map(|run| run.0);
    let ahead = now() + 48 * 3_600_000;
    let first = claimed(&job, ahead)?;
    let second = claimed(&job, now())?;
    f.chats
        .db
        .execute("UPDATE chats SET thread=id", [])
        .unwrap();
    assert_eq!(f.chats.free_conversation(&job)?, Some(second));
    let read = |before| f.chats.schedule_runs(job.id, before, 1);
    let page = read(None)?;
    assert_eq!(page["runs"][0]["id"], second.to_string());
    let page = read(page["nextBefore"].as_u64())?;
    assert_eq!(page["runs"][0]["id"], first.to_string());
    assert!(page["nextBefore"].is_null());
    // A time between two runs reads what is before it.
    let page = read(Some(ahead + 1))?;
    assert_eq!(page["runs"][0]["id"], second.to_string());

    let terminal = Options {
        terminal: true,
        ..Default::default()
    };
    let job = f.save(CREATE, "app", Provider::Claude, terminal)?;
    let old = claimed(&job, ahead)?;
    let new = claimed(&job, now())?;
    let open = |run| {
        f.chats
            .claim_terminal(&job, run, Uuid::new_v4(), &job.prompt)
    };
    assert!(open(old).is_err());
    open(new)
}
