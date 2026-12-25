use super::*;
use crate::{Store, chat::bots::Role};
use std::sync::Barrier;

struct Fixture {
    _root: tempfile::TempDir,
    store: Store,
    chats: Chats,
    job: Schedule,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let store = Store::at(&root.path().join("profile"))?;
        let chats = store.chats()?;
        let bot = chats.register_bot(
            root.path(),
            Provider::Claude,
            Role {
                name: "Reviewer".into(),
                purpose: "Test reports".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )?;
        chats.save_prompt(bot, "report", "private schedule prompt")?;
        let id = chats.schedule(bot, "report", 3600, false, true)?;
        let job = chats.schedule_by_id(id)?;
        Ok(Self {
            _root: root,
            store,
            chats,
            job,
        })
    }

    fn reserve(&self, slot: u64, state: Option<&str>) -> io::Result<Uuid> {
        let tx = self.chats.db.unchecked_transaction().map_err(db_err)?;
        let bot = self.chats.bot(self.job.bot)?;
        let id = self.chats.insert_task(&bot, &self.job.name)?;
        tx.execute(
            "INSERT INTO scheduled_work(schedule,slot,chat) VALUES(?,?,?)",
            params![self.job.id.to_string(), slot, id.to_string()],
        )
        .map_err(db_err)?;
        if let Some(state) = state {
            tx.execute(
                "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,?,?)",
                params![
                    id.to_string(),
                    Uuid::new_v4().to_string(),
                    self.job.prompt,
                    state,
                    now()
                ],
            )
            .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)?;
        Ok(id)
    }

    fn cancel(&self, chat: Uuid) -> io::Result<Value> {
        self.chats.cancel_schedule_run(self.job.id, chat)
    }

    fn original_state(&self, chat: Uuid) -> io::Result<String> {
        self.chats
            .db
            .query_row(
                "SELECT state FROM turns WHERE chat=? ORDER BY number LIMIT 1",
                [chat.to_string()],
                |r| r.get(0),
            )
            .map_err(db_err)
    }

    fn busy(&self) -> io::Result<bool> {
        self.chats.prior_job_active(&self.job.id.to_string(), now())
    }
}

#[test]
fn a_run_that_never_started_ends_after_the_clock_moved_back() -> io::Result<()> {
    let f = Fixture::new()?;
    f.reserve(10, None)?;
    let states = || -> io::Result<_> {
        let run = f.chats.schedule_history(f.job.id, 1)?.remove(0).state;
        let task = f.chats.work(f.job.bot, 1)?.remove(0).state;
        Ok((f.busy()?, run, task))
    };
    assert_eq!(states()?, (true, "queued".into(), "queued".into()));
    f.chats
        .db
        .execute("UPDATE bot_work SET created=?", [now() + 3_600_000])
        .map_err(db_err)?;
    let ended = (false, "interrupted".into(), "interrupted".into());
    assert_eq!(states()?, ended);
    Ok(())
}

#[test]
fn canceled_run_releases_only_its_watch_and_keeps_the_next_slot() -> io::Result<()> {
    let f = Fixture::new()?;
    let chat = f.reserve(10, Some("running"))?;
    assert!(f.busy()?);
    let before = f.chats.schedule_by_id(f.job.id)?;
    let first = f.cancel(chat)?;
    assert_eq!(first["run"]["id"], chat.to_string());
    assert_eq!(first["run"]["state"], "canceled");
    assert_eq!(first["run"]["status"], "dispatch_failed");
    assert_eq!(first["run"]["errorCode"], "runCancelled");
    assert_eq!(first["processAction"], "none");
    assert!(!first.to_string().contains(&f.job.prompt));
    assert_eq!(f.chats.schedule_by_id(f.job.id)?, before);
    assert_eq!(f.original_state(chat)?, "running");
    assert!(!f.busy()?);
    let next = f.chats.claim_due(before.next_ms)?.unwrap();
    assert_eq!(next.dispatch.slot_ms, before.next_ms);
    let other = next.dispatch.chat.unwrap();
    assert_ne!(chat, other);
    let after = f.chats.schedule_by_id(f.job.id)?;
    assert_eq!(after.last_chat, Some(other));
    assert_eq!(after.next_ms, before.next_ms + 3_600_000);
    for state in ["failed", "completed"] {
        f.chats.db.execute("UPDATE turns SET state=?,answer='original content',error='late detail' WHERE chat=?",
            params![state,chat.to_string()]).map_err(db_err)?;
        let reopened = f.store.chats()?;
        assert_eq!(reopened.cancel_schedule_run(f.job.id, chat)?, first);
        let history = reopened.schedule_runs(f.job.id, Some(before.next_ms), 1)?;
        assert_eq!(history["runs"][0], first["run"]);
        assert!(!history.to_string().contains("late detail"));
        assert_eq!(
            reopened.history(chat, None, 1)?[0].answer,
            "original content"
        );
        assert_eq!(reopened.schedule_by_id(f.job.id)?, after);
    }
    Ok(())
}

#[test]
fn concurrent_cancellations_share_one_durable_receipt() -> io::Result<()> {
    let f = Fixture::new()?;
    let chat = f.reserve(10, Some("running"))?;
    let review = f.chats.review_schedule_run(f.job.id, chat)?;
    let left = f.store.chats()?;
    let right = f.store.chats()?;
    let barrier = Barrier::new(2);
    let cancel = |connection: Chats| {
        barrier.wait();
        connection.cancel_reviewed_schedule_run(&review)
    };
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| cancel(left));
        let b = scope.spawn(|| cancel(right));
        (a.join().unwrap(), b.join().unwrap())
    });
    let a = a?;
    assert_eq!(a, b?);
    assert_eq!(a, f.store.chats()?.cancel_schedule_run(f.job.id, chat)?);
    let count: i64 = f
        .chats
        .db
        .query_row("SELECT count(*) FROM schedule_run_cancellations", [], |r| {
            r.get(0)
        })
        .map_err(db_err)?;
    assert_eq!(count, 1);
    assert_eq!(f.original_state(chat)?, "running");
    Ok(())
}

#[test]
fn failed_commit_is_not_acknowledged_and_retry_still_works() -> io::Result<()> {
    let f = Fixture::new()?;
    let prior = f.reserve(10, Some("running"))?;
    f.cancel(prior)?;
    let chat = f.reserve(20, Some("running"))?;
    let before = f.chats.schedule_by_id(f.job.id)?;
    // Introduce a deferred constraint failure in this disposable database.
    // The INSERT succeeds, but SQLite rejects COMMIT.
    f.chats.db.execute_batch("PRAGMA foreign_keys=ON;
        CREATE TABLE fixture_parent(id INTEGER PRIMARY KEY);
        CREATE TABLE fixture_child(id INTEGER REFERENCES fixture_parent(id) DEFERRABLE INITIALLY DEFERRED);
        CREATE TRIGGER fixture_reject AFTER INSERT ON schedule_run_cancellations
        BEGIN INSERT INTO fixture_child(id) VALUES(1); END;").map_err(db_err)?;
    assert!(f.cancel(chat).is_err());
    assert!(
        f.chats
            .schedule_cancellation(&f.job.id.to_string(), &chat.to_string())?
            .is_none()
    );
    assert_eq!(f.chats.schedule_by_id(f.job.id)?, before);
    assert_eq!(f.original_state(chat)?, "running");
    assert!(f.busy()?);
    f.chats
        .db
        .execute_batch("DROP TRIGGER fixture_reject")
        .map_err(db_err)?;
    assert_eq!(f.cancel(chat)?["run"]["errorCode"], "runCancelled");
    assert_eq!(f.chats.schedule_history(f.job.id, 1)?[0].state, "canceled");
    Ok(())
}

#[test]
fn starting_refused_and_final_or_failed_runs_remain_unchanged() -> io::Result<()> {
    let f = Fixture::new()?;
    let empty = f.reserve(1, None)?;
    assert_eq!(
        f.cancel(empty).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    f.chats
        .db
        .execute(
            "UPDATE bot_work SET error='preflight failure' WHERE chat=?",
            [empty.to_string()],
        )
        .map_err(db_err)?;
    let failed = f.cancel(empty)?;
    assert_eq!(failed["run"]["state"], "failed");
    assert!(failed["run"].get("errorCode").is_none());
    assert_eq!(
        f.chats.schedule_history(f.job.id, 1)?[0].error.as_deref(),
        Some("preflight failure")
    );
    let queued = f.reserve(2, Some("queued"))?;
    let selected = f.chats.review_schedule_run(f.job.id, queued)?;
    assert_eq!(
        f.chats
            .cancel_reviewed_schedule_run(&selected)
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(f.original_state(queued)?, "queued");
    f.chats
        .db
        .execute(
            "UPDATE turns SET state='failed',error='provider failure' WHERE chat=?",
            [queued.to_string()],
        )
        .map_err(db_err)?;
    let failure = f.chats.cancel_reviewed_schedule_run(&selected)?;
    assert_eq!(failure["run"]["status"], "dispatch_failed");
    assert!(failure["run"].get("errorCode").is_none());
    assert!(!failure.to_string().contains("provider failure"));
    assert_eq!(
        f.chats.schedule_history(f.job.id, 1)?[0].error.as_deref(),
        Some("provider failure")
    );
    let done = f.reserve(3, Some("completed"))?;
    assert_eq!(f.cancel(done)?["run"]["state"], "completed");
    assert!(
        !f.chats
            .db
            .table_exists(None, "schedule_run_cancellations")
            .map_err(db_err)?
    );
    Ok(())
}

#[test]
fn changed_runs_and_newer_turns_never_inherit_the_review() -> io::Result<()> {
    let f = Fixture::new()?;
    let chat = f.reserve(1, Some("running"))?;
    let review = f.chats.review_schedule_run(f.job.id, chat)?;
    assert!(f.cancel(Uuid::new_v4()).is_err());
    assert!(f.chats.cancel_schedule_run(Uuid::new_v4(), chat).is_err());
    f.chats
        .db
        .execute(
            "UPDATE turns SET session=? WHERE chat=?",
            params![Uuid::new_v4().to_string(), chat.to_string()],
        )
        .map_err(db_err)?;
    assert!(f.chats.cancel_reviewed_schedule_run(&review).is_err());
    assert!(f.busy()?);
    let reviewed = f.chats.review_schedule_run(f.job.id, chat)?;
    let canceled = f.chats.cancel_reviewed_schedule_run(&reviewed)?;
    f.chats
        .db
        .execute(
            "UPDATE turns SET state='completed' WHERE chat=?",
            [chat.to_string()],
        )
        .map_err(db_err)?;
    f.chats.db.execute("INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'follow-up','running',?)",
        params![chat.to_string(),Uuid::new_v4().to_string(),now()]).map_err(db_err)?;
    assert!(f.busy()?);
    assert_eq!(f.chats.cancel_reviewed_schedule_run(&reviewed)?, canceled);
    assert!(f.busy()?);
    f.chats
        .db
        .execute(
            "UPDATE bot_schedules SET prompt='replaced' WHERE id=?",
            [f.job.id.to_string()],
        )
        .map_err(db_err)?;
    assert!(f.chats.cancel_reviewed_schedule_run(&reviewed).is_err());
    Ok(())
}
