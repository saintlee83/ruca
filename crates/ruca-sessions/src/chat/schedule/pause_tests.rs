//! A paused bot starts nothing by itself. A child process runs what needs an agent, with a
//! fake one that is never reached: the worker here cannot run, so every admitted turn fails at once.
use super::*;
use crate::chat::{
    bots::settings::Settings,
    schedule::local::{Save, Target, Timing},
};

const HOUR: u64 = 3_600_000;

fn setup(provider: Provider) -> io::Result<(tempfile::TempDir, Chats, Uuid)> {
    let root = tempfile::tempdir()?;
    let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
    let bot = register(&chats, root.path(), provider, "Scout")?;
    Ok((root, chats, bot))
}

fn register(chats: &Chats, cwd: &Path, provider: Provider, name: &str) -> io::Result<Uuid> {
    let role = bots::Role {
        name: name.into(),
        purpose: "Watch this folder.".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let bot = chats.register_bot(cwd, provider, role)?;
    chats.save_prompt(bot, "notes", "Read the notes")?;
    Ok(bot)
}

fn hourly(chats: &Chats, cwd: &Path, options: Options) -> io::Result<Schedule> {
    chats.save_schedule(
        Save::Create { enabled: true },
        Target::Workspace {
            cwd,
            provider: Provider::Claude,
        },
        "Audit",
        "Audit",
        Timing::Interval(3600),
        Some(options),
    )
}

#[cfg(unix)]
fn turns(chats: &Chats) -> u64 {
    chats
        .db
        .query_row("SELECT count(*) FROM turns", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn nothing_more_starts_once_the_app_closes() -> io::Result<()> {
    let (root, chats, _) = setup(Provider::Claude)?;
    let job = hourly(&chats, root.path(), Options::default())?;
    let due = "UPDATE bot_schedules SET next_ms=1000";
    chats.db.execute(due, []).map_err(db_err)?;
    let closing = chats.store.clone().closing();
    closing.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(chats.dispatch_due(root.path())?.is_empty());
    let left = chats.schedule_by_id(job.id)?;
    assert_eq!((left.next_ms, left.last_chat), (1000, None));
    Ok(())
}

#[test]
fn slots_wait_for_a_paused_bot_and_only_the_latest_one_starts_after_it() -> io::Result<()> {
    let (root, chats, _) = setup(Provider::Claude)?;
    let job = hourly(&chats, root.path(), Options::default())?;
    let first = job.next_ms;
    let running = chats.claim_due(first)?.unwrap().dispatch.chat.unwrap();
    chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'Audit','running',?)",
            params![running.to_string(), Uuid::new_v4().to_string(), now()],
        )
        .unwrap();
    // Another process pauses the bot. Its running turn goes on.
    let owner = crate::Store::at(&root.path().join("profile"))?.chats()?;
    owner.pause_bot(job.bot, true)?;
    assert!(chats.bot(job.bot)?.paused);
    assert_eq!(chats.history(running, None, 1)?[0].state, "running");
    chats
        .db
        .execute("UPDATE turns SET state='completed'", [])
        .unwrap();
    for hours in 1..4 {
        assert!(chats.claim_due(first + hours * HOUR)?.is_none());
    }
    assert_eq!(chats.schedule_by_id(job.id)?.next_ms, first + HOUR);

    owner.pause_bot(job.bot, false)?;
    let at = first + 5 * HOUR + 1000;
    let resumed = chats.claim_due(at)?.unwrap().dispatch;
    assert_eq!(resumed.slot_ms, first + 5 * HOUR);
    assert!(resumed.chat.is_some());
    assert!(chats.claim_due(at)?.is_none());
    assert_eq!(chats.schedule_history(job.id, 10)?.len(), 2);

    // The grace still decides whether a slot is too old.
    let strict = Options {
        grace_minutes: Some(0),
        ..Default::default()
    };
    let strict = hourly(&chats, root.path(), strict)?;
    chats.set_schedule_enabled(job.id, false)?;
    owner.pause_bot(strict.bot, true)?;
    let late = strict.next_ms + HOUR / 2;
    assert!(chats.claim_due(late)?.is_none());
    owner.pause_bot(strict.bot, false)?;
    assert_eq!(chats.claim_due(late)?.unwrap().dispatch.chat, None);
    let runs = chats.schedule_history(strict.id, 10)?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].state, "skipped_missed");
    Ok(())
}

#[test]
fn a_clock_that_is_set_back_neither_repeats_a_slot_nor_stops_the_automations() -> io::Result<()> {
    let (root, chats, _) = setup(Provider::Claude)?;
    let job = hourly(&chats, root.path(), Options::default())?;
    let claim = |at| -> io::Result<_> {
        let claim = chats.claim_due(at)?.map(|claim| claim.dispatch);
        // Its run ends at once.
        chats
            .db
            .execute("UPDATE bot_work SET error='ended'", [])
            .unwrap();
        Ok(claim)
    };
    // A clock two days ahead, corrected after a run.
    let ahead = claim(job.next_ms + 48 * HOUR)?.unwrap();
    let at = job.next_ms;
    assert!(claim(at)?.is_none());
    let next = chats.schedule_by_id(job.id)?.next_ms;
    assert!(next <= at + HOUR + CLOCK_SLACK_MS, "{next}");
    let run = claim(next)?.unwrap();
    assert!(run.chat.is_some() && run.chat != ahead.chat);
    assert_eq!(chats.schedule_by_id(job.id)?.last_chat, run.chat);

    // A correction by a moment moves nothing.
    assert!(claim(next - 1000)?.is_none());
    assert_eq!(chats.schedule_by_id(job.id)?.next_ms, next + HOUR);

    // Turned off and on after that, it is planned for the same slot again.
    let other = hourly(&chats, root.path(), Options::default())?;
    for id in [job.id, other.id] {
        let sql = "UPDATE bot_schedules SET next_ms=? WHERE id=?";
        chats
            .db
            .execute(sql, params![next, id.to_string()])
            .unwrap();
    }
    let mut runs = [claim(next)?.unwrap(), claim(next)?.unwrap()];
    runs.sort_by_key(|run| run.schedule != job.id);
    assert_eq!(runs[0].chat, None);
    assert!(runs[1].schedule == other.id && runs[1].chat.is_some());
    assert_eq!(chats.schedule_by_id(job.id)?.next_ms, next + HOUR);
    assert_eq!(chats.schedule_history(job.id, 10)?.len(), 2);
    Ok(())
}

#[test]
fn a_claimed_run_waits_when_the_pause_comes_before_its_turn() -> io::Result<()> {
    let (root, chats, _) = setup(Provider::Claude)?;
    let options = Options {
        precheck: Some(Precheck {
            command: "true".into(),
            timeout_seconds: 5,
        }),
        ..Default::default()
    };
    let job = hourly(&chats, root.path(), options)?;
    let run = chats
        .claim_due(job.next_ms)?
        .unwrap()
        .dispatch
        .chat
        .unwrap();
    let state = |to: &str| {
        let sql = "UPDATE schedule_run_options SET state=?,branch='run',stdout='' WHERE chat=?";
        chats.db.execute(sql, [to, &run.to_string()]).unwrap()
    };
    state("passed");
    chats.pause_bot(job.bot, true)?;
    assert!(chats.claim_checked()?.is_none());
    assert!(chats.deferred(&run.to_string())?);
    chats.pause_bot(job.bot, false)?;
    assert_eq!(chats.claim_checked()?.unwrap().dispatch.chat, Some(run));
    // Claimed, and paused before its turn: it keeps the worktree it may already have.
    for before in ["started", "extra arguments only"] {
        state(before);
        if before != "started" {
            chats
                .db
                .execute("UPDATE schedule_run_options SET state=NULL", [])
                .unwrap();
        }
        assert!(!chats.defer_claimed(job.id, run)?);
        chats.pause_bot(job.bot, true)?;
        assert!(chats.defer_claimed(job.id, run)?);
        assert!(chats.claim_checked()?.is_none());
        assert_eq!(chats.schedule_history(job.id, 1)?[0].state, "queued");
        chats.pause_bot(job.bot, false)?;
        assert!(chats.claim_checked()?.is_some());
        let branch: Option<String> = chats
            .db
            .query_row("SELECT branch FROM schedule_run_options", [], |r| r.get(0))
            .unwrap();
        assert_eq!(branch, None);
    }
    Ok(())
}

#[test]
fn a_precheck_that_has_not_started_waits_for_the_pause_to_end() -> io::Result<()> {
    let (root, chats, _) = setup(Provider::Claude)?;
    let options = Options {
        precheck: Some(Precheck {
            command: "exit 0".into(),
            timeout_seconds: 5,
        }),
        ..Default::default()
    };
    let job = hourly(&chats, root.path(), options)?;
    let claim = chats.claim_due(job.next_ms)?.unwrap();
    assert!(claim.precheck);
    let run = claim.dispatch.chat.unwrap();
    chats.pause_bot(job.bot, true)?;
    chats.run_precheck(run)?;
    assert_eq!(chats.precheck_output(run)?, None);
    assert!(chats.deferred(&run.to_string())?);
    assert!(chats.claim_checked()?.is_none());
    // Long after the time the check had.
    let old = "UPDATE bot_work SET created=1 WHERE chat=?";
    chats.db.execute(old, [run.to_string()]).unwrap();
    chats.pause_bot(job.bot, false)?;
    let again = chats.claim_checked()?.unwrap();
    assert!(again.precheck && again.dispatch.chat == Some(run));
    assert!(chats.claim_checked()?.is_none());
    chats.run_precheck(run)?;
    assert!(chats.run_precheck(run).is_err());
    let checked = chats.claim_checked()?.unwrap();
    assert!(!checked.precheck && checked.dispatch.chat == Some(run));
    Ok(())
}

#[cfg(unix)]
#[test]
fn nothing_else_starts_a_paused_bot_and_accepted_work_is_kept() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if std::env::var_os("RUCA_PAUSE_FIXTURE").is_some() {
        return paused_bot_is_refused();
    }
    let root = tempfile::tempdir()?;
    let claude = root.path().join("claude");
    std::fs::write(&claude, "#!/bin/sh\nexit 0\n")?;
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o700))?;
    std::fs::write(root.path().join("worker"), "")?;
    let output = std::process::Command::new(std::env::current_exe()?)
        .env_clear()
        .env("RUCA_PAUSE_FIXTURE", "1")
        .env("HOME", root.path())
        .env("PATH", root.path())
        .current_dir(root.path())
        .args([
            "--exact",
            "chat::schedule::pause_tests::nothing_else_starts_a_paused_bot_and_accepted_work_is_kept",
        ])
        .output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[cfg(unix)]
fn paused_bot_is_refused() -> io::Result<()> {
    use crate::chat::{
        events::EventTarget,
        runs::{
            Plan,
            coordinator::{Progress, Ticket},
        },
    };
    let worker = std::env::current_dir()?.join("worker");
    let (root, chats, bot) = setup(Provider::Claude)?;
    let other = register(&chats, root.path(), Provider::Claude, "Helper")?;
    let paused = |error: io::Error| {
        assert!(error.to_string().starts_with("Scout is paused"), "{error}");
        // Callers show a busy schedule's error as something else.
        assert_ne!(error.kind(), io::ErrorKind::WouldBlock);
    };

    // Everything below was accepted or prepared before the pause.
    let job = chats.schedule(bot, "notes", 3600, true, true)?;
    let claimed = chats
        .reserve_run(&chats.schedule_by_id(job)?, now(), true)?
        .0;
    let trigger = chats.register_event_trigger(bot, "notes", "github.pr_opened", None, true)?;
    let event = |key| {
        let target = EventTarget::Trigger(trigger);
        chats.accept_routed_event(target, "github", "pr_opened", key, None, None)
    };
    let queued: Uuid = event("one")?.chat.parse().unwrap();
    let choices = ["notes".to_owned()];
    let gate = Uuid::new_v4();
    chats.create_gate(bot, gate, None, "Go on?", &choices, None)?;
    assert!(chats.run_task(other, "Ask Scout", false, &worker).is_err());
    let parent = chats.work(other, 1)?[0].chat;
    chats.allow_handoff(other, bot)?;
    let runs = chats.runs(root.path())?;
    let run = Uuid::new_v4();
    runs.create(run, "Tidy up")?;
    let tasks = [(Uuid::new_v4(), bot), (Uuid::new_v4(), other)];
    for (id, bot) in tasks {
        let plan = Plan {
            id,
            bot,
            saved: "notes".into(),
            parent: None,
            requires: vec![],
        };
        runs.add_task(run, plan)?;
    }
    let thread = chats.open_bot_thread(bot, "limited")?;
    let limited = Uuid::new_v4().to_string();
    chats
        .db
        .execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS chat_usage_limits(
                session TEXT PRIMARY KEY, resets INTEGER, auto INTEGER NOT NULL DEFAULT 0);
             UPDATE chats SET thread='2bf93430-f394-4fc1-8769-bb49ee59e99a' WHERE id='{thread}';
             INSERT INTO turns(chat,session,prompt,state,created) VALUES('{thread}','{limited}','Go','failed',1);
             INSERT INTO chat_usage_limits VALUES('{limited}',{},1);",
            now() - 1000
        ))
        .unwrap();
    let before = turns(&chats);

    chats.pause_bot(bot, true)?;
    let saved = chats.schedule_by_id(job)?;
    paused(
        chats
            .run_schedule_once(&saved, Uuid::new_v4(), &worker)
            .unwrap_err(),
    );
    let send_claimed = || {
        let admission = Admission::Schedule {
            schedule: job,
            run: claimed,
        };
        chats.send_turn(claimed, "Read the notes", &worker, admission)
    };
    let error = send_claimed().unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    paused(event("two").err().unwrap());
    assert_eq!(event("one")?.status, "duplicate");
    assert!(chats.dispatch_pending_events(&worker)?.is_empty());
    assert!(
        chats
            .send_turn(queued, "Read the notes", &worker, Admission::Event)
            .is_err()
    );
    paused(
        chats
            .resolve_gate(bot, gate, Some("notes"), &worker)
            .err()
            .unwrap(),
    );
    assert_eq!(chats.gate(bot, gate)?.gate.status, "pending");
    let request = Uuid::new_v4();
    let handoff = || chats.send_handoff(request, other, parent, bot, "notes", &worker);
    paused(handoff().err().unwrap());
    paused(runs.start(run, tasks[0].0, &worker).err().unwrap());
    chats.continue_due_limits(&worker, &Default::default(), true)?;
    assert_eq!(turns(&chats), before);

    // The coordinator goes on with the other bot's task and waits for this one's.
    let review = runs.review_coordinator(run, 2)?;
    let ticket = Ticket::new(run, &review.version, 2, 100)?;
    runs.begin_coordinator(&ticket, "Tidy up")?;
    let step = || runs.advance_coordinator(&ticket, &worker);
    let admitted = |what: &str, action: &dyn Fn() -> bool| {
        let before = turns(&chats);
        assert!(action(), "{what}: the worker here never starts");
        assert_eq!(turns(&chats), before + 1, "{what}");
    };
    admitted("other task", &|| step().is_err());
    assert!(runs.worker(run, tasks[1].0).is_ok());
    assert_eq!(step()?, Progress::Waiting);

    chats.pause_bot(bot, false)?;
    admitted("paused task", &|| step().is_err());
    assert!(runs.worker(run, tasks[0].0).is_ok());
    admitted("limit", &|| {
        chats
            .continue_due_limits(&worker, &Default::default(), true)
            .is_ok()
    });
    admitted("handoff", &|| handoff().is_err());
    admitted("gate", &|| {
        chats
            .resolve_gate(bot, gate, Some("notes"), &worker)
            .is_err()
    });
    admitted("event", &|| chats.dispatch_pending_events(&worker).is_ok());
    admitted("slot", &|| send_claimed().is_err());
    // The latest run is the one claimed last, also when the clock was set back before it.
    let run = chats
        .reserve_run(&chats.schedule_by_id(job)?, now() - 2 * HOUR, true)?
        .0;
    admitted("slot after the clock went back", &|| {
        let admission = Admission::Schedule { schedule: job, run };
        chats
            .send_turn(run, "Read the notes", &worker, admission)
            .is_err()
    });

    // Its owner can always write to it.
    chats.pause_bot(bot, true)?;
    admitted("owner", &|| {
        chats.run_task(bot, "Hello", false, &worker).is_err()
    });

    // A message that never became a turn leaves no task behind, however often it is tried.
    let held = || -> io::Result<_> { Ok((chats.work(bot, 100)?.len(), chats.list()?.len())) };
    let before = held()?;
    for _ in 0..2 {
        let gone = root.path().join("gone");
        assert!(chats.run_task(bot, "Hello", false, &gone).is_err());
        let sent = chats.run_task_with(bot, "Hello", |chat| {
            crate::chat::attachments::store(&chats.db, chat, "a.pdf", b"%PDF")?;
            chats.send(chat, "Hello", &gone)
        });
        assert!(sent.is_err());
    }
    assert_eq!(held()?, before);
    let files = "SELECT count(*) FROM chat_attachments";
    let files: u64 = chats
        .db
        .query_row(files, [], |r| r.get(0))
        .map_err(db_err)?;
    assert_eq!(files, 0);
    // One that got another message meanwhile keeps it.
    chats
        .db
        .execute_batch(
            "CREATE TEMP TRIGGER another AFTER UPDATE OF error ON bot_work BEGIN
                INSERT INTO chat_prompts(id,chat,prompt,revision,created) VALUES(NEW.chat,NEW.chat,'More',1,1);
             END",
        )
        .map_err(db_err)?;
    let gone = root.path().join("gone");
    assert!(chats.run_task(bot, "Hello", false, &gone).is_err());
    assert_eq!(held()?.0, before.0 + 1);
    let sent = chats.run_task_with(bot, "Hello", |chat| chats.send(chat, "Hello", &gone));
    assert!(sent.is_err());
    assert_eq!(held()?.0, before.0 + 2);
    let failed = |task: &bots::Task| task.state == "failed" && task.error.is_some();
    assert!(chats.work(bot, 2)?.iter().all(failed));
    Ok(())
}

#[test]
fn a_task_is_not_interrupted_while_its_files_are_stored() -> io::Result<()> {
    let (_root, chats, bot) = setup(Provider::Codex)?;
    let task = chats.insert_task(&chats.bot(bot)?, "task")?;
    let ago = |table: &str, column: &str, seconds: u64| {
        let sql = format!("UPDATE {table} SET {column}=?");
        chats.db.execute(&sql, [now() - seconds * 1000]).unwrap();
    };
    let state = || chats.work(bot, 1).unwrap().remove(0).state;
    ago("bot_work", "created", 300);
    assert_eq!(state(), "interrupted");
    crate::chat::attachments::store(&chats.db, task, "a.pdf", b"%PDF")?;
    ago("chat_attachments", "updated", 30);
    assert_eq!(state(), "queued");
    // The clock was set back meanwhile.
    chats
        .db
        .execute("UPDATE bot_work SET created=?", [now() + 3_600_000])
        .unwrap();
    assert_eq!(state(), "queued");
    // Whoever sent it is gone.
    ago("chat_attachments", "updated", 90);
    assert_eq!(state(), "interrupted");
    Ok(())
}

#[test]
fn new_chats_start_with_the_bots_settings_and_nothing_gets_more_than_it_had() -> io::Result<()> {
    let (root, chats, bot) = setup(Provider::Codex)?;
    let old = chats.open_bot_thread(bot, "old")?;
    let set = |permission: &str| {
        chats.set_bot_settings(
            bot,
            &Settings {
                model: Some("gpt-5.6-terra".into()),
                effort: Some("high".into()),
                permission: Some(permission.into()),
                ..Default::default()
            },
        )
    };
    let options = |chat| -> io::Result<_> {
        let o = chats.stored_options(chat)?;
        Ok((o.model, o.reasoning_effort, o.permission))
    };
    let given = |permission: Option<&str>| {
        (
            Some("gpt-5.6-terra".to_owned()),
            Some("high".to_owned()),
            permission.map(str::to_owned),
        )
    };
    set("ask")?;
    assert_eq!(options(old)?, (None, None, None));
    let started = chats.start_bot_session(bot, Uuid::new_v4())?.session_id;
    let task = chats.insert_task(&chats.bot(bot)?, "task")?;
    for chat in [chats.open_bot_thread(bot, "new")?, started, task] {
        assert_eq!(options(chat)?, given(Some("ask")));
    }
    // A mode above asking is for chats the owner opens, never for a run.
    set("full-access")?;
    let task = chats.insert_task(&chats.bot(bot)?, "task")?;
    assert_eq!(options(task)?, given(None));
    chats.set_look_around(bot, Some(look_around::Every::Morning))?;
    let look = chats.look_around(bot)?.schedule.unwrap();
    let look = chats.reserve_run(&look, now(), true)?.0;
    assert_eq!(options(look)?, given(Some("ask")));
    // An automation's own arguments win.
    let job = chats.schedule(bot, "notes", 3600, true, true)?;
    let mut job = chats.schedule_by_id(job)?;
    job.options.extra_args = Some("--model gpt-5.6-sol".into());
    let run = chats.reserve_run(&job, now(), true)?.0;
    assert_eq!(options(run)?, (None, None, None));

    // The pause and the settings are separate, and leave the role's revision alone.
    let revision = chats.bot(bot)?.role.revision()?;
    chats.pause_bot(bot, true)?;
    assert_eq!(chats.bot(bot)?.settings.effort.as_deref(), Some("high"));
    set("ask")?;
    assert!(chats.bot(bot)?.paused);
    assert_eq!(chats.bot(bot)?.role.revision()?, revision);

    let claude = register(&chats, root.path(), Provider::Claude, "Writer")?;
    let effort = Settings {
        model: Some("gpt-5.6-terra".into()),
        effort: Some("ultra".into()),
        ..Default::default()
    };
    // Not a level of Claude.
    assert!(chats.set_bot_settings(claude, &effort).is_err());
    // A new bot comes with its settings or not at all.
    let make = |provider| {
        let role = chats.bot(bot)?.role;
        chats.register_bot_with(root.path(), provider, role, &effort)
    };
    let bots = chats.bots()?.len();
    assert!(make(Provider::Claude).is_err());
    assert_eq!(chats.bots()?.len(), bots);
    let made = make(Provider::Codex)?;
    assert_eq!(chats.bot(made)?.settings, effort);
    // An unused bot can still be removed, and takes its settings along.
    let unused = chats.register_bot(root.path(), Provider::Codex, chats.bot(bot)?.role)?;
    chats.pause_bot(unused, true)?;
    chats.set_tidy_up(unused, true)?;
    chats.set_look_focus(unused, "open questions")?;
    let review = chats.review_bot_removal(unused)?;
    assert!(review.empty && chats.remove_empty_bot(unused, &review.revision)?);
    let left: u64 = chats
        .db
        .query_row(
            "SELECT (SELECT count(*) FROM bot_settings WHERE bot=?1)
                +(SELECT count(*) FROM bot_tidy_ups WHERE bot=?1)
                +(SELECT count(*) FROM bot_look_focus WHERE bot=?1)",
            [unused.to_string()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
    Ok(())
}

#[test]
fn a_claude_bot_gives_its_effort_and_fast_mode_only_with_its_own_model() -> io::Result<()> {
    let (_root, chats, bot) = setup(Provider::Claude)?;
    let settings = |model: Option<&str>, fast| Settings {
        model: model.map(str::to_owned),
        effort: Some("max".into()),
        fast,
        permission: None,
    };
    let options = |chat| -> io::Result<_> {
        let o = chats.stored_options(chat)?;
        Ok((o.model, o.reasoning_effort, o.fast))
    };
    // Its fast mode needs a named model.
    assert!(chats.set_bot_settings(bot, &settings(None, true)).is_err());
    chats.set_bot_settings(bot, &settings(None, false))?;
    let chat = chats.open_bot_thread(bot, "default")?;
    assert_eq!(options(chat)?, (None, Some("max".into()), false));

    let fast = settings(Some("fable"), true);
    chats.set_bot_settings(bot, &fast)?;
    assert_eq!(chats.bot(bot)?.settings, fast);
    let given = (Some("fable".to_owned()), Some("max".to_owned()), true);
    let start = || io::Result::Ok(chats.start_bot_session(bot, Uuid::new_v4())?.session_id);
    let blank = start()?;
    assert_eq!(options(blank)?, given);
    assert_eq!(start()?, blank);
    // The arguments of an automation bring another model, without what was chosen for this one.
    let job = chats.schedule(bot, "notes", 3600, true, true)?;
    let mut job = chats.schedule_by_id(job)?;
    let run = chats.reserve_run(&job, now(), true)?.0;
    assert_eq!(options(run)?, given);
    job.options.extra_args = Some("--model opus".into());
    let run = chats.reserve_run(&job, now() + 1, true)?.0;
    assert_eq!(options(run)?, (None, None, false));
    // The chats it has keep theirs. Only in a group, where nobody could turn it off, it ends too.
    let profile = chats.bot(bot)?;
    let member = chats.create(&profile.cwd, Provider::Claude)?;
    let row = [&bot.to_string(), &member.to_string()];
    let join = "INSERT INTO bot_group_chats VALUES('room','group',?,'1',?)";
    chats.db.execute(join, row).unwrap();
    chats.start_with_settings(member, &profile)?;
    assert_eq!(options(member)?, given);
    let slow = settings(Some("fable"), false);
    chats.set_bot_settings(bot, &slow)?;
    assert_eq!(options(member)?, (given.0.clone(), given.1.clone(), false));
    assert_eq!(options(blank)?, given);
    chats.set_bot_settings(bot, &fast)?;
    // An earlier Ruca saves another model and leaves the rest of the row as it is.
    for model in ["opus", "fable"] {
        chats
            .db
            .execute("UPDATE bot_settings SET model=?", [model])
            .unwrap();
        assert!(!chats.bot(bot)?.settings.fast);
    }
    Ok(())
}
