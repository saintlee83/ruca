use crate::chat::{Chat, Job, Pending, Provider};
use eframe::egui;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::{Store, TerminalChat, Uuid};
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
    drop(worker);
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
