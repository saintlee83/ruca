use super::*;
use crate::chat::{Chat, Provider, steps::Step};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use rusqlite::{Connection, params};
use std::{
    fs,
    io::{self, Write},
    path::Path,
    time::Instant,
};

type Window = Harness<'static, Chat>;

/// A chat whose turn runs, and what its worker writes.
struct Turn {
    db: Connection,
    session: Uuid,
    file: std::path::PathBuf,
    _owner: fs::File,
}

const BEGUN: &str = r#"ruca-live-1 a
{"All":{"kept":0,"after":0,"gap":"\n\n","glued":false,"messages":[],"thought":null,"printed":[]}}
"#;

impl Turn {
    fn tell(&self, line: &str) {
        let mut file = fs::File::options().append(true).open(&self.file).unwrap();
        file.write_all(format!("{line}\n").as_bytes()).unwrap();
    }

    fn says(&self, id: &str, more: &str) {
        self.tell(&serde_json::json!({ "Message": [id, more] }).to_string());
    }

    fn keeps(&self, gone: &str, after: usize) {
        let kept = serde_json::json!({"gone":[gone],"after":after,"glued":false});
        self.tell(&serde_json::json!({ "Kept": kept }).to_string());
    }

    fn set(&self, state: &str, answer: &str, steps: &[Step]) {
        let sql = "UPDATE turns SET state=?,answer=?,steps=?,finished=iif(?1='running',NULL,created) WHERE session=?";
        let steps = serde_json::to_string(steps).unwrap();
        let row = params![state, answer, steps, self.session.to_string()];
        self.db.execute(sql, row).unwrap();
    }
}

fn window(root: &Path) -> io::Result<(Window, Turn)> {
    let store = Store::at(&root.join("profile"))?;
    let id = store.chats()?.create(root, Provider::Claude)?;
    let sessions = root.join("profile/sessions");
    let db = Connection::open(sessions.join("chats.sqlite3")).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    // A folder as the program starts nothing. What is left looks as if its worker ran.
    assert!(store.start(root, &[], root).is_err());
    let session = store.list()?[0].id;
    let folder = sessions.join(session.to_string());
    let owner = fs::File::options()
        .write(true)
        .open(folder.join("owner.lock"))?;
    owner.lock()?;
    let its = Connection::open(folder.join("session.sqlite3")).unwrap();
    its.execute("UPDATE session SET state='running'", [])
        .unwrap();
    db.execute(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'go','running',4102444800000)",
        [id.to_string(), session.to_string()],
    )
    .unwrap();
    let file = folder.join("live");
    fs::write(&file, BEGUN)?;
    let mut chat = Chat::of(id);
    chat.providers = Some(vec![Provider::Claude]);
    let (cwd, mut width) = (root.to_owned(), "comfortable".to_owned());
    let mut h = Harness::builder()
        .with_size(egui::vec2(820., 600.))
        .build_ui_state(
            move |ui, chat: &mut Chat| chat.show(ui, &store, &cwd, &mut width, None),
            chat,
        );
    h.run_steps(4);
    let turn = Turn {
        db,
        session,
        file,
        _owner: owner,
    };
    Ok((h, turn))
}

/// All that is painted, in its order.
fn painted(h: &Window) -> String {
    let shapes = h.output().shapes.iter();
    let texts = shapes.filter_map(|shape| match &shape.shape {
        egui::Shape::Text(text) => Some(text.galley.text()),
        _ => None,
    });
    texts.collect::<Vec<_>>().join("|")
}

fn until(h: &mut Window, what: &str, ready: impl Fn(&Window) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !ready(h) {
        assert!(
            Instant::now() < end,
            "still waiting: {what}: {}",
            painted(h)
        );
        thread::sleep(Duration::from_millis(20));
        h.run_steps(2);
    }
}

fn count(h: &Window, words: &str) -> usize {
    painted(h).matches(words).count()
}

/// What a screen reader calls the last message.
fn told(h: &Window) -> String {
    let article = |node: &egui_kittest::kittest::AccessKitNode<'_>| {
        node.role() == egui::accesskit::Role::Article
    };
    let last = h.query_all_by(article).last().unwrap();
    last.accesskit_node().label().unwrap_or_default()
}

#[test]
fn what_is_said_after_a_tool_grows_below_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, turn) = window(root.path())?;
    turn.says("m1", "Before");
    until(&mut h, "the first words", |h| count(h, "Before") == 1);
    let ran = Step {
        action: "Ran".into(),
        target: "make".into(),
        after: Some(6),
        ..Step::default()
    };
    turn.set("running", "Before", &[ran]);
    turn.keeps("m1", 6);
    turn.says("m2", "Behind");
    until(&mut h, "the words after it", |h| count(h, "Behind") == 1);
    let all = painted(&h);
    let places = ["Working", "Before", "Ran make", "Behind"].map(|words| all.find(words));
    assert!(places.is_sorted() && places[0].is_some(), "{all}");
    Ok(())
}

#[test]
fn a_reply_grows_and_stands_there_once_when_it_is_whole() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, turn) = window(root.path())?;
    turn.says("m1", "Hello **wor");
    until(&mut h, "the first words", |h| count(h, "wor") == 1);
    assert_eq!(count(&h, "*"), 0);
    // It is only shown: for everyone else the turn has said nothing.
    assert_eq!(h.state().turns[0].answer, "");
    assert!(h.query_by_label("Reply to Claude").is_none());
    // Nor does the name of the message change with each word.
    assert!(!told(&h).contains("Hello"));
    turn.says("m1", "ld** again");
    until(&mut h, "more", |h| count(h, "again") == 1);
    assert_eq!(count(&h, "world"), 1);

    // The turn has it, and the window has not heard that it is not live any more.
    turn.set("running", "Hello **world** again", &[]);
    h.state_mut().updated = None;
    for _ in 0..5 {
        h.run_steps(1);
        assert_eq!((count(&h, "world"), count(&h, "again")), (1, 1));
    }
    turn.keeps("m1", 21);
    turn.says("m2", "Next");
    until(&mut h, "the next message", |h| count(h, "Next") == 1);
    assert_eq!((count(&h, "world"), count(&h, "again")), (1, 1));

    // It ends without a frame that shows less.
    turn.set("completed", "Hello **world** again\n\nNext", &[]);
    fs::remove_file(&turn.file)?;
    until(&mut h, "the end", |h| {
        assert_eq!((count(h, "again"), count(h, "Next")), (1, 1));
        h.query_by_label("Reply to Claude").is_some()
    });
    until(&mut h, "its thread to end", |h| {
        h.state().live.watches.is_empty()
    });
    assert!(h.state().live.shown.is_empty());
    Ok(())
}

#[test]
fn a_message_that_moves_into_its_turn_is_never_missing_nor_there_twice() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, turn) = window(root.path())?;
    h.set_size(egui::vec2(820., 1200.));
    turn.says("m0", "Word0.");
    until(&mut h, "the first", |h| count(h, "Word0.") == 1);
    let mut answer = String::from("Word0.");
    for next in 1..12 {
        // As the worker does it: first into the turn, then out of the file.
        turn.set("running", &answer, &[]);
        h.run_steps(1);
        turn.keeps(&format!("m{}", next - 1), answer.len());
        let word = format!("Word{next}.");
        turn.says(&format!("m{next}"), &word);
        answer = format!("{answer}\n\n{word}");
        until(&mut h, &word, |h| {
            for before in 0..next {
                assert_eq!(count(h, &format!("Word{before}.")), 1);
            }
            count(h, &word) == 1
        });
    }
    Ok(())
}

#[test]
fn a_message_stays_until_its_turn_could_be_read() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, turn) = window(root.path())?;
    turn.says("m1", "First.");
    until(&mut h, "the first", |h| count(h, "First.") == 1);
    turn.set("running", "First.", &[]);
    // The store cannot be read for a while.
    let rename = |sql| turn.db.execute(sql, []).unwrap();
    rename("ALTER TABLE turns RENAME TO away");
    turn.keeps("m1", 6);
    turn.says("m2", "Second.");
    let end = Instant::now() + Duration::from_secs(1);
    while Instant::now() < end {
        thread::sleep(Duration::from_millis(20));
        h.run_steps(1);
        assert_eq!(count(&h, "First."), 1);
    }
    assert!(h.state().error.is_some());
    rename("ALTER TABLE away RENAME TO turns");
    until(&mut h, "the second", |h| {
        assert_eq!(count(h, "First."), 1);
        count(h, "Second.") == 1
    });
    Ok(())
}

#[test]
fn a_turn_that_ends_before_its_message_was_seen_to_move_still_shows_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, turn) = window(root.path())?;
    turn.says("m1", "Only this.");
    until(&mut h, "the words", |h| count(h, "Only this.") == 1);
    turn.set("completed", "Only this.", &[]);
    fs::remove_file(&turn.file)?;
    until(&mut h, "the end", |h| {
        assert_eq!(count(h, "Only this."), 1);
        h.query_by_label("Reply to Claude").is_some()
    });
    Ok(())
}

#[test]
fn a_reply_that_broke_off_is_shown_as_one_and_answers_nothing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, turn) = window(root.path())?;
    turn.says("m1", "Half a sen");
    until(&mut h, "the words", |h| count(h, "Half a sen") == 1);
    // The worker wrote more before it died.
    turn.says("m1", "tence");
    turn.set("failed", "", &[]);
    until(&mut h, "the end", |h| count(h, "cut off") == 1);
    until(&mut h, "its last words", |h| {
        count(h, "Half a sentence") == 1
    });
    let fork = "Fork from this response";
    for action in ["Reply to Claude", fork] {
        assert!(h.query_by_label(action).is_none(), "{action}");
    }
    assert_eq!(h.state().turns[0].answer, "");
    // Opened again, as after a restart. A whole message before it can be answered.
    turn.set("interrupted", "Done.", &[]);
    turn.keeps("", 5);
    let (id, store) = (h.state().current, Store::at(&root.path().join("profile"))?);
    let (cwd, mut width) = (root.path().to_owned(), "comfortable".to_owned());
    let mut again = Harness::builder()
        .with_size(egui::vec2(820., 600.))
        .build_ui_state(
            move |ui, chat: &mut Chat| chat.show(ui, &store, &cwd, &mut width, None),
            Chat::of(id.unwrap()),
        );
    until(&mut again, "the words", |h| {
        count(h, "Half a sentence") == 1
    });
    assert_eq!((count(&again, "Done."), count(&again, "cut off")), (1, 1));
    again.get_by_label("Reply to Claude").click();
    again.run_steps(3);
    assert_eq!(
        again
            .state()
            .live
            .of(&again.state().turns[0])
            .map(|t| t.answer.len()),
        Some(22)
    );
    // The quote is what it did say.
    assert_eq!(count(&again, "Done."), 2);
    assert_eq!(count(&again, "Half a sentence"), 1);
    assert!(again.query_by_label_contains(": Done.").is_some());
    again.get_by_label(fork);
    // A screen reader hears all that can be seen.
    assert!(told(&again).ends_with(": Done. Half a sentence"));
    Ok(())
}

#[test]
fn words_that_broke_off_are_not_answered_with_those_before_a_tool() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, turn) = window(root.path())?;
    let ran = Step {
        action: "Ran".into(),
        target: "make".into(),
        after: Some(6),
        ..Step::default()
    };
    let steer = ruca_sessions::chat::steps::Steer {
        after: 6,
        ..Default::default()
    };
    let steered = Step {
        action: "Steered".into(),
        target: "One more".into(),
        steer: Some(steer),
        ..Step::default()
    };
    turn.keeps("", 6);
    turn.says("m2", "Behind it");
    for (step, shown) in [(ran, "Behind it"), (steered, "One more")] {
        turn.set("interrupted", "Before", &[step]);
        until(&mut h, "the end", |h| {
            count(h, shown) == 1 && count(h, "cut off") == 1
        });
        assert!(h.query_by_label("Reply to Claude").is_none(), "{shown}");
        // The turn has a whole message to go on from.
        h.get_by_label("Fork from this response");
    }
    Ok(())
}

#[test]
fn a_reply_that_broke_off_within_its_answer_is_told_as_cut_off() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, turn) = window(root.path())?;
    // Gemini and Copilot do not tell where a message ends.
    turn.says("reply", "Half a sen");
    until(&mut h, "the words", |h| count(h, "Half a sen") == 1);
    turn.set("failed", "Half a sen", &[]);
    until(&mut h, "the end", |h| {
        assert_eq!(count(h, "Half a sen"), 1);
        count(h, "cut off") == 1
    });
    // One that went on to say more is no such reply.
    turn.set("failed", "Half a sentence.", &[]);
    until(&mut h, "all of it", |h| count(h, "Half a sentence.") == 1);
    assert_eq!(count(&h, "cut off"), 0);
    Ok(())
}

#[test]
fn thinking_and_output_grow_where_they_stand_once_complete() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, turn) = window(root.path())?;
    let thought = Step {
        action: "Thought".into(),
        started_ms: Some(1),
        ..Step::default()
    };
    let ran = Step {
        action: "Ran".into(),
        target: "make".into(),
        id: Some("c1".into()),
        started_ms: Some(1),
        ..Step::default()
    };
    turn.set("running", "", &[ran.clone(), thought.clone()]);
    until(&mut h, "the steps", |h| count(h, "make") == 1);
    let think = |words: &str| serde_json::json!({"Thought":{"id":"thought","after":1,"started_ms":1,"words":words}});
    turn.tell(&think("Let me ").to_string());
    until(&mut h, "its heading", |h| {
        h.state().live.of(&h.state().turns[0]).is_some()
    });
    h.get_by_label("Thinking").click();
    h.run_steps(20);
    turn.tell(&think("see").to_string());
    until(&mut h, "its words", |h| count(h, "Let me see") == 1);

    let print = |text: &str| {
        turn.tell(&serde_json::json!({"Printed":{"id":"c1","text":text,"anew":false}}).to_string());
    };
    print("one\n");
    until(&mut h, "the output", |h| {
        h.query_by_label("Output").is_some()
    });
    h.get_by_label("Output").click();
    h.run_steps(20);
    let line = |n: usize| format!("line {n}.");
    let seen = |h: &Window, n| crate::chat::outputs::tests::seen(h, &line(n)).is_some();
    let lines = |from: usize, to: usize| (from..=to).map(|n| line(n) + "\n").collect::<String>();
    print(&lines(1, 100));
    until(&mut h, "its end", |h| seen(h, 100));
    print(&lines(101, 200));
    until(&mut h, "the end of more", |h| seen(h, 200));
    // Someone who reads stays where they are.
    h.get_by_label("Tool output").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Home);
    h.run_steps(3);
    assert!(seen(&h, 1));
    print(&lines(201, 300));
    until(&mut h, "more", |h| {
        let views = h.state().outputs_text();
        views.contains("line 300.")
    });
    assert!(seen(&h, 1) && !seen(&h, 300));

    let whole = [
        Step {
            output: Some("one\nline 1.\nall of it".into()),
            ended_ms: Some(2),
            ..ran
        },
        Step {
            detail: Some("Let me see.".into()),
            ended_ms: Some(2000),
            ..thought
        },
    ];
    turn.set("running", "", &whole);
    h.state_mut().updated = None;
    h.run_steps(3);
    assert_eq!((count(&h, "Let me see."), count(&h, "all of it")), (1, 1));
    assert!(h.query_by_label("Thought for 1s").is_some());
    Ok(())
}

#[test]
fn a_reader_is_left_alone_and_one_at_the_end_follows() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, turn) = window(root.path())?;
    let lines = |from: usize, to: usize| {
        let line = |n: usize| format!("Paragraph {n}.\n\n");
        (from..=to).map(line).collect::<String>()
    };
    let at = |h: &Window, n: usize| {
        let words = format!("Paragraph {n}.");
        crate::chat::outputs::tests::seen(h, &words).map(|rect| rect.top())
    };
    turn.says("m1", &lines(1, 60));
    until(&mut h, "its end", |h| at(h, 60).is_some());
    turn.says("m1", &lines(61, 90));
    until(&mut h, "the end of more", |h| at(h, 90).is_some());
    h.input_mut()
        .events
        .push(egui::Event::PointerMoved(egui::pos2(400., 200.)));
    for _ in 0..4 {
        h.input_mut().events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., 300.),
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(20);
    }
    let reads = (1..90).find(|n| at(&h, *n).is_some()).unwrap();
    let place = at(&h, reads);
    turn.says("m1", &lines(91, 120));
    until(&mut h, "more", |h| {
        let turn = &h.state().turns[0];
        let shown = h.state().live.of(turn);
        shown.is_some_and(|turn| turn.answer.contains("Paragraph 120."))
    });
    for _ in 0..5 {
        h.run_steps(1);
        assert_eq!(at(&h, reads), place);
    }
    Ok(())
}

#[test]
fn a_running_turn_says_that_the_disk_is_full_until_there_is_room() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, turn) = window(root.path())?;
    let free = |bytes| DISK.lock().unwrap().insert(turn.session, bytes);
    free(LITTLE_ROOM);
    turn.says("m1", "Hello");
    until(&mut h, "the first words", |h| count(h, "Hello") == 1);
    assert_eq!(count(&h, "The disk has only"), 0);
    free(3 << 20);
    until(&mut h, "the full disk", |h| {
        count(h, "The disk has only 3.0 MB left.") == 1
    });
    free(1 << 30);
    until(&mut h, "room", |h| count(h, "The disk has only") == 0);
    let store = Store::at(&root.path().join("profile"))?;
    let real = Reader::new(&store, turn.session).room();
    assert!(real.is_some_and(|free| free > 0));
    Ok(())
}
