use crate::{Desktop, tests::window};
use eframe::egui;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::{Uuid, chat::Provider};
use std::{
    collections::BTreeSet,
    io,
    time::{Duration, Instant},
};

fn wait(h: &mut Harness<'_, Desktop>, what: &str, ready: impl Fn(&Harness<'_, Desktop>) -> bool) {
    let until = Instant::now() + Duration::from_secs(15);
    while !ready(h) {
        assert!(Instant::now() < until, "timed out: {what}");
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}

/// `click` can miss a button in a row inside a modal.
fn press(h: &mut Harness<'_, Desktop>, label: &str) {
    let pos = h.get_by_label(label).rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    h.run_steps(1);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    h.run_steps(2);
}

#[test]
fn stopped_chats_wait_for_an_answer_and_a_dismissed_one_does_not_return() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let folder = h.state().workspace.clone().unwrap();
    let sessions = h.state().sessions.clone();
    let chats = sessions.chats()?;
    let db = rusqlite::Connection::open(root.path().join("state/sessions/chats.sqlite3")).unwrap();
    let turn = "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,?,?,1)";
    db.execute_batch("CREATE TABLE stopped_turns(session TEXT PRIMARY KEY)")
        .unwrap();
    let mut ids = vec![];
    for name in ["First", "Second", "Third"] {
        let id = chats.create(&folder, Provider::Codex)?.to_string();
        let sid = Uuid::new_v4().to_string();
        db.execute(turn, [id.as_str(), &sid, "interrupted", name])
            .unwrap();
        db.execute("INSERT INTO stopped_turns VALUES(?)", [&sid])
            .unwrap();
        ids.push(id);
    }
    let thread = Uuid::new_v4().to_string();
    db.execute("UPDATE chats SET thread=?", [thread]).unwrap();
    let left = || sessions.stopped_chats(&BTreeSet::new()).unwrap().len();
    assert_eq!(left(), 3);

    let restart = |h: &mut Harness<'_, Desktop>, count: usize| {
        h.state_mut().stopped = Default::default();
        let title = format!("{} stopped before finishing.", super::chats(count));
        wait(h, "the offer", |h| h.query_by_label(&title).is_some());
    };
    restart(&mut h, 3);
    // The offer alone sends nothing, and closing its list keeps it.
    press(&mut h, "Details");
    press(&mut h, "Close");
    assert!(h.query_by_label("Resume all").is_none());
    assert_eq!(left(), 3);

    restart(&mut h, 3);
    press(&mut h, "Details");
    for name in ["First", "Second"] {
        press(&mut h, name);
    }
    press(&mut h, "Dismiss selected");
    wait(&mut h, "the dismissal", |h| {
        h.query_by_label("Third").is_none()
    });
    h.get_by_label("First");
    assert_eq!(left(), 2);
    press(&mut h, "Close");
    restart(&mut h, 2);

    // A failure keeps the chat in the list. Without this table no turn can be admitted.
    db.execute_batch("ALTER TABLE run_workers RENAME TO away")
        .unwrap();
    press(&mut h, "Resume all");
    wait(&mut h, "the failure", |h| {
        h.state().stopped.rows.iter().all(|row| row.failed) && h.state().stopped.open
    });
    db.execute_batch("ALTER TABLE away RENAME TO run_workers")
        .unwrap();
    // Both chats went on meanwhile, so resuming them sends nothing.
    for id in &ids {
        let sid = Uuid::new_v4().to_string();
        db.execute(turn, [id.as_str(), &sid, "completed", "newer"])
            .unwrap();
    }
    press(&mut h, "Resume all");
    wait(&mut h, "the answer", |h| h.state().stopped.rows.is_empty());
    assert!(!h.state().stopped.open);
    for id in &ids {
        assert_eq!(chats.history(id.parse().unwrap(), None, 5)?.len(), 2);
    }
    assert_eq!(left(), 0);
    Ok(())
}
