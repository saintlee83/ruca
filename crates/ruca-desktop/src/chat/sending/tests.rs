use crate::chat::{Chat, Job, Pending, Provider, queue::Action};
use eframe::egui::{self, Key, Modifiers};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::{Store, TerminalChat, Uuid, chat::queued::Queued};
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

/// A time to come: nothing takes what was made then for a leftover.
const FAR: u64 = 4_102_444_800_000;

type Window = Harness<'static, Chat>;

fn open(root: &Path) -> io::Result<(Store, rusqlite::Connection)> {
    let sessions = Store::at(&root.join("profile"))?;
    sessions.chats()?;
    let db = rusqlite::Connection::open(root.join("profile/sessions/chats.sqlite3")).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    Ok((sessions, db))
}

fn window(sessions: &Store, root: &Path, mut chat: Chat) -> Window {
    chat.providers = Some(vec![Provider::Codex]);
    let (sessions, cwd) = (sessions.clone(), root.to_owned());
    let mut width = "comfortable".to_owned();
    let mut h = Harness::builder()
        .with_size(egui::vec2(900., 700.))
        .with_step_dt(1. / 60.)
        .build_ui_state(
            move |ui, chat: &mut Chat| {
                chat.show(ui, &sessions, &cwd, &mut width, None);
                crate::toast::show(ui.ctx(), &mut None, false);
            },
            chat,
        );
    h.run_steps(3);
    h
}

fn until(h: &mut Window, what: &str, ready: impl Fn(&Window) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !ready(h) {
        assert!(Instant::now() < end, "still waiting: {what}");
        std::thread::sleep(Duration::from_millis(20));
        h.step();
    }
    h.run_steps(2);
}

#[test]
fn the_queue_on_screen_waits_while_the_chat_is_open_in_its_cli() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (sessions, db) = open(root.path())?;
    let chats = sessions.chats()?;
    let id = chats.create(root.path(), Provider::Codex)?;
    let thread = Uuid::new_v4().to_string();
    db.execute("UPDATE chats SET thread=?", [&thread]).unwrap();
    // The terminal here never starts, which its record and its lock then hide.
    let source = TerminalChat::new(id, Provider::Codex, &thread).unwrap();
    let start = sessions.start_chat_terminal(root.path(), source, root.path());
    assert!(start.is_err());
    let terminal = root
        .path()
        .join(format!("profile/sessions/{}", sessions.list()?[0].id));
    let worker = std::fs::File::options()
        .write(true)
        .open(terminal.join("owner.lock"))?;
    worker.lock()?;
    let becomes = |state: &str| {
        let session = rusqlite::Connection::open(terminal.join("session.sqlite3")).unwrap();
        let set = "UPDATE session SET state=?";
        session.execute(set, [state]).unwrap();
    };
    becomes("running");
    chats.queue_add(id, "next".into())?;

    let mut h = window(&sessions, root.path(), Chat::of(id));
    until(&mut h, "an answer", |h| h.state().error.is_some());
    assert!(
        h.state()
            .error
            .as_ref()
            .unwrap()
            .contains("open in its CLI")
    );
    h.get_by_label("Retry");
    assert_eq!(chats.queue_list(id)?.len(), 1);
    assert!(chats.history(id, None, 1)?.is_empty());

    // The CLI's end is written to its terminal, not to the chats.
    becomes("exited");
    worker.unlock()?;
    h.get_by_label("Retry").click();
    let sent = |h: &Window| {
        let queued = egui::Id::new("sent-queued");
        h.ctx
            .data(|d| d.get_temp::<Vec<(Uuid, bool)>>(queued).is_some())
    };
    until(&mut h, "the message to go", sent);
    assert_eq!(h.state().error, None);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_first_message_that_fails_leaves_no_empty_chat_behind() -> io::Result<()> {
    // The store looks for the agent on PATH, which a test cannot set for its own process.
    if std::env::var_os("RUCA_FIRST_SEND_TEST").is_none() {
        let bin = tempfile::tempdir()?;
        std::os::unix::fs::symlink("/usr/bin/false", bin.path().join("codex"))?;
        let name = "chat::sending::tests::a_first_message_that_fails_leaves_no_empty_chat_behind";
        let child = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", name])
            .env("PATH", bin.path())
            .env("RUCA_FIRST_SEND_TEST", "1")
            .status()?;
        assert!(child.success());
        return Ok(());
    }
    let root = tempfile::tempdir()?;
    let (sessions, db) = open(root.path())?;
    db.execute_batch(
        "CREATE TRIGGER full BEFORE INSERT ON chat_attachments
         BEGIN SELECT RAISE(ABORT,'no room for it'); END",
    )
    .unwrap();
    let picture = root.path().join("shot.png");
    image::RgbImage::new(4, 4).save(&picture).unwrap();
    let mut h = window(&sessions, root.path(), Chat::default());
    let ctx = h.ctx.clone();
    h.state_mut().pictures.pick(&ctx, [picture])?;
    h.state_mut().add_to_composer("Look");
    until(&mut h, "the picture", |h| h.state().pictures.ready());
    for button in ["Send", "Retry"] {
        h.get_by_label(button).click();
        h.run_steps(2);
        until(&mut h, button, |h| h.state().pending.is_none());
        let error = h.state().error.clone().unwrap();
        assert!(error.contains("no room for it"), "{error}");
        assert!(sessions.chats()?.list()?.is_empty(), "{button}");
        assert_eq!(h.state().composer(), "Look");
        assert_eq!(h.state().pictures.count(), 1);
    }
    Ok(())
}

#[test]
fn a_send_that_failed_says_so_in_its_own_chat() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (sessions, _) = open(root.path())?;
    let chats = sessions.chats()?;
    let first = chats.create(root.path(), Provider::Codex)?;
    let second = chats.create(root.path(), Provider::Codex)?;
    let mut h = window(&sessions, root.path(), Chat::of(first));
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let request = Job::start(&h.ctx, move || {
        rx.recv().map_err(io::Error::other)?;
        Err(io::Error::other("refused"))
    });
    let chat = h.state_mut();
    chat.add_to_composer("mine");
    chat.pending = Some(Pending {
        conversation: Some(first),
        typed: Some("mine".into()),
        reply: None,
        request,
    });
    chat.open(second);
    // The queue there waits for the user, which the other chat has no say in.
    chat.stalled = true;
    tx.send(()).unwrap();
    until(&mut h, "the answer", |h| h.state().pending.is_none());
    assert_eq!(h.state().error, None);
    assert!(h.state().stalled);
    h.get_by_label_contains("in another chat was not sent");
    h.state_mut().open(first);
    h.run_steps(3);
    assert_eq!(h.state().error.as_deref(), Some("refused"));
    assert_eq!(h.state().composer(), "mine");
    h.get_by_label("Retry");
    h.state_mut().open(second);
    h.run_steps(3);
    assert_eq!(h.state().error, None);
    Ok(())
}

#[test]
fn stopping_a_turn_that_is_still_starting_does_not_hold_the_window() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (sessions, db) = open(root.path())?;
    let chats = sessions.chats()?;
    let id = chats.create(root.path(), Provider::Codex)?;
    let other = chats.create(root.path(), Provider::Codex)?;
    db.execute(
        "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'running','Do it',?)",
        rusqlite::params![id.to_string(), Uuid::new_v4().to_string(), FAR],
    )
    .unwrap();
    let mut h = window(&sessions, root.path(), Chat::of(id));
    let clicked = Instant::now();
    h.get_by_label("Stop the agent").click();
    h.run_steps(2);
    // The turn's folder never comes, which the stop waits 2 seconds for.
    assert!(clicked.elapsed() < Duration::from_secs(2));
    assert_eq!(h.state().error, None);
    until(&mut h, "the refusal", |h| h.state().error.is_some());
    // The same refusal once the user looks at something else.
    h.get_by_label("Stop the agent").click();
    h.run_steps(2);
    h.state_mut().open(other);
    until(&mut h, "the notice", |h| h.state().stopping.is_none());
    h.get_by_label_contains("in “Do it” was not stopped");
    assert_eq!(h.state().error, None);
    Ok(())
}

/// A chat with a queued message and a turn in `state` that has no worker. One that is still
/// `queued` ends without one.
fn working(root: &Path, state: &str) -> io::Result<(Store, rusqlite::Connection, Uuid)> {
    let (sessions, db) = open(root)?;
    let id = sessions.chats()?.create(root, Provider::Gemini)?;
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as u64;
    // A turn that never started counts as ended after some seconds.
    let sent = if state == "queued" { now + 10_000 } else { FAR };
    db.execute(
        "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,?,'Do it',?)",
        rusqlite::params![id.to_string(), Uuid::new_v4().to_string(), state, sent],
    )
    .unwrap();
    sessions.chats()?.queue_add(id, "before".into())?;
    Ok((sessions, db, id))
}

fn write(h: &mut Window, text: &str) {
    h.state_mut().prompt = text.into();
    h.state_mut().focus_composer = true;
    h.run_steps(3);
}

fn rows(sessions: &Store, id: Uuid) -> Vec<Queued> {
    sessions.chats().unwrap().queue_list(id).unwrap()
}

fn texts(sessions: &Store, id: Uuid) -> Vec<String> {
    let rows = rows(sessions, id).into_iter();
    rows.map(|row| row.prompt).collect()
}

fn state(sessions: &Store, id: Uuid) -> String {
    let turns = sessions.chats().unwrap().history(id, None, 1).unwrap();
    turns[0].state.clone()
}

/// The messages that would have been sent since the last look.
fn sent(h: &Window) -> Vec<Uuid> {
    let sent = h
        .ctx
        .data_mut(|d| d.remove_temp::<Vec<(Uuid, bool)>>("sent-queued".into()));
    let mut sent: Vec<_> = sent.unwrap_or_default().iter().map(|row| row.0).collect();
    sent.dedup();
    sent
}

#[test]
fn the_chord_stops_the_turn_and_its_message_goes_before_the_queue() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (sessions, _db, id) = working(root.path(), "queued")?;
    let mut h = window(&sessions, root.path(), Chat::of(id));
    // The queue of a chat that a link opened waits for the user's word, which this is.
    h.state_mut().held = true;
    write(&mut h, "later");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(texts(&sessions, id), ["before", "later"]);
    assert_eq!(state(&sessions, id), "queued");
    assert!(sent(&h).is_empty());

    write(&mut h, "go left instead");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    h.run_steps(2);
    until(&mut h, "the stop", |h| h.state().stopping.is_none());
    assert_eq!(state(&sessions, id), "canceled");
    assert_eq!(texts(&sessions, id), ["go left instead", "before", "later"]);
    until(&mut h, "the message to go", |h| {
        let queued = egui::Id::new("sent-queued");
        h.ctx
            .data(|d| d.get_temp::<Vec<(Uuid, bool)>>(queued).is_some())
    });
    assert_eq!(sent(&h), [rows(&sessions, id)[0].id]);
    let chat = h.state();
    assert_eq!((chat.composer(), chat.error.as_deref()), ("", None));
    // The next one can be written at once.
    let field = chat.composer_input;
    assert!(field.is_some() && h.ctx.memory(|m| m.focused()) == field);
    Ok(())
}

#[test]
fn a_picture_goes_along_with_the_message_that_stops_the_turn() -> io::Result<()> {
    for reached in [true, false] {
        let root = tempfile::tempdir()?;
        let picture = root.path().join("shot.png");
        image::RgbImage::new(4, 4).save(&picture).unwrap();
        // One that runs has a worker, which is not there to be told.
        let (sessions, _db, id) = working(root.path(), if reached { "queued" } else { "running" })?;
        let mut h = window(&sessions, root.path(), Chat::of(id));
        let ctx = h.ctx.clone();
        h.state_mut().pictures.pick(&ctx, [picture])?;
        write(&mut h, "like this");
        until(&mut h, "the picture", |h| h.state().pictures.ready());
        write(&mut h, "like this");
        h.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
        until(&mut h, "the send", |h| h.state().composer().is_empty());
        let queue = rows(&sessions, id);
        let mine = usize::from(!reached);
        assert_eq!(queue.len(), 2);
        assert_eq!(queue[mine].prompt, "like this");
        assert_eq!(queue[mine].image_attachments.len(), 1);
        assert_eq!(state(&sessions, id) == "canceled", reached);
        // It is in the queue either way, so it is not in the composer to be sent again.
        assert!(h.state().pictures.is_empty());
        assert_eq!(h.state().error, None);
        let told = crate::toast::said(&h.ctx);
        assert_eq!(told.is_empty(), reached, "{told:?}");
        assert!(
            told.iter()
                .all(|said| said.starts_with("The agent was not stopped: "))
        );
    }
    Ok(())
}

#[test]
fn a_message_whose_turn_could_not_be_stopped_waits_in_the_queue() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (sessions, _db, id) = working(root.path(), "running")?;
    let mut h = window(&sessions, root.path(), Chat::of(id));
    write(&mut h, "go left instead");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    until(&mut h, "the refusal", |h| h.state().error.is_some());
    let chat = h.state();
    let error = chat.error.as_ref().unwrap();
    assert!(error.starts_with("The agent was not stopped: "), "{error}");
    // The queue goes on by itself after the turn.
    assert!(!chat.stalled && chat.composer().is_empty());
    assert_eq!(texts(&sessions, id), ["before", "go left instead"]);
    assert_eq!(state(&sessions, id), "running");
    Ok(())
}

#[test]
fn the_button_says_and_does_what_the_chord_does_while_its_key_is_held() -> io::Result<()> {
    const NAME: &str = "Interrupt & send";
    let root = tempfile::tempdir()?;
    let (sessions, db, id) = working(root.path(), "queued")?;
    let mut h = window(&sessions, root.path(), Chat::of(id));
    let hold = |h: &mut Window, held: bool| {
        h.input_mut().modifiers = if held {
            Modifiers::COMMAND
        } else {
            Modifiers::NONE
        };
        h.run_steps(15);
    };
    // Nothing is written that could be sent.
    hold(&mut h, true);
    h.get_by_label("Stop the agent");
    hold(&mut h, false);
    write(&mut h, "go left instead");
    h.get_by_label("Queue");
    // Not at once: Cmd+C is pressed in between.
    h.input_mut().modifiers = Modifiers::COMMAND;
    h.step();
    assert!(h.query_by_label(NAME).is_none());

    // Only where it holds what it says.
    let offered = |h: &mut Window| {
        h.state_mut().updated = None;
        hold(h, true);
        let offered = h.query_by_label(NAME).is_some();
        hold(h, false);
        h.get_by_label("Queue");
        offered
    };
    assert!(offered(&mut h));
    h.state_mut().goal_mode = true;
    assert!(!offered(&mut h));
    h.state_mut().goal_mode = false;
    let ctx = h.ctx.clone();
    let chat = h.state_mut();
    chat.queue_action(&ctx, &sessions, Action::Edit(0))?;
    assert!(!offered(&mut h));
    let chat = h.state_mut();
    chat.queue_action(&ctx, &sessions, Action::Cancel)?;
    // There the key is for Steer, and queues in a turn that takes no messages.
    db.execute_batch("UPDATE chats SET provider='codex'")
        .unwrap();
    assert!(!offered(&mut h));
    db.execute_batch("UPDATE chats SET provider='gemini'")
        .unwrap();
    assert!(offered(&mut h));

    hold(&mut h, true);
    h.get_by_label(NAME).click();
    h.run_steps(2);
    until(&mut h, "the stop", |h| h.state().stopping.is_none());
    assert_eq!(state(&sessions, id), "canceled");
    assert_eq!(texts(&sessions, id), ["go left instead", "before"]);
    Ok(())
}

#[test]
fn a_double_click_on_send_does_not_stop_the_agent() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (sessions, _db, id) = working(root.path(), "running")?;
    let mut h = window(&sessions, root.path(), Chat::of(id));
    write(&mut h, "after it");
    let pos = h.get_by_label("Queue").rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    h.step();
    let click = |h: &mut Window| {
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            h.step();
        }
    };
    click(&mut h);
    // The new row in the queue moves the box for a frame or two.
    h.run_steps(3);
    // Stop has taken its place.
    let button = h.get_by_label("Stop the agent").rect();
    assert!(button.contains(pos), "{button} {pos}");
    click(&mut h);
    click(&mut h);
    assert!(h.state().stopping.is_none());
    assert_eq!(texts(&sessions, id), ["before", "after it"]);
    h.run_steps(60);
    click(&mut h);
    assert!(h.state().stopping.is_some());
    Ok(())
}
