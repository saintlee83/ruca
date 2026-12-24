use crate::chat::{Chat, Provider};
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
            move |ui, chat: &mut Chat| chat.show(ui, &sessions, &cwd, &mut width, None),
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
    // The terminal here never starts, which its record is then made to hide.
    let source = TerminalChat::new(id, Provider::Codex, &thread).unwrap();
    let start = sessions.start_chat_terminal(root.path(), source, root.path());
    assert!(start.is_err());
    let terminal = sessions.list()?[0].id;
    let path = format!("profile/sessions/{terminal}/session.sqlite3");
    rusqlite::Connection::open(root.path().join(path))
        .unwrap()
        .execute("UPDATE session SET state='starting',created=?", [FAR])
        .unwrap();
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
    Ok(())
}
