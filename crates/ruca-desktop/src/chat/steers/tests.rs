use super::*;
use crate::chat::{Chat, Provider, Workspace, behavior::Behavior, steps};
use egui::{Key, Modifiers};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_sessions::{Uuid, chat::steps::Steer};
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

type Window = Harness<'static, Chat>;

fn steered(target: &str, after: usize) -> Step {
    Step {
        action: steps::STEERED.into(),
        target: target.into(),
        id: Some(Uuid::new_v4().to_string()),
        steer: Some(Steer {
            images: vec![],
            after,
        }),
        ..Step::default()
    }
}

fn ran(target: &str) -> Step {
    Step {
        action: "Ran".into(),
        target: target.into(),
        ..Step::default()
    }
}

struct Fixture {
    sessions: Store,
    id: Uuid,
    session: Uuid,
    db: rusqlite::Connection,
}

impl Fixture {
    /// A chat whose turn runs and takes messages.
    fn new(root: &Path, provider: Provider) -> io::Result<Self> {
        let path = root.join("profile");
        let sessions = Store::at(&path)?;
        let id = sessions.chats()?.create(root, provider)?;
        let db = rusqlite::Connection::open(path.join("sessions/chats.sqlite3")).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        let session = Uuid::new_v4();
        db.execute(
            "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'running','Do it',?)",
            rusqlite::params![id.to_string(), session.to_string(), 4_102_444_800_000_u64],
        )
        .unwrap();
        if provider == Provider::Claude {
            db.execute(
                "INSERT INTO chat_steer_turns VALUES(?,0)",
                [session.to_string()],
            )
            .unwrap();
        }
        Ok(Self {
            sessions,
            id,
            session,
            db,
        })
    }

    fn turn(&self, state: &str, steps: &[Step], answer: &str) {
        self.db
            .execute(
                "UPDATE turns SET state=?,steps=?,answer=?,finished=created WHERE session=?",
                rusqlite::params![
                    state,
                    serde_json::to_string(steps).unwrap(),
                    answer,
                    self.session.to_string()
                ],
            )
            .unwrap();
    }

    fn window(&self, root: &Path, provider: Provider, behavior: Behavior) -> Window {
        let mut chat = Chat::of(self.id);
        chat.providers = Some(vec![provider]);
        let (sessions, cwd) = (self.sessions.clone(), root.to_owned());
        let mut h = Harness::builder()
            .with_size(egui::vec2(900., 860.))
            .build_ui_state(
                move |ui, chat: &mut Chat| {
                    let workspace = Workspace {
                        active: true,
                        cwd: &cwd,
                        files: None,
                        pictures: None,
                        peers: &[],
                        drafts: None,
                        changed_files: true,
                        behavior,
                    };
                    let (mut width, mut look) = ("comfortable".to_owned(), Default::default());
                    chat.show_styled(ui, &sessions, workspace, &mut width, &mut look, None);
                },
                chat,
            );
        h.run_steps(4);
        h
    }

    fn queue(&self) -> Vec<String> {
        let queue = self.sessions.chats().unwrap().queue_list(self.id).unwrap();
        queue.into_iter().map(|row| row.prompt).collect()
    }

    fn steers(&self) -> Vec<String> {
        let steers = self.sessions.chats().unwrap().steers(self.id).unwrap();
        steers.into_iter().map(|row| row.prompt).collect()
    }
}

fn until(h: &mut Window, what: &str, ready: impl Fn(&Window) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !ready(h) {
        assert!(Instant::now() < end, "still waiting: {what}");
        std::thread::sleep(Duration::from_millis(20));
        h.step();
    }
}

fn says(h: &Window, text: &str) -> bool {
    h.query_all_by_value(text).next().is_some()
}

fn send(h: &mut Window, text: &str, modifiers: Modifiers) {
    h.state_mut().prompt = text.into();
    h.state_mut().focus_composer = true;
    h.run_steps(3);
    h.key_press_modifiers(modifiers, Key::Enter);
    h.run_steps(3);
}

#[test]
fn a_message_stands_between_the_steps_and_words_around_it() {
    let answer = "한글.\n\nThen more.";
    let steps = [ran("a"), steered("one", 0), ran("b"), steered("two", 7)];
    let seen: Vec<_> = pieces(&steps, answer)
        .into_iter()
        .map(|p| (p.steps, p.answer, p.steer.map(|s| s.target.as_str())))
        .collect();
    assert_eq!(
        seen,
        [
            (0..1, "", Some("one")),
            (2..3, "한글.", Some("two")),
            (4..4, "Then more.", None)
        ]
    );
    // Without a message the answer is drawn as it is, and a wrong place loses nothing.
    assert_eq!(pieces(&steps[..1], "\n a").last().unwrap().answer, "\n a");
    for after in [1, 900] {
        let steps = [steered("x", after)];
        let all: String = pieces(&steps, answer).iter().map(|p| p.answer).collect();
        assert_eq!(all, answer);
    }
}

#[test]
fn the_chord_steers_and_enter_queues_until_the_setting_turns_them_round() -> io::Result<()> {
    for queue_follow_ups in [true, false] {
        let root = tempfile::tempdir()?;
        let f = Fixture::new(root.path(), Provider::Claude)?;
        let behavior = Behavior {
            queue_follow_ups,
            ..Default::default()
        };
        let mut h = f.window(root.path(), Provider::Claude, behavior);
        send(&mut h, "by enter", Modifiers::NONE);
        send(&mut h, "by chord", Modifiers::COMMAND);
        let (queued, steered) = if queue_follow_ups {
            ("by enter", "by chord")
        } else {
            ("by chord", "by enter")
        };
        assert_eq!(
            (f.queue(), f.steers()),
            (vec![queued.into()], vec![steered.into()])
        );
        assert!(h.state().composer().is_empty());
        until(&mut h, "waiting", |h| says(h, "Waiting to be read"));
        // An empty composer sends the first queued message, once.
        send(&mut h, "", Modifiers::COMMAND);
        send(&mut h, "", Modifiers::COMMAND);
        assert!(f.queue().is_empty());
        assert_eq!(f.steers(), [steered, queued]);
        // What Claude does not take in a turn waits, and the user reads why.
        let mods = if queue_follow_ups {
            Modifiers::COMMAND
        } else {
            Modifiers::NONE
        };
        send(&mut h, "/context", mods);
        assert_eq!((f.queue(), f.steers().len()), (vec!["/context".into()], 2));
        until(&mut h, "the button", |h| {
            h.query_by_label("Steer").is_some()
        });
        assert!(h.get_by_label("Steer").accesskit_node().is_disabled());
        assert!(h.state().error.is_none());
    }
    Ok(())
}

#[test]
fn a_held_chord_does_not_steer_what_it_has_just_queued() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path(), Provider::Claude)?;
    let behavior = Behavior {
        queue_follow_ups: false,
        ..Default::default()
    };
    let mut h = f.window(root.path(), Provider::Claude, behavior);
    h.state_mut().prompt = "for later".into();
    h.state_mut().focus_composer = true;
    h.run_steps(3);
    for _ in 0..3 {
        // egui tells a press that repeats by the release that is missing.
        h.input_mut().events.push(egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        });
        h.run_steps(3);
    }
    assert_eq!((f.queue(), f.steers().len()), (vec!["for later".into()], 0));
    Ok(())
}

#[test]
fn the_queue_card_steers_its_message_and_a_second_window_changes_nothing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path(), Provider::Claude)?;
    for text in ["first", "second"] {
        f.sessions.chats()?.queue_add(f.id, text.into())?;
    }
    let mut one = f.window(root.path(), Provider::Claude, Behavior::default());
    let mut two = f.window(root.path(), Provider::Claude, Behavior::default());
    for h in [&mut one, &mut two] {
        // The second window still shows the message as queued.
        h.get_all_by_label("Steer").last().unwrap().click();
        h.run_steps(3);
        assert_eq!(
            (f.queue(), f.steers()),
            (vec!["first".into()], vec!["second".into()])
        );
        assert!(h.state().error.is_none(), "{:?}", h.state().error);
    }
    Ok(())
}

#[test]
fn a_turn_that_takes_no_messages_offers_no_steer() -> io::Result<()> {
    for provider in [Provider::Codex, Provider::Claude] {
        let root = tempfile::tempdir()?;
        let f = Fixture::new(root.path(), provider)?;
        let rows = if provider == Provider::Claude {
            // Sent from elsewhere, or its input is closed.
            "DELETE FROM chat_steer_turns"
        } else {
            // Over `exec`, though it was to ask the user.
            "INSERT INTO chat_ask_turns SELECT session FROM turns"
        };
        f.db.execute_batch(rows).unwrap();
        let mut h = f.window(root.path(), provider, Behavior::default());
        send(&mut h, "hello", Modifiers::COMMAND);
        send(&mut h, "", Modifiers::COMMAND);
        until(&mut h, "the queue", |h| {
            h.query_by_label("Edit message").is_some()
        });
        assert!(h.query_by_label("Steer").is_none());
        assert_eq!(f.queue(), ["hello"]);
        assert!(f.steers().is_empty());
    }
    Ok(())
}

#[test]
fn a_codex_turn_that_takes_messages_offers_steer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path(), Provider::Codex)?;
    f.db.execute_batch("INSERT INTO chat_steer_turns SELECT session,0 FROM turns")
        .unwrap();
    f.sessions
        .chats()?
        .queue_add(f.id, "from the card".into())?;
    let mut h = f.window(root.path(), Provider::Codex, Behavior::default());
    h.get_by_label("Steer").click();
    h.run_steps(3);
    send(&mut h, "/src by chord", Modifiers::COMMAND);
    assert!(f.queue().is_empty());
    assert_eq!(f.steers(), ["from the card", "/src by chord"]);
    assert!(h.state().error.is_none(), "{:?}", h.state().error);
    Ok(())
}

#[test]
fn a_steered_message_is_seen_found_and_copied_after_the_turn() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path(), Provider::Claude)?;
    let mut lost = steered("lost zebra", 15);
    lost.failed = true;
    f.turn(
        "completed",
        &[ran("make"), steered("a zebra", 0), steered("more", 7), lost],
        "First.\n\nZebra.",
    );
    let mut h = f.window(root.path(), Provider::Claude, Behavior::default());
    until(&mut h, "the turn", |h| says(h, "a zebra"));
    // The steps are folded, the messages are not.
    assert!(h.query_by_label("make").is_none() && !says(&h, "make"));
    let top = |h: &Window, text: &str| h.query_all_by_value(text).next().unwrap().rect().top();
    let order = ["Do it", "a zebra", "First.", "more", "Zebra.", "lost zebra"];
    let tops: Vec<_> = order.iter().map(|text| top(&h, text)).collect();
    assert!(tops.is_sorted(), "{tops:?}");
    assert!(h.query_all_by_value("Waiting to be read").next().is_none());
    let unknown = "The turn ended before Ruca could tell whether the agent read this. Send it again if you still need it.";
    assert!(says(&h, unknown));

    let at = h
        .query_all_by_value("a zebra")
        .next()
        .unwrap()
        .rect()
        .center();
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.step();
    }
    h.run_steps(2);
    h.get_by_label("Copy message").click();
    h.step();
    let copied =
        h.output().platform_output.commands.iter().any(
            |command| matches!(command, egui::OutputCommand::CopyText(text) if text == "a zebra"),
        );
    assert!(copied);

    h.state_mut().open_find();
    h.run_steps(2);
    h.input_mut().events.push(egui::Event::Text("zebra".into()));
    until(&mut h, "the matches", |h| says(h, "1/3"));
    Ok(())
}

#[test]
fn the_reply_after_a_steered_message_is_copied_and_quoted_alone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path(), Provider::Claude)?;
    f.turn("completed", &[steered("one more", 5)], "first\n\ndone");
    let mut h = f.window(root.path(), Provider::Claude, Behavior::default());
    until(&mut h, "the turn", |h| says(h, "done"));
    h.get_by_label("Copy message").click();
    h.step();
    let copied = &h.output().platform_output.commands;
    assert!(
        copied.iter().any(
            |command| matches!(command, egui::OutputCommand::CopyText(text) if text == "done")
        ),
        "{copied:?}"
    );
    h.get_by_label("Reply to Claude").click();
    h.run_steps(3);
    let chat = h.state();
    let sent = chat.replies.compose(chat.current, "Why?", false).0;
    assert!(sent.contains("> done") && !sent.contains("first"), "{sent}");
    Ok(())
}
