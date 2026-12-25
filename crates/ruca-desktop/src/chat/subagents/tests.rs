use super::*;
use crate::chat::{
    Chat,
    edit_cards::tests::{PATCH, Window, click, drawn, edit, window},
};
use crate::toast;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_sessions::chat::{edits::Kind, subagents::Background};
use std::io;

fn text(text: &str) -> Text {
    Text {
        text: text.into(),
        cut: false,
    }
}

fn started(name: &str, state: State, steps: Vec<Step>, answer: &str) -> Step {
    Step {
        action: "Started agent".into(),
        target: name.into(),
        agent: Some(Box::new(Subagent {
            name: name.into(),
            role: "general-purpose".into(),
            prompt: text(&format!("Please: {name}")),
            state,
            calls: Some(steps.len()),
            steps,
            answer: text(answer),
            ..Subagent::default()
        })),
        ..Step::default()
    }
}

fn read(target: &str) -> Step {
    Step {
        action: "Read".into(),
        target: target.into(),
        ..Step::default()
    }
}

/// Draws frames without a new read, which would find that no worker has the turn. A press takes three
/// frames, which can be long on a busy machine, so the last read counts as one of later.
fn steady(h: &mut Harness<'static, Window>, frames: usize) {
    let later = std::time::Instant::now() + std::time::Duration::from_secs(3600);
    for _ in 0..frames {
        h.state_mut().chat.updated = Some(later);
        h.run_steps(1);
    }
}

fn folds(h: &Harness<'static, Window>) -> usize {
    let chat: &Chat = &h.state().chat;
    chat.subagents.open.len()
}

#[test]
fn a_row_says_how_a_subagent_stands_and_unfolds_what_it_did() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let inner = started(
        "Inner",
        State::Failed,
        vec![read("inner.rs")],
        "Out of room",
    );
    let steps = vec![
        read("main.rs"),
        started(
            "Outer",
            State::Completed,
            vec![read("outer.rs"), inner],
            "All sorted",
        ),
        started("Cut off", State::Working, vec![], ""),
    ];
    let mut h = window(root.path(), &[steps])?;
    click(&mut h, "Worked for 2s");
    click(&mut h, "Ran 2 subagents, 1 with status unavailable");
    assert!(drawn(
        &h,
        "Outer, General purpose · Completed · 2 tool calls"
    ));
    // The turn is over, so nothing in it still works.
    let cut = "Cut off, General purpose · Status unavailable · 0 tool calls";
    for hidden in ["Please: Outer", "outer.rs", "Inner", "Result", "All sorted"] {
        assert!(!drawn(&h, hidden), "{hidden}");
    }
    click(&mut h, "Outer, General purpose · Completed · 2 tool calls");
    for shown in [
        "Prompt",
        "Please: Outer",
        "outer.rs",
        "Result",
        "All sorted",
    ] {
        assert!(drawn(&h, shown), "{shown}");
    }
    // One of its own stands under it, folded.
    assert!(!drawn(&h, "inner.rs"));
    click(&mut h, "Inner, General purpose · Failed · 1 tool call");
    assert!(drawn(&h, "inner.rs") && drawn(&h, "Out of room"));
    click(&mut h, cut);
    assert!(drawn(&h, "Ended without a reply"));
    assert_eq!(folds(&h), 3);
    click(&mut h, "Outer, General purpose · Completed · 2 tool calls");
    assert!(!drawn(&h, "outer.rs") && !drawn(&h, "inner.rs"));
    Ok(())
}

#[test]
fn a_row_says_how_long_a_subagent_took_and_what_it_used() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut done = started("Done", State::Completed, vec![], "Fine");
    (done.started_ms, done.ended_ms) = (Some(1_000), Some(8_400));
    done.agent.as_mut().unwrap().tokens = Some(41_200);
    // The turn is over and nothing says when this one ended.
    let mut cut = started("Cut off", State::Working, vec![], "");
    cut.started_ms = Some(1_000);
    let mut h = window(root.path(), &[vec![done, cut]])?;
    click(&mut h, "Worked for 2s");
    // How long they took together is not known either.
    click(
        &mut h,
        "Ran 2 subagents, 1 with status unavailable · 41.2k tokens",
    );
    assert!(drawn(
        &h,
        "Done, General purpose · Completed · 7s · 0 tool calls · 41.2k tokens"
    ));
    assert!(drawn(
        &h,
        "Cut off, General purpose · Status unavailable · 0 tool calls"
    ));
    Ok(())
}

#[test]
fn what_was_left_out_or_never_told_is_said() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut busy = started("Busy", State::Completed, vec![read("a.rs")], "Fine");
    let agent = busy.agent.as_mut().unwrap();
    agent.prompt = Text {
        text: (1..=9).map(|n| format!("line {n}\n")).collect(),
        cut: true,
    };
    (agent.omitted, agent.answer.cut) = (true, true);
    agent.calls = Some(300);
    let mut codex = started("Silent", State::Completed, vec![], "Fine");
    codex.agent.as_mut().unwrap().calls = None;
    let mut h = window(root.path(), &[vec![busy, codex]])?;
    click(&mut h, "Worked for 2s");
    click(&mut h, "Ran 2 subagents, completed");
    click(&mut h, "Silent, General purpose · Completed");
    assert!(drawn(&h, "does not report what its subagents do"));
    click(&mut h, "Silent, General purpose · Completed");
    click(&mut h, "Busy, General purpose · Completed · 300 tool calls");
    assert!(drawn(&h, "Later steps are not shown."));
    assert!(drawn(&h, "The rest of the result was not kept."));
    assert!(drawn(&h, "line 3") && !drawn(&h, "line 4"));
    click(&mut h, "Show more");
    assert!(drawn(&h, "line 9") && drawn(&h, "The rest of the prompt was not kept."));
    Ok(())
}

#[test]
fn a_subagents_edits_count_in_the_turns_files() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let edited = || edit("a.rs", Kind::Edited, PATCH);
    let agent = started(
        "Fix",
        State::Completed,
        vec![read("b.rs"), edited()],
        "Fixed",
    );
    let mut h = window(root.path(), &[vec![edited(), agent]])?;
    // The one file, changed by both.
    assert!(drawn(&h, "+4") && drawn(&h, "-2"));
    click(&mut h, "Show diff: a.rs");
    assert_eq!(
        h.query_all_by(|n| n.label().as_deref() == Some("Copy diff"))
            .count(),
        2
    );
    Ok(())
}

#[test]
fn several_subagents_are_summed_up() {
    let timed = |state, start: Option<u64>, end: Option<u64>, used: Option<u64>| {
        let mut step = started("One", state, vec![], "");
        (step.started_ms, step.ended_ms) = (start, end);
        step.agent.as_mut().unwrap().tokens = used;
        step
    };
    let said = |steps: &[Step], live| {
        let (name, facts, state) = summary(steps, live, 20_000);
        (format!("{name}, {facts}"), state)
    };
    // Side by side counts once, and the time between two runs not at all.
    let done = |start, end, used| timed(State::Completed, Some(start), Some(end), used);
    let ended = [
        read("main.rs"),
        done(1_000, 5_000, Some(1_000)),
        done(2_000, 6_000, None),
        done(10_000, 12_000, Some(500)),
    ];
    assert_eq!(
        said(&ended, false),
        (
            "Ran 3 subagents, completed · 7s · 1.5k tokens".to_owned(),
            State::Completed
        )
    );
    let mut mixed = ended.to_vec();
    mixed.push(timed(State::Failed, Some(12_000), Some(13_000), None));
    mixed.push(timed(State::Stopped, Some(12_000), Some(13_000), None));
    assert_eq!(
        said(&mixed, false).0,
        "Ran 5 subagents, 1 failed · 8s · 1.5k tokens"
    );
    mixed.push(timed(State::Working, Some(15_000), None, None));
    assert_eq!(
        said(&mixed, true),
        (
            "Kicked off 6 subagents, 1 working +1 failed · 13s · 1.5k tokens".to_owned(),
            State::Working
        )
    );
    // One that ended at an unknown time leaves the whole time unknown.
    mixed.push(timed(State::Completed, Some(1), None, None));
    assert_eq!(
        said(&mixed, true).0,
        "Kicked off 7 subagents, 1 working +1 failed · 1.5k tokens"
    );
}

#[test]
fn what_a_subagent_said_reads_as_text_between_its_steps() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let said = Step {
        action: steps::MESSAGE.into(),
        detail: Some("Found **two** files".into()),
        ..Step::default()
    };
    let agent = started("Look", State::Completed, vec![said, read("a.rs")], "Done");
    let mut h = window(root.path(), &[vec![agent]])?;
    click(&mut h, "Worked for 2s");
    click(&mut h, "Look, General purpose · Completed · 2 tool calls");
    assert!(drawn(&h, "Found") && drawn(&h, "two") && !drawn(&h, "**"));
    assert!(!drawn(&h, "Thought"));
    Ok(())
}

#[test]
fn the_dock_counts_what_runs_and_leads_to_it_without_moving_the_composer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let inner = started("Inner", State::Working, vec![], "");
    let mut turn = vec![
        started("Done", State::Completed, vec![], "Fine"),
        started("Outer", State::Working, vec![inner], ""),
    ];
    turn.extend((0..80).map(|n| read(&format!("{n}.rs"))));
    let mut h = window(root.path(), &[turn.clone()])?;
    let field = |h: &Harness<'static, Window>| {
        h.get_by_role(egui::accesskit::Role::MultilineTextInput)
            .rect()
    };
    let composer = field(&h);
    assert!(!drawn(&h, "running"));
    let shown = &mut h.state_mut().chat.turns[0];
    (shown.state, shown.finished_ms, shown.steps) = ("running".into(), None, turn);
    steady(&mut h, 6);
    let chip = h.get_by_label("2 subagents running").rect();
    assert_eq!(field(&h), composer);
    assert!(chip.bottom() < composer.top());
    h.get_by_label("2 subagents running").click();
    steady(&mut h, 4);
    assert!(!drawn(&h, "Go to Done"));
    let hidden = "Inner, General purpose · Working · 0 tool calls";
    assert!(!drawn(&h, hidden));
    h.get_by_label("Go to Inner").click();
    steady(&mut h, 4);
    let row = h.get_by_label(hidden).rect();
    assert!(row.top() >= 0.0 && row.bottom() < chip.top(), "{row}");
    assert!(!drawn(&h, "Go to Inner"));
    assert_eq!(field(&h), composer);
    Ok(())
}

#[test]
fn a_running_subagent_is_stopped_from_its_row_and_from_the_dock() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let working = |id: &str| {
        let mut step = started(id, State::Working, vec![], "");
        step.id = Some(id.into());
        step.agent.as_mut().unwrap().thread = Some(format!("task-{id}"));
        step
    };
    let mut ended = started("Done", State::Completed, vec![], "Fine");
    ended.id = Some("Done".into());
    // Claude never gave its id, so nothing could name it.
    let nameless = started("Nameless", State::Working, vec![], "");
    let steps = vec![working("One"), working("Two"), ended, nameless];
    let mut h = window(root.path(), &[steps])?;
    let db =
        rusqlite::Connection::open(root.path().join("profile/sessions/chats.sqlite3")).unwrap();
    // Far in the future, so that the turn still counts as one whose worker is starting.
    db.execute_batch("UPDATE turns SET state='running',finished=NULL,created=4102444800000")
        .unwrap();
    let read = |h: &mut Harness<'static, Window>| {
        h.state_mut().chat.updated = None;
        h.run_steps(4);
    };
    let stop = |h: &Harness<'static, Window>, name: &str| {
        let label = format!("Stop {name}");
        let found: Vec<_> = h.query_all_by_label(&label).collect();
        found
            .iter()
            .map(|n| n.accesskit_node().is_disabled())
            .collect::<Vec<_>>()
    };
    read(&mut h);
    click(&mut h, "Kicked off 4 subagents, 3 working");
    // Sent from elsewhere, or its input is closed.
    assert!(stop(&h, "One").is_empty());
    db.execute_batch("INSERT INTO chat_steer_turns SELECT session,0 FROM turns")
        .unwrap();
    read(&mut h);
    assert_eq!(
        (stop(&h, "One"), stop(&h, "Two")),
        (vec![false], vec![false])
    );
    assert!(stop(&h, "Done").is_empty() && stop(&h, "Nameless").is_empty());

    let asked = || -> String {
        let sql = "SELECT coalesce(group_concat(call),'') FROM chat_subagent_stops";
        db.query_row(sql, [], |r| r.get(0)).unwrap()
    };
    click(&mut h, "Stop One");
    assert_eq!(asked(), "One");
    assert_eq!(
        (stop(&h, "One"), stop(&h, "Two")),
        (vec![true], vec![false])
    );
    assert!(drawn(&h, "One, General purpose · Stopping…"));
    assert_eq!(folds(&h), 0);

    click(&mut h, "3 subagents running");
    // Its row and the dock's.
    assert_eq!(
        (stop(&h, "One"), stop(&h, "Two")),
        (vec![true; 2], vec![false; 2])
    );
    let dock = h
        .query_all_by_label("Stop Two")
        .max_by(|a, b| a.rect().top().total_cmp(&b.rect().top()));
    dock.unwrap().click();
    h.run_steps(4);
    assert_eq!(asked(), "One,Two");
    assert_eq!(stop(&h, "Two"), [true, true]);

    db.execute_batch(
        "UPDATE chat_subagent_stops SET sent=1,refused='Claude did not stop it' WHERE call='One'",
    )
    .unwrap();
    read(&mut h);
    assert!(drawn(&h, "Claude did not stop it") && !drawn(&h, "One, General purpose · Stopping…"));
    assert_eq!(stop(&h, "One"), [false, false]);
    assert!(h.state().chat.error.is_none());
    Ok(())
}

fn command(id: &str, state: State) -> Step {
    Step {
        action: "Ran".into(),
        target: format!("serve {id}"),
        id: Some(id.into()),
        started_ms: Some(1_000),
        ended_ms: (state != State::Working).then_some(6_000),
        background: Some(Background {
            state,
            task: format!("task-{id}"),
            why: None,
        }),
        ..Step::default()
    }
}

#[test]
fn background_commands_stand_in_the_dock_and_all_can_be_stopped() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut agent = started("One", State::Working, vec![], "");
    agent.id = Some("One".into());
    agent.agent.as_mut().unwrap().thread = Some("task-One".into());
    let mut steps = vec![
        command("web", State::Working),
        command("old", State::Completed),
        agent,
        command("db", State::Working),
    ];
    steps.extend((0..80).map(|n| read(&format!("{n}.rs"))));
    let mut h = window(root.path(), &[steps])?;
    let db =
        rusqlite::Connection::open(root.path().join("profile/sessions/chats.sqlite3")).unwrap();
    // Far in the future, so that the turn still counts as one whose worker is starting.
    db.execute_batch(
        "UPDATE turns SET state='running',finished=NULL,created=4102444800000;
         INSERT INTO chat_steer_turns SELECT session,0 FROM turns",
    )
    .unwrap();
    let read = |h: &mut Harness<'static, Window>| {
        h.state_mut().chat.updated = None;
        h.run_steps(4);
    };
    let asked = || -> String {
        let sql = "SELECT coalesce(group_concat(call),'') FROM
                   (SELECT call FROM chat_subagent_stops ORDER BY call)";
        db.query_row(sql, [], |r| r.get(0)).unwrap()
    };
    read(&mut h);
    let chip = "1 subagent, 2 background commands running";
    click(&mut h, chip);
    let top = |h: &Harness<'static, Window>, label: &str| h.get_by_label(label).rect().top();
    // The commands come last, under their heading.
    assert!(top(&h, "Go to One") < top(&h, "Background commands"));
    assert!(top(&h, "Background commands") < top(&h, "Go to serve web"));
    assert!(top(&h, "Go to serve web") < top(&h, "Go to serve db"));
    assert!(!drawn(&h, "Go to serve old"));
    click(&mut h, "Stop serve web");
    assert_eq!(asked(), "web");
    click(&mut h, "Stop all");
    assert_eq!(asked(), "One,db,web");
    assert!(!drawn(&h, "Stop all"));
    db.execute_batch(
        "UPDATE chat_subagent_stops SET sent=1,refused='Claude did not stop it' WHERE call='db'",
    )
    .unwrap();
    read(&mut h);
    assert!(drawn(&h, "Claude did not stop it") && drawn(&h, "Stop all"));
    click(&mut h, "Go to serve web");
    steady(&mut h, 4);
    let row = h.get_by_label("serve web").rect();
    assert!(row.top() >= 0.0 && row.bottom() < top(&h, chip), "{row}");
    assert!(h.state().chat.error.is_none());
    Ok(())
}

#[test]
fn a_step_says_how_its_background_command_stands_and_an_old_one_reads_as_before() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let mut failed = command("bad", State::Failed);
    (failed.failed, failed.exit) = (true, Some(3));
    let old = Step {
        background: None,
        ..command("old", State::Completed)
    };
    let steps = vec![
        command("cut", State::Working),
        command("off", State::Stopped),
        failed,
        old,
    ];
    let mut h = window(root.path(), &[steps])?;
    click(&mut h, "Worked for 2s");
    // Read again after its turn, nothing tells how the first ended.
    for (state, count) in [
        ("Background command · status unavailable", 1),
        ("Background command · stopped", 1),
        ("Background command · failed", 1),
        ("Background command", 3),
        ("exit 3", 1),
        ("Ran", 4),
    ] {
        // Each label also holds a run of its text.
        let labels = h.query_all_by_role(egui::accesskit::Role::Label);
        let found = labels.filter(|n| n.value().is_some_and(|text| text.starts_with(state)));
        assert_eq!(found.count(), count, "{state}");
    }
    assert!(!drawn(&h, "running"));
    Ok(())
}

/// Reads the turns again, then waits for what the dock reads beside them. No read goes on after it, which
/// would move the rows while a test presses one.
fn reread(h: &mut Harness<'static, Window>, done: impl Fn(&Harness<'static, Window>) -> bool) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let reading = |h: &Harness<'static, Window>| h.state().chat.subagents.beside.reading();
    loop {
        if !reading(h) {
            h.state_mut().chat.updated = None;
        }
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(20));
        h.run_steps(2);
        if !reading(h) && done(h) {
            return;
        }
        assert!(
            std::time::Instant::now() < until,
            "the dock never showed it"
        );
    }
}

fn profile(root: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(root.join("profile/sessions/chats.sqlite3")).unwrap()
}

/// A subagent and two commands that failed just now.
fn failures() -> Vec<Step> {
    let mut agent = started("Look", State::Failed, vec![], "Out of room");
    (agent.id, agent.ended_ms) = (Some("Look".into()), Some(timing::now_ms()));
    agent.agent.as_mut().unwrap().thread = Some("task-Look".into());
    let mut steps = vec![agent];
    for (id, exit) in [("web", 3), ("db", 4)] {
        let mut step = command(id, State::Failed);
        (step.failed, step.exit) = (true, Some(exit));
        step.ended_ms = Some(timing::now_ms());
        steps.push(step);
    }
    steps
}

/// The turns of a test ended long ago.
fn lately(db: &rusqlite::Connection) {
    db.execute(
        "UPDATE turns SET finished=?",
        [timing::now_ms().cast_signed()],
    )
    .unwrap();
}

#[test]
fn a_failure_stays_in_the_dock_until_it_is_cleared() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut later: Vec<_> = (0..30).map(|_| vec![read("a.rs")]).collect();
    later.insert(0, failures());
    let mut h = window(root.path(), &later)?;
    let db = profile(root.path());
    lately(&db);
    reread(&mut h, |h| drawn(h, "3 failed"));
    click(&mut h, "3 failed");
    for row in [
        "Go to Look, failed: Out of room",
        "Go to serve web, failed: Exit code 3",
        "Background commands",
        "Clear failed",
    ] {
        assert!(drawn(&h, row), "{row}");
    }
    assert!(!drawn(&h, "Stop all"));
    click(&mut h, "Clear serve db");
    // From the press on, before it is saved.
    assert!(!drawn(&h, "serve db") && drawn(&h, "2 failed"));
    let cleared = || -> u64 {
        db.query_row("SELECT count(*) FROM chat_dock_cleared", [], |r| r.get(0))
            .unwrap()
    };
    reread(&mut h, |_| cleared() == 1);

    // Its turn is on an earlier page, and its steps are folded.
    assert!(!h.state().chat.turns.iter().any(|t| t.steps.len() == 3));
    click(&mut h, "Go to serve web, failed: Exit code 3");
    steady(&mut h, 4);
    let row = h.get_by_label("serve web").rect();
    assert!(row.top() >= 0.0 && row.bottom() < 900.0, "{row}");

    click(&mut h, "2 failed");
    click(&mut h, "Clear failed");
    assert!(!drawn(&h, "2 failed") && !drawn(&h, "1 failed"));
    reread(&mut h, |_| cleared() == 3);
    // The transcript keeps all of it.
    assert!(drawn(&h, "Look, General purpose · Failed") && drawn(&h, "serve db"));
    assert!(h.state().chat.error.is_none());
    Ok(())
}

#[test]
fn the_chip_is_in_its_place_from_its_first_frame() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), &[failures()])?;
    lately(&profile(root.path()));
    h.state_mut().chat.updated = None;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !drawn(&h, "3 failed") {
        assert!(std::time::Instant::now() < until, "no chip");
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.step();
    }
    let first = h.get_by_label("3 failed").rect();
    h.step();
    assert_eq!(h.get_by_label("3 failed").rect(), first);
    Ok(())
}

#[test]
fn a_failure_that_could_not_be_cleared_comes_back_with_the_reason() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), &[failures()])?;
    let db = profile(root.path());
    lately(&db);
    reread(&mut h, |h| drawn(h, "3 failed"));
    db.execute_batch(
        "CREATE TRIGGER refuse BEFORE INSERT ON chat_dock_cleared
         BEGIN SELECT RAISE(ABORT,'no room'); END;",
    )
    .unwrap();
    click(&mut h, "3 failed");
    click(&mut h, "Clear failed");
    reread(&mut h, |h| h.state().chat.error.is_some());
    let error = h.state().chat.error.clone().unwrap();
    assert!(error.contains("Try again") && error.contains("no room"));
    assert!(drawn(&h, "3 failed"));
    Ok(())
}

#[test]
fn a_task_in_another_chat_is_counted_apart_and_leads_there() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), &[failures()])?;
    let db = profile(root.path());
    lately(&db);
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let bot = |name: &str| {
        let role = ruca_sessions::chat::bots::Role {
            name: name.into(),
            purpose: "Test".into(),
            watches: None,
            does: None,
            reports: None,
        };
        chats.register_bot(root.path(), ruca_sessions::chat::Provider::Claude, role)
    };
    let (sender, target) = (bot("Planner")?, bot("Builder")?);
    let child = chats.open_bot_thread(target, "home")?;
    // Far in the future, so that the turn still counts as one whose worker is starting.
    db.execute(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'','running',4102444800000)",
        [child.to_string(), Uuid::new_v4().to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO bot_handoffs(id,sender,target,grant_generation,parent,child,turn,saved)
         SELECT 'h',?,?,'g',(SELECT chat FROM turns WHERE number=1),chat,number,'Build it'
         FROM turns WHERE state='running'",
        [sender.to_string(), target.to_string()],
    )
    .unwrap();
    let chip = "3 failed, 1 task running in other chats";
    reread(&mut h, |h| drawn(h, chip));
    click(&mut h, chip);
    assert!(drawn(&h, "Other chats") && !drawn(&h, "Stop Builder"));
    click(&mut h, "Open the chat of Builder · Build it, running");
    let open = h.state_mut().chat.take_bot_card();
    let title = "Build it".to_owned();
    assert_eq!(
        open,
        Some(Target::Chat {
            bot: target,
            chat: child,
            title
        })
    );
    db.execute_batch("UPDATE turns SET state='completed',finished=1 WHERE state='running'")
        .unwrap();
    reread(&mut h, |h| !drawn(h, chip));
    assert!(drawn(&h, "3 failed"));
    Ok(())
}

/// The bot of a run that the shown chat created, and the chat and session of each worker, which
/// have no agent.
fn run_workers(
    h: &Harness<'static, Window>,
    root: &Path,
    states: &[(&str, &str)],
) -> io::Result<(Uuid, Vec<(Uuid, Uuid)>)> {
    let db = profile(root);
    let chats = Store::at(&root.join("profile"))?.chats()?;
    let role = ruca_sessions::chat::bots::Role {
        name: "Builder".into(),
        purpose: "Test".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let bot = chats.register_bot(root, ruca_sessions::chat::Provider::Claude, role)?;
    let coordinator = h.state().chat.current;
    let run = Uuid::new_v4();
    let runs = chats.runs(root)?;
    runs.create_in(coordinator, run, "Ship")?;
    // Both still count as ones whose worker is starting.
    let far = 4_102_444_800_000;
    let soon = timing::now_ms().cast_signed() + 11_000;
    let mut workers = vec![];
    for (saved, state) in states {
        chats.save_prompt(bot, saved, "Do it")?;
        let (task, session) = (Uuid::new_v4(), Uuid::new_v4());
        runs.add_task(
            run,
            ruca_sessions::chat::runs::Plan {
                id: task,
                bot,
                saved: (*saved).into(),
                parent: None,
                requires: vec![],
            },
        )?;
        let chat = chats.open_bot_thread(bot, saved)?;
        let ids = [chat, bot, session, task].map(|id| id.to_string());
        db.execute(
            "INSERT INTO bot_work(chat,bot,title,created) VALUES(?,?,'',1)",
            [&ids[0], &ids[1]],
        )
        .unwrap();
        let created = if *state == "queued" { soon } else { far };
        db.execute(
            "INSERT INTO turns(chat,session,prompt,state,created,error)
             SELECT ?1,?2,prompt,?3,?5,iif(?3='failed','Out of room'||char(10)||'more',NULL)
             FROM run_tasks WHERE id=?4",
            rusqlite::params![ids[0], ids[2], state, ids[3], created],
        )
        .unwrap();
        db.execute(
            "INSERT INTO run_workers(task,chat,turn,created)
             SELECT ?,chat,number,4102444800000 FROM turns WHERE session=?",
            [&ids[3], &ids[2]],
        )
        .unwrap();
        workers.push((chat, session));
    }
    Ok((bot, workers))
}

#[test]
fn the_workers_of_a_chat_s_run_stand_first_and_lead_to_their_chats() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let steps = vec![
        started("Look", State::Working, vec![], ""),
        command("web", State::Working),
    ];
    let mut h = window(root.path(), &[steps])?;
    let db = profile(root.path());
    // Far in the future, so that the turns still count as ones whose worker is starting.
    db.execute_batch("UPDATE turns SET state='running',finished=NULL,created=4102444800000")
        .unwrap();
    let states = [
        ("Build", "running"),
        ("Check", "queued"),
        ("Test", "failed"),
    ];
    let (bot, workers) = run_workers(&h, root.path(), &states)?;
    // One that waits for its worker counts for a few seconds only.
    let waits = || {
        let sql = "UPDATE turns SET created=? WHERE state='queued'";
        db.execute(sql, [timing::now_ms().cast_signed()]).unwrap();
    };
    waits();
    let chip = "1 failed, 2 workers, 1 subagent, 1 background command running";
    reread(&mut h, |h| {
        waits();
        drawn(h, chip)
    });
    click(&mut h, chip);
    let failed = "Open the chat of Builder · Test, failed: Out of room";
    let running = "Open the chat of Builder · Build, running";
    let top = |h: &Harness<'static, Window>, label: &str| h.get_by_label(label).rect().top();
    assert!(top(&h, failed) < top(&h, running));
    assert!(top(&h, running) < top(&h, "Go to Look"));
    assert!(drawn(&h, "Open the chat of Builder · Check, running"));
    assert!(!drawn(&h, "Other chats") && !drawn(&h, "Stop Builder · Test"));
    for row in ["Build", "Check"] {
        h.get_by_role_and_label(
            egui::accesskit::Role::Button,
            &format!("Stop Builder · {row}"),
        );
    }
    click(&mut h, running);
    let title = "Build".to_owned();
    let (chat, _) = workers[0];
    let open = h.state_mut().chat.take_bot_card();
    assert_eq!(open, Some(Target::Chat { bot, chat, title }));

    click(&mut h, chip);
    click(&mut h, "Clear Builder · Test");
    let left = "2 workers, 1 subagent, 1 background command running";
    assert!(drawn(&h, left));
    let cleared = || -> u64 {
        db.query_row("SELECT count(*) FROM chat_dock_cleared", [], |r| r.get(0))
            .unwrap()
    };
    reread(&mut h, |_| {
        waits();
        cleared() == 1
    });
    assert!(drawn(&h, left) && h.state().chat.error.is_none());
    Ok(())
}

#[test]
fn the_other_rows_stay_in_place_when_one_leaves() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), &[vec![]])?;
    let db = profile(root.path());
    let states = [("One", "queued"), ("Two", "queued")];
    let (_, workers) = run_workers(&h, root.path(), &states)?;
    // One that waits for its worker counts for a few seconds only.
    let waits = || {
        let sql = "UPDATE turns SET created=? WHERE state='queued'";
        db.execute(sql, [timing::now_ms().cast_signed()]).unwrap();
    };
    reread(&mut h, |h| {
        waits();
        drawn(h, "2 workers running")
    });
    click(&mut h, "2 workers running");
    steady(&mut h, 2);
    let end = "UPDATE turns SET state='completed',finished=1 WHERE session=?";
    db.execute(end, [workers[1].1.to_string()]).unwrap();
    h.state_mut().chat.updated = None;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !drawn(&h, "1 worker running") {
        assert!(std::time::Instant::now() < until, "the row never left");
        waits();
        h.run_steps(1);
    }
    let place = |h: &Harness<'static, Window>| h.get_by_label("Stop Builder · One").rect();
    let first = place(&h);
    steady(&mut h, 2);
    assert_eq!(first, place(&h));
    Ok(())
}

#[test]
fn a_worker_is_stopped_from_its_row_and_the_others_are_not() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), &[vec![]])?;
    let db = profile(root.path());
    let states = ["One", "Two", "Three", "Four"].map(|saved| (saved, "queued"));
    let (_, workers) = run_workers(&h, root.path(), &states)?;
    let state = |worker: usize| -> String {
        let (_, session) = workers[worker];
        let sql = "SELECT state FROM turns WHERE session=?";
        db.query_row(sql, [session.to_string()], |r| r.get(0))
            .unwrap()
    };
    // One that waits for its worker counts for a few seconds only.
    let waits = || {
        let sql = "UPDATE turns SET created=? WHERE state='queued'";
        db.execute(sql, [timing::now_ms().cast_signed()]).unwrap();
    };
    reread(&mut h, |h| {
        waits();
        drawn(h, "4 workers running")
    });
    click(&mut h, "4 workers running");

    // The newest stands first. When the one above ends, the focus stays on this one's Stop.
    h.get_by_label("Stop Builder · Three").focus();
    h.run_steps(2);
    let end = "UPDATE turns SET state='completed',finished=1 WHERE session=?";
    db.execute(end, [workers[3].1.to_string()]).unwrap();
    reread(&mut h, |h| {
        waits();
        drawn(h, "3 workers running")
    });
    h.key_press(egui::Key::Enter);
    steady(&mut h, 2);
    reread(&mut h, |h| {
        waits();
        drawn(h, "2 workers running")
    });
    let now = [0, 1, 2, 3].map(state);
    assert_eq!(now, ["queued", "queued", "canceled", "completed"]);
    assert!(!toast::showing(&h.ctx, dock::OVER));

    // This one ends by itself after the list was read.
    db.execute(end, [workers[1].1.to_string()]).unwrap();
    waits();
    h.get_by_label("Stop Builder · Two").click();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !toast::showing(&h.ctx, dock::OVER) {
        assert!(
            std::time::Instant::now() < until,
            "nothing said it was over"
        );
        steady(&mut h, 1);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    steady(&mut h, 2);
    assert_eq!([0, 1].map(state), ["queued", "completed"]);
    assert!(!drawn(&h, "Builder · Two") && drawn(&h, "Stop Builder · One"));
    assert!(h.state().chat.error.is_none());
    Ok(())
}

#[test]
fn a_worker_that_could_not_be_stopped_says_why_and_a_failed_one_s_error_is_copied() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), &[vec![]])?;
    // Nothing of the running one's process is left to stop.
    let states = [("Build", "running"), ("Test", "failed")];
    run_workers(&h, root.path(), &states)?;
    let chip = "1 failed, 1 worker running";
    reread(&mut h, |h| drawn(h, chip));
    click(&mut h, chip);
    h.get_by_label("Stop Builder · Build").click();
    h.run_steps(1);
    reread(&mut h, |h| drawn(h, "It could not be stopped. Try again."));
    let stop = h.get_by_label("Stop Builder · Build");
    assert!(!stop.accesskit_node().is_disabled());

    // Another read finds that nothing runs, which moves the rows.
    steady(&mut h, 2);
    h.get_by_label("Copy the error of Builder · Test").click();
    let copied = (0..4).any(|_| {
        steady(&mut h, 1);
        let whole = egui::OutputCommand::CopyText("Out of room\nmore".into());
        h.output().platform_output.commands.contains(&whole)
    });
    assert!(copied);
    Ok(())
}
