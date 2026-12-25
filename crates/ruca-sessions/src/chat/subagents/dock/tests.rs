use super::*;
use crate::chat::{
    Store,
    bots::Role,
    runs::Plan,
    subagents,
    subagents::{Background, Subagent, Text},
};

struct Fixture {
    root: tempfile::TempDir,
    chats: Chats,
    chat: Uuid,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let folder = root.path().join("work");
        std::fs::create_dir(&folder)?;
        let chat = chats.create(&folder, Provider::Claude)?;
        Ok(Self { root, chats, chat })
    }

    fn folder(&self) -> std::path::PathBuf {
        self.root.path().join("work")
    }

    fn turn(&self, chat: Uuid, state: &str, steps: &[Step]) -> (u64, Uuid) {
        let session = Uuid::new_v4();
        let steps = serde_json::to_string(steps).unwrap();
        self.chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,prompt,state,created,steps) VALUES(?,?,'',?,?,?)",
                params![chat.to_string(), session.to_string(), state, now(), steps],
            )
            .unwrap();
        (self.chats.db.last_insert_rowid() as u64, session)
    }

    /// A bot with the saved task Build.
    fn builder(&self) -> io::Result<Uuid> {
        let role = Role {
            name: "Builder".into(),
            purpose: "Test".into(),
            watches: None,
            does: None,
            reports: None,
        };
        let bot = self
            .chats
            .register_bot(&self.folder(), Provider::Claude, role)?;
        self.chats.save_prompt(bot, "Build", "Build it")?;
        Ok(bot)
    }

    /// A worker's task, chat and session, reserved as a run does it, without an agent.
    fn worker(&self, bot: Uuid, run: Uuid) -> io::Result<(Uuid, Uuid, Uuid)> {
        let id = Uuid::new_v4();
        self.chats.runs(&self.folder())?.add_task(
            run,
            Plan {
                id,
                bot,
                saved: "Build".into(),
                parent: None,
                requires: vec![],
            },
        )?;
        let tx = self.chats.db.unchecked_transaction().map_err(db_err)?;
        let named = self.chats.bot(bot)?;
        let (chat, session, turn) = self.chats.reserve_task(&tx, &named, "Build", "Build it")?;
        tx.execute(
            "INSERT INTO run_workers(task,chat,turn,created) VALUES(?,?,?,?)",
            params![id.to_string(), chat.to_string(), turn, now()],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok((id, chat, session))
    }

    fn failed(&self) -> Vec<(String, String)> {
        let dock = self.chats.dock(self.chat).unwrap();
        let failed = dock.failed.into_iter();
        failed.map(|f| (f.call.1, f.reason)).collect()
    }
}

fn agent(id: &str, state: State, answer: &str, steps: Vec<Step>) -> Step {
    Step {
        id: Some(id.into()),
        ended_ms: (state != State::Working).then(now),
        agent: Some(Box::new(Subagent {
            name: format!("Look at {id}"),
            state,
            steps,
            answer: Text::of(answer),
            thread: Some(format!("task-{id}")),
            ..Subagent::default()
        })),
        ..Step::default()
    }
}

fn command(id: &str, state: State, exit: Option<i64>, why: Option<&str>) -> Step {
    Step {
        id: Some(id.into()),
        target: format!("serve {id}"),
        ended_ms: Some(now()),
        exit,
        background: Some(Background {
            state,
            task: format!("task-{id}"),
            why: why.map(str::to_owned),
        }),
        ..Step::default()
    }
}

fn pairs(of: &[(&str, &str)]) -> Vec<(String, String)> {
    let of = of.iter();
    of.map(|(id, said)| ((*id).into(), (*said).into()))
        .collect()
}

#[test]
fn what_failed_is_listed_until_it_is_cleared_and_the_turn_keeps_it() -> io::Result<()> {
    let f = Fixture::new()?;
    let mut refused = agent("refused", State::Failed, "Not allowed", vec![]);
    refused.agent.as_mut().unwrap().thread = None;
    let inner = agent("inner", State::Failed, "Out of room\nmore", vec![]);
    let mut plain = command("plain", State::Failed, Some(1), None);
    // A command the turn waited for failed as any tool can.
    (plain.background, plain.failed) = (None, true);
    let steps = [
        plain,
        refused,
        agent("outer", State::Completed, "Fine", vec![inner]),
        command("off", State::Stopped, None, None),
        command("web", State::Failed, Some(3), None),
    ];
    let (turn, session) = f.turn(f.chat, "completed", &steps);
    let mut found = f.chats.dock(f.chat)?.failed;
    found.sort_by_key(|failure| failure.background);
    let [first, second] = &found[..] else {
        panic!("{found:?}")
    };
    assert_eq!(
        (first.name.as_str(), first.reason.as_str(), &first.place),
        ("Look at inner", "Out of room", &vec![2, 0])
    );
    assert_eq!(
        (second.name.as_str(), second.reason.as_str(), &second.place),
        ("serve web", "Exit code 3", &vec![4])
    );
    assert_eq!((second.turn, second.background), (turn, true));

    // Another chat's failure is not cleared from here.
    let other = f.chats.create(&f.folder(), Provider::Claude)?;
    f.chats
        .clear_failures(other, std::slice::from_ref(&first.call))?;
    assert_eq!(f.failed().len(), 2);
    f.chats
        .clear_failures(f.chat, std::slice::from_ref(&first.call))?;
    assert_eq!(f.failed(), pairs(&[("web", "Exit code 3")]));
    // The same id in a later turn is another call, as Codex numbers them.
    f.turn(
        f.chat,
        "failed",
        &[agent("inner", State::Failed, "", vec![])],
    );
    f.chats.clear_failures(f.chat, &[(session, "web".into())])?;
    // Opened again, it stays so.
    let again = Store::at(&f.root.path().join("profile"))?.chats()?;
    assert_eq!(again.dock(f.chat)?.failed.len(), 1);
    assert_eq!(f.failed(), pairs(&[("inner", "Failed")]));
    let kept = f.chats.history(f.chat, None, 9)?;
    assert_eq!(kept[0].steps.len(), 5);
    Ok(())
}

#[test]
fn only_the_newest_failures_are_news_and_not_for_long() -> io::Result<()> {
    let f = Fixture::new()?;
    let steps: Vec<_> = (0..6u64)
        .map(|n| {
            let mut step = command(&n.to_string(), State::Failed, None, Some("Error: No"));
            step.ended_ms = Some(now() - n * 60 * 60 * 1000 - 1000);
            step
        })
        .collect();
    f.turn(f.chat, "completed", &steps);
    let ids = || -> Vec<String> { f.failed().into_iter().map(|(id, _)| id).collect() };
    assert_eq!(ids(), ["0", "1", "2", "3"]);
    assert_eq!(f.failed()[0].1, "Error: No");
    let session = f.chats.dock(f.chat)?.failed[0].call.0;
    f.chats.clear_failures(f.chat, &[(session, "1".into())])?;
    // The fourth hour is over for the one after.
    assert_eq!(ids(), ["0", "2", "3"]);
    Ok(())
}

#[test]
fn a_task_handed_to_another_bot_is_listed_while_its_worker_lives() -> io::Result<()> {
    let f = Fixture::new()?;
    let bot = |name: &str| {
        let role = Role {
            name: name.into(),
            purpose: "Test".into(),
            watches: None,
            does: None,
            reports: None,
        };
        f.chats.register_bot(&f.folder(), Provider::Claude, role)
    };
    let (sender, target) = (bot("Planner")?, bot("Builder")?);
    let parent = f.chats.open_bot_thread(sender, "home")?;
    let child = f.chats.open_bot_thread(target, "home")?;
    let (turn, _) = f.turn(child, "running", &[]);
    f.chats
        .db
        .execute(
            "INSERT INTO bot_handoffs(id,sender,target,grant_generation,parent,child,turn,saved)
             VALUES('h',?,?,'g',?,?,?,'Build')",
            params![
                sender.to_string(),
                target.to_string(),
                parent.to_string(),
                child.to_string(),
                turn
            ],
        )
        .unwrap();
    let handed = f.chats.dock(parent)?.handed;
    let [task] = &handed[..] else {
        panic!("{handed:?}")
    };
    assert_eq!(
        (task.bot, task.name.as_str(), task.chat, task.saved.as_str()),
        (target, "Builder", child, "Build")
    );
    // It is nobody else's, its own chat's neither.
    assert!(f.chats.dock(child)?.handed.is_empty() && f.chats.dock(f.chat)?.handed.is_empty());
    // No worker ever took it, as after a crash while Ruca was closed.
    f.chats
        .db
        .execute("UPDATE turns SET created=1", [])
        .unwrap();
    assert!(f.chats.dock(parent)?.handed.is_empty());
    // What the owner writes in that chat later is not the task.
    f.turn(child, "running", &[]);
    assert!(f.chats.dock(parent)?.handed.is_empty());
    Ok(())
}

#[test]
fn the_workers_of_a_run_are_listed_in_the_chat_that_created_it_and_nowhere_else() -> io::Result<()>
{
    let f = Fixture::new()?;
    let bot = f.builder()?;
    let runs = f.chats.runs(&f.folder())?;
    let (run, old) = (Uuid::new_v4(), Uuid::new_v4());
    runs.create_in(Some(f.chat), run, "Ship")?;
    runs.create(old, "Before this was kept")?;
    let other = f.chats.create(&f.folder(), Provider::Claude)?;
    // Repeated from another chat, a run keeps the chat it has.
    runs.create_in(Some(other), run, "Ship")?;
    runs.create_in(Some(other), old, "Before this was kept")?;
    let start = |run: Uuid| f.worker(bot, run);
    let set = |session: Uuid, state: &str, error: Option<&str>, finished: Option<u64>| {
        let values = params![state, error, finished, session.to_string()];
        let sql = "UPDATE turns SET state=?,error=?,finished=? WHERE session=?";
        f.chats.db.execute(sql, values).unwrap();
    };
    let listed = || f.chats.dock(f.chat).unwrap().workers;

    start(old)?;
    assert!(listed().is_empty());
    let (task, chat, session) = start(run)?;
    let [worker] = &listed()[..] else {
        panic!("{:?}", listed())
    };
    assert_eq!(
        (worker.task.bot, worker.task.name.as_str(), worker.task.chat),
        (bot, "Builder", chat)
    );
    assert!(worker.task.saved == "Build" && worker.queued && worker.failed.is_none());
    set(session, "running", None, None);
    assert!(!listed()[0].queued);
    for elsewhere in [other, chat] {
        assert!(f.chats.dock(elsewhere)?.workers.is_empty());
    }

    // What failed comes first, and stays when the run lets go of the worker.
    let (_, second, _) = start(run)?;
    set(session, "failed", Some("\nOut of room\nmore"), Some(now()));
    runs.worker_release(run, task)?;
    let rows = listed();
    let call = (session, task.to_string());
    assert_eq!(rows[0].call, call);
    assert_eq!(rows[0].failed.as_deref(), Some("Out of room\nmore"));
    assert_eq!((rows.len(), rows[1].task.chat), (2, second));
    f.chats.clear_failures(other, std::slice::from_ref(&call))?;
    assert_eq!(listed().len(), 2, "another chat cannot clear it");
    f.chats.clear_failures(f.chat, &[call])?;
    assert_eq!(listed().len(), 1);

    // Its worker died while Ruca was closed. One the user stopped is no failure.
    f.chats
        .db
        .execute(
            "UPDATE turns SET created=1 WHERE chat=?",
            [second.to_string()],
        )
        .unwrap();
    let rows = listed();
    assert_eq!(rows[0].failed.as_deref(), Some(WORKER_DIED));
    let (_, _, third) = start(run)?;
    set(
        third,
        "interrupted",
        Some("Session stopped by owner"),
        Some(now()),
    );
    let (_, _, done) = start(run)?;
    set(done, "completed", None, Some(now()));
    let (_, _, long_ago) = start(run)?;
    set(long_ago, "failed", None, Some(1));
    let (dropped, _, _) = start(run)?;
    runs.worker_abandon(run, dropped)?;
    assert_eq!(listed(), rows);
    for _ in 0..MOST {
        let (_, _, session) = start(run)?;
        set(session, "failed", None, Some(now()));
    }
    let rows = listed();
    assert!(rows.len() == MOST && rows.iter().all(|row| row.failed.is_some()));
    Ok(())
}

#[test]
fn only_the_named_worker_is_stopped_and_one_that_ended_keeps_its_result() -> io::Result<()> {
    let f = Fixture::new()?;
    let bot = f.builder()?;
    let runs = f.chats.runs(&f.folder())?;
    let run = Uuid::new_v4();
    runs.create_in(Some(f.chat), run, "Ship")?;
    let mut calls = vec![];
    for _ in 0..3 {
        let (task, _, session) = f.worker(bot, run)?;
        calls.push((session, task.to_string()));
    }
    let state = |call: &Call| {
        let worker = runs.worker(run, call.1.parse().unwrap()).unwrap();
        (worker.task.worker_state.unwrap(), worker.error)
    };
    let queued = ("queued".to_owned(), None);

    // Neither another chat nor another worker's session names it.
    let other = f.chats.create(&f.folder(), Provider::Claude)?;
    let mixed = (calls[1].0, calls[0].1.clone());
    assert!(!f.chats.stop_run_worker(other, &calls[0])?);
    assert!(!f.chats.stop_run_worker(f.chat, &mixed)?);
    assert_eq!(
        (state(&calls[0]), state(&calls[1])),
        (queued.clone(), queued.clone())
    );

    assert!(f.chats.stop_run_worker(f.chat, &calls[0])?);
    let said = "Worker stopped by owner before launch".to_owned();
    assert_eq!(state(&calls[0]), ("stopped".into(), Some(said)));
    assert!(!f.chats.stop_run_worker(f.chat, &calls[0])?);

    // It ended after the dock was read. The user had it kept open, which guards it from a stop.
    runs.worker_keep_open(calls[1].0, true)?;
    let sql = "UPDATE turns SET state='completed',answer='Built',finished=? WHERE session=?";
    let values = params![now(), calls[1].0.to_string()];
    f.chats.db.execute(sql, values).unwrap();
    assert!(!f.chats.stop_run_worker(f.chat, &calls[1])?);
    assert_eq!(state(&calls[1]), ("completed".into(), None));
    assert_eq!(
        runs.worker(run, calls[1].1.parse().unwrap())?.answer,
        "Built"
    );

    assert_eq!(state(&calls[2]), queued);
    assert_eq!(runs.show(run)?.state, "active");
    let left = f.chats.dock(f.chat)?.workers;
    assert!(left.len() == 1 && left[0].call == calls[2]);

    // Also once the folder it works in is gone.
    std::fs::remove_dir(f.folder())?;
    assert!(f.chats.stop_run_worker(f.chat, &calls[2])?);
    assert_eq!(state(&calls[2]).0, "stopped");
    Ok(())
}

#[test]
fn a_cut_off_turn_leaves_no_failures_behind() -> io::Result<()> {
    let f = Fixture::new()?;
    let mut steps = vec![
        agent("one", State::Working, "", vec![]),
        command("web", State::Working, None, None),
    ];
    f.turn(f.chat, "interrupted", &steps);
    assert!(f.failed().is_empty());
    subagents::ended(&mut steps, "interrupted");
    f.turn(f.chat, "interrupted", &steps);
    assert!(f.failed().is_empty());
    Ok(())
}
