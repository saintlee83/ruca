use super::*;
use crate::{
    Store,
    chat::{Provider, bots::Role},
};
use std::sync::Barrier;

struct Fixture {
    root: tempfile::TempDir,
    store: Store,
    run: Uuid,
    bot: Uuid,
}

#[derive(Clone, Copy)]
struct Dispatch {
    task: Uuid,
    chat: Uuid,
    session: Uuid,
}

const PROMPT: &str = "private saved instructions";

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let store = Store::at(&root.path().join("profile"))?;
        let chats = store.chats()?;
        let bot = chats.register_bot(
            root.path(),
            Provider::Claude,
            Role {
                name: "Worker".into(),
                purpose: "Review".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )?;
        chats.save_prompt(bot, "check", PROMPT)?;
        let run = Uuid::new_v4();
        chats.runs(root.path())?.create(run, "Lifecycle")?;
        Ok(Self {
            root,
            store,
            run,
            bot,
        })
    }

    fn runs<'a>(&self, chats: &'a Chats) -> io::Result<Runs<'a>> {
        chats.runs(self.root.path())
    }

    fn plan(&self, runs: &Runs<'_>, requires: Vec<Uuid>) -> io::Result<Uuid> {
        let id = Uuid::new_v4();
        runs.add_task(
            self.run,
            Plan {
                id,
                bot: self.bot,
                saved: "check".into(),
                parent: None,
                requires,
            },
        )?;
        Ok(id)
    }

    // Reserve exactly the production chat and turn, without starting a provider.
    fn reserve(&self, runs: &Runs<'_>) -> io::Result<Dispatch> {
        let task = self.plan(runs, vec![])?;
        let tx = runs.write()?;
        let bot = runs.chats.bot(self.bot)?;
        let (chat, session, turn) = runs.chats.reserve_task(&tx, &bot, "check", PROMPT)?;
        tx.execute(
            "INSERT INTO run_workers(task,chat,turn,created) VALUES(?,?,?,?)",
            params![task.to_string(), chat.to_string(), turn, now()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(Dispatch {
            task,
            chat,
            session,
        })
    }
}

impl Dispatch {
    fn finish(&self, runs: &Runs<'_>, state: &str, time: u64) -> io::Result<()> {
        runs.db()
            .execute(
                "UPDATE turns SET state=?,finished=?,answer='private result' WHERE session=?",
                params![state, time, self.session.to_string()],
            )
            .map_err(db_err)?;
        Ok(())
    }

    fn binding(&self, runs: &Runs<'_>) -> io::Result<Binding> {
        runs.binding(Target::Session(self.session))
    }
}

#[test]
fn keep_wins_before_stop_and_release() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.store.chats()?;
    let runs = f.runs(&chats)?;
    let first = f.reserve(&runs)?;
    let kept = f.reserve(&runs)?;
    assert_eq!(
        runs.worker_auto_close(kept.session)?,
        json!({"autoClose":{"kept":false,"closesAt":null}})
    );
    assert!(runs.worker_release(f.run, kept.task).is_err());
    let protected = json!({"autoClose":{"kept":true}});
    assert_eq!(runs.worker_keep_open(kept.session, true)?, protected);
    assert_eq!(runs.worker_keep_open(kept.session, true)?, protected);
    assert_eq!(runs.worker_retain(f.run, kept.task)?["reason"], "user_kept");
    assert!(is_worker_kept_open(
        &runs.stop_worker(f.run, kept.task).err().unwrap()
    ));
    assert!(is_worker_kept_open(&runs.stop(f.run).err().unwrap()));
    assert_eq!(runs.current()?.unwrap().state, "active");
    assert_eq!(first.binding(&runs)?.turn_state, "queued");
    assert_eq!(first.binding(&runs)?.state, "active");
    kept.finish(&runs, "completed", now() - GRACE_MS * 2)?;
    assert_eq!(
        runs.worker_release(f.run, kept.task)?["reason"],
        "user_kept"
    );
    let reopened = f.store.chats()?;
    let runs = f.runs(&reopened)?;
    assert_eq!(runs.worker_auto_close(kept.session)?, protected);
    let before = now();
    let deadline = runs.worker_keep_open(kept.session, false)?;
    assert!(
        deadline["autoClose"]["closesAt"]
            .as_str()
            .unwrap()
            .ends_with('Z')
    );
    let original = kept.binding(&runs)?.deadline.unwrap();
    assert!(original >= (before + GRACE_MS) as i64);
    assert_eq!(runs.worker_keep_open(kept.session, false)?, deadline);
    assert_eq!(kept.binding(&runs)?.deadline, Some(original));
    assert_eq!(runs.stop(f.run)?.state, "stopped");
    assert_eq!(first.binding(&runs)?.turn_state, "canceled");
    assert_eq!(first.binding(&runs)?.state, "stopped");
    assert_eq!(
        runs.worker_release(f.run, first.task)?["reason"],
        "identity_unproven"
    );
    Ok(())
}

#[test]
fn keep_toggle_cannot_clear_an_existing_coordinator_hold() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.store.chats()?;
    let runs = f.runs(&chats)?;
    let d = f.reserve(&runs)?;
    assert_eq!(
        runs.worker_retain(f.run, d.task)?["reason"],
        "user_requested"
    );
    let held = json!({"autoClose":null});
    assert_eq!(runs.worker_keep_open(d.session, true)?, held);
    assert_eq!(runs.worker_keep_open(d.session, false)?, held);
    d.finish(&runs, "completed", now() - GRACE_MS * 2)?;
    assert_eq!(runs.worker_keep_open(d.session, true)?, held);
    let reopened = f.store.chats()?;
    let runs = f.runs(&reopened)?;
    assert_eq!(runs.worker_keep_open(d.session, false)?, held);
    let bound = d.binding(&runs)?;
    assert_eq!(bound.state, "user_requested");
    assert!(!bound.kept);
    assert_eq!(bound.deadline, None);
    assert_eq!(
        runs.worker_dock(f.run, None, 10)?["rows"][0]["dispatchId"],
        d.task.to_string()
    );
    assert_eq!(runs.worker_release(f.run, d.task)?["state"], "released");
    Ok(())
}

#[test]
fn retain_release_preserve_history_and_start_identity() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.store.chats()?;
    let runs = f.runs(&chats)?;
    let d = f.reserve(&runs)?;
    let after = f.plan(&runs, vec![d.task])?;
    assert_eq!(
        runs.worker_retain(f.run, d.task)?["reason"],
        "user_requested"
    );
    d.finish(&runs, "completed", now() - 2 * GRACE_MS)?;
    assert_eq!(runs.worker_auto_close(d.session)?["autoClose"], Value::Null);
    assert_eq!(
        runs.worker_keep_open(d.session, false)?["autoClose"],
        Value::Null
    );
    let dock = runs.worker_dock(f.run, None, 10)?;
    assert_eq!(dock["rows"][0]["sessionId"], d.session.to_string());
    assert_eq!(runs.session_address(d.session)?, d.chat);
    let settlement = dock["rows"][0]["settlement"].as_str().unwrap();
    let released = runs.worker_release(f.run, d.task)?;
    assert_eq!(released["state"], "released");
    assert_eq!(
        released["archive"],
        json!({"source":"structured_journal","status":"captured"})
    );
    assert!(!released.to_string().contains("private"));
    assert!(
        runs.worker_dock(f.run, None, 10)?["rows"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        runs.acknowledge_worker(f.run, d.task, settlement, true)
            .is_err()
    );
    assert!(runs.session_address(d.session).is_err());
    assert!(runs.worker_keep_open(d.session, true).is_err());
    assert_eq!(
        runs.worker_release(f.run, d.task)?["state"],
        "already_released"
    );
    assert_eq!(
        runs.worker_retain(f.run, d.task)?["state"],
        "already_released"
    );
    assert_eq!(runs.read_task(f.run, after)?.state, "ready");
    assert!(chats.check_manual(d.chat).is_err());
    let replay = runs.start(f.run, d.task, Path::new("not-a-provider"))?;
    assert_eq!(replay.session, d.session.to_string());
    assert_eq!(replay.prompt, PROMPT);
    assert_eq!(replay.answer, "private result");
    Ok(())
}

#[test]
fn deadlines_survive_restart_and_legacy_backfill() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.store.chats()?;
    let runs = f.runs(&chats)?;
    let d = f.reserve(&runs)?;
    let time = now() - 5_000;
    d.finish(&runs, "failed", time)?;
    let deadline = Some((time + GRACE_MS) as i64);
    assert_eq!(d.binding(&runs)?.deadline, deadline);
    let old = f.reserve(&runs)?;
    old.finish(&runs, "completed", now() - GRACE_MS - 1)?;
    // Simulate an existing v8 database created before the lifecycle extension.
    runs.db().execute_batch("DROP TRIGGER run_bind_worker; DROP TRIGGER run_worker_settled;
        DROP VIEW run_bound_workers; DROP VIEW run_dispatch_sources; DROP TABLE run_worker_lifecycle;").map_err(db_err)?;
    drop(chats);
    let reopened = f.store.chats()?;
    let runs = f.runs(&reopened)?;
    assert_eq!(d.binding(&runs)?.deadline, deadline);
    d.finish(&runs, "failed", now())?;
    assert_eq!(d.binding(&runs)?.deadline, deadline);
    assert_eq!(
        runs.worker_dock(f.run, None, 10)?["rows"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(old.binding(&runs)?.state, "released");
    assert_eq!(
        runs.worker_auto_close(old.session)?,
        json!({"autoClose":null})
    );
    runs.db()
        .execute(
            "UPDATE run_worker_lifecycle SET deadline=? WHERE task=?",
            params![now() - 1, d.task.to_string()],
        )
        .map_err(db_err)?;
    let resumed = f.store.chats()?;
    let runs = f.runs(&resumed)?;
    assert_eq!(
        runs.worker_release(f.run, d.task)?["state"],
        "already_released"
    );
    assert_eq!(runs.worker(f.run, d.task)?.answer, "private result");
    Ok(())
}

#[test]
fn abandon_revokes_only_this_dispatch_and_blocks_late_success() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.store.chats()?;
    let runs = f.runs(&chats)?;
    let d = f.reserve(&runs)?;
    let queued = f.reserve(&runs)?;
    let after = f.plan(&runs, vec![d.task])?;
    runs.db()
        .execute(
            "UPDATE turns SET state='running' WHERE session=?",
            [d.session.to_string()],
        )
        .map_err(db_err)?;
    let response = runs.worker_abandon(f.run, d.task)?;
    assert_eq!(response["state"], "abandoned");
    assert_eq!(response["processAction"], "none");
    assert_eq!(response["alreadySettled"], false);
    assert!(response["warning"].is_string());
    assert_eq!(d.binding(&runs)?.turn_state, "running");
    assert_eq!(queued.binding(&runs)?.turn_state, "queued");
    assert!(runs.stop_worker(f.run, d.task).is_err());
    assert!(runs.session_address(d.session).is_err());
    assert_eq!(runs.worker_abandon(f.run, d.task)?["alreadySettled"], true);
    assert_eq!(
        runs.worker_release(f.run, d.task)?["reason"],
        "identity_unproven"
    );
    assert_eq!(
        runs.worker_abandon(f.run, queued.task)?["state"],
        "abandoned"
    );
    assert_eq!(queued.binding(&runs)?.turn_state, "canceled");
    assert_eq!(runs.read_task(f.run, after)?.state, "blocked");
    d.finish(&runs, "completed", now())?;
    let reopened = f.store.chats()?;
    let runs = f.runs(&reopened)?;
    let worker = runs.worker(f.run, d.task)?;
    assert_eq!(worker.task.state, "abandoned");
    assert_eq!(worker.task.worker_state.as_deref(), Some("abandoned"));
    assert_eq!(worker.answer, "private result");
    assert_eq!(runs.read_task(f.run, after)?.state, "blocked");
    assert!(runs.start(f.run, after, Path::new("never-start")).is_err());
    assert_eq!(runs.stop(f.run)?.state, "stopped");
    Ok(())
}

#[test]
fn changed_binding_is_rejected() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.store.chats()?;
    let runs = f.runs(&chats)?;
    let d = f.reserve(&runs)?;
    let other = tempfile::tempdir()?;
    let foreign = chats.runs(other.path())?;
    assert!(foreign.worker_auto_close(d.session).is_err());
    assert!(foreign.worker_release(f.run, d.task).is_err());
    assert!(runs.worker_abandon(Uuid::new_v4(), d.task).is_err());
    assert!(runs.worker_keep_open(d.chat, true).is_err());
    let replacement = Uuid::new_v4();
    runs.db()
        .execute(
            "UPDATE turns SET session=? WHERE session=?",
            params![replacement.to_string(), d.session.to_string()],
        )
        .map_err(db_err)?;
    assert!(runs.worker_keep_open(d.session, true).is_err());
    assert!(runs.worker_keep_open(replacement, true).is_err());
    assert!(runs.worker_abandon(f.run, d.task).is_err());
    assert!(runs.worker(f.run, d.task).is_err());
    assert!(runs.stop(f.run).is_err());
    assert!(runs.current()?.is_some());
    runs.db()
        .execute(
            "UPDATE turns SET session=? WHERE session=?",
            params![d.session.to_string(), replacement.to_string()],
        )
        .map_err(db_err)?;
    runs.db()
        .execute(
            "UPDATE bot_work SET bot=? WHERE chat=?",
            params![Uuid::new_v4().to_string(), d.chat.to_string()],
        )
        .map_err(db_err)?;
    assert!(runs.worker_retain(f.run, d.task).is_err());
    assert!(runs.session_address(d.session).is_err());
    Ok(())
}

#[test]
fn keep_and_release_are_serialized() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.store.chats()?;
    let runs = f.runs(&chats)?;
    let d = f.reserve(&runs)?;
    d.finish(&runs, "completed", now())?;
    let barrier = Barrier::new(2);
    thread::scope(|scope| {
        let contender = scope.spawn(|| {
            let other = f.store.chats().unwrap();
            let runs = f.runs(&other).unwrap();
            barrier.wait();
            runs.worker_keep_open(d.session, true)
        });
        barrier.wait();
        let release = runs.worker_release(f.run, d.task)?;
        let keep = contender.join().unwrap();
        if keep.is_ok() {
            assert_eq!(release["reason"], "user_kept");
            assert!(d.binding(&runs)?.kept);
        } else {
            assert_eq!(release["state"], "released");
            assert_eq!(d.binding(&runs)?.state, "released");
        }
        Ok(())
    })
}

#[test]
fn stop_claim_rejects_abandon_and_keeps_late_success_blocked() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.store.chats()?;
    let runs = f.runs(&chats)?;
    let d = f.reserve(&runs)?;
    let after = f.plan(&runs, vec![d.task])?;
    // Simulate a running provider with an already committed stop claim.
    let tx = runs.write()?;
    tx.execute(
        "UPDATE turns SET state='running' WHERE session=?",
        [d.session.to_string()],
    )
    .map_err(db_err)?;
    tx.execute(
        "UPDATE run_worker_lifecycle SET state='stopping' WHERE task=?",
        [d.task.to_string()],
    )
    .map_err(db_err)?;
    tx.commit().map_err(db_err)?;
    let other = f.store.chats()?;
    let observed = f.runs(&other)?;
    assert!(observed.worker_abandon(f.run, d.task).is_err());
    assert!(observed.worker_keep_open(d.session, true).is_err());
    d.finish(&runs, "completed", now())?;
    let worker = observed.worker(f.run, d.task)?;
    assert_eq!(worker.task.state, "failed");
    assert_eq!(worker.task.worker_state.as_deref(), Some("stopped"));
    assert_eq!(worker.answer, "private result");
    assert_eq!(observed.read_task(f.run, after)?.state, "blocked");
    assert_eq!(observed.worker_abandon(f.run, d.task)?["state"], "stopped");
    assert_eq!(
        observed.worker_release(f.run, d.task)?["reason"],
        "identity_unproven"
    );
    Ok(())
}

#[test]
fn a_worker_that_never_started_ends_after_the_clock_moved_back() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.store.chats()?;
    let runs = f.runs(&chats)?;
    let d = f.reserve(&runs)?;
    assert_eq!(runs.worker(f.run, d.task)?.task.state, "dispatched");
    runs.db()
        .execute("UPDATE turns SET created=?", [now() + 86_400_000])
        .map_err(db_err)?;
    assert_eq!(runs.worker(f.run, d.task)?.task.state, "failed");
    assert_eq!(d.binding(&runs)?.turn_state, "interrupted");
    Ok(())
}

#[test]
fn an_interrupted_stop_keeps_the_run_current_for_a_repeat() -> io::Result<()> {
    let f = Fixture::new()?;
    let chats = f.store.chats()?;
    let runs = f.runs(&chats)?;
    f.reserve(&runs)?;
    runs.db()
        .execute_batch(
            "CREATE TEMP TRIGGER interrupted BEFORE UPDATE OF state ON main.local_runs
             WHEN NEW.state='stopped' BEGIN SELECT RAISE(ABORT,'interrupted'); END;",
        )
        .map_err(db_err)?;
    assert!(runs.stop(f.run).is_err());
    let current = runs.current()?.unwrap();
    assert_eq!(
        (current.id.as_str(), current.state.as_str()),
        (&*f.run.to_string(), "stopping")
    );
    runs.db()
        .execute_batch("DROP TRIGGER interrupted")
        .map_err(db_err)?;
    assert_eq!(runs.stop(f.run)?.state, "stopped");
    assert!(runs.current()?.is_none());
    Ok(())
}

#[test]
fn a_refused_coordinator_says_what_to_do() -> io::Result<()> {
    use super::super::coordinator::Ticket;
    let f = Fixture::new()?;
    let chats = f.store.chats()?;
    let runs = f.runs(&chats)?;
    f.plan(&runs, vec![])?;
    let version = runs.review_coordinator(f.run, 1)?.version;
    runs.begin_coordinator(&Ticket::new(f.run, &version, 1, 100)?, "Lifecycle")?;
    let other = Ticket::new(f.run, &version, 2, 100)?;
    let error = runs.begin_coordinator(&other, "Lifecycle").unwrap_err();
    assert!(error.to_string().contains("stop it"), "{error}");

    let second = Fixture {
        run: Uuid::new_v4(),
        ..f
    };
    runs.create(second.run, "Second")?;
    second.plan(&runs, vec![])?;
    let version = runs.review_coordinator(second.run, 1)?.version;
    let ticket = Ticket::new(second.run, &version, 1, 100)?;
    let error = runs.begin_coordinator(&ticket, "Second").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    assert!(error.to_string().contains(&f.run.to_string()), "{error}");
    Ok(())
}
