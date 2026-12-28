use crate::chat::{Chat, Provider, Workspace, behavior::Behavior};
use eframe::egui;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::{Store, Uuid};
use std::{
    cell::Cell,
    io,
    rc::Rc,
    time::{Duration, Instant},
};

fn wait(h: &mut Harness<'_, Chat>, label: &str) {
    let until = Instant::now() + Duration::from_secs(60);
    while h.query_by_label(label).is_none() {
        assert!(Instant::now() < until, "never showed {label:?}");
        h.state_mut().updated = None;
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(5));
    }
    // The store has what a button did before the window knows, and until then no button works.
    crate::job::calm::settle(h);
}

#[test]
fn a_limited_chat_offers_one_continuation_at_the_reset_and_takes_it_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("profile");
    let sessions = Store::at(&path)?;
    let chats = sessions.chats()?;
    let id = chats.create(root.path(), Provider::Claude)?;
    let db = rusqlite::Connection::open(path.join("sessions/chats.sqlite3")).unwrap();
    let sid = Uuid::new_v4().to_string();
    let turn = "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'failed','go',1)";
    db.execute(turn, [&id.to_string(), &sid]).unwrap();
    db.execute("UPDATE chats SET thread=?", [Uuid::new_v4().to_string()])
        .unwrap();
    let mut chat = Chat::of(id);
    chat.providers = Some(vec![Provider::Claude]);
    let cwd = root.path().to_owned();
    let store = sessions.clone();
    let mut width = "comfortable".to_owned();
    let every = Rc::new(Cell::new(false));
    let setting = every.clone();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 860.))
        .build_ui_state(
            move |ui, chat: &mut Chat| {
                let workspace = Workspace {
                    active: true,
                    drafts: None,
                    changed_files: true,
                    behavior: Behavior {
                        continue_limits: setting.get(),
                        ..Default::default()
                    },
                    cwd: &cwd,
                    files: None,
                    pictures: None,
                    peers: &[],
                };
                let mut look = Default::default();
                chat.show_styled(ui, &store, workspace, &mut width, &mut look, None);
            },
            chat,
        );
    h.run_steps(3);
    assert!(h.query_by_label("Claude limit hit").is_none());

    db.execute_batch(
        "CREATE TABLE chat_usage_limits(
            session TEXT PRIMARY KEY, resets INTEGER, auto INTEGER NOT NULL DEFAULT 0)",
    )
    .unwrap();
    let insert = "INSERT INTO chat_usage_limits(session) VALUES(?)";
    db.execute(insert, [&sid]).unwrap();
    wait(&mut h, "Claude limit hit");
    h.get_by_label("Reset time unknown.");
    assert!(h.query_by_label("Auto-continue on reset").is_none());

    let reset = |ahead: i64| {
        let at = crate::sidebar::now_ms() as i64 + ahead;
        db.execute("UPDATE chat_usage_limits SET resets=?", [at])
            .unwrap();
        at as u64
    };
    let at = reset(3 * 24 * 60 * 60 * 1000);
    wait(&mut h, "Auto-continue on reset");
    let (short, _) = super::local_time(at, &jiff::Zoned::now()).unwrap();
    h.get_by_label(&format!("Back {short}"));
    assert!(h.query_by_label("Continue").is_none());
    h.get_by_label("Auto-continue on reset").click();
    wait(&mut h, "Cancel");
    h.get_by_label(&format!("Auto {short}"));
    assert!(chats.usage_limit(id)?.unwrap().scheduled);
    h.get_by_label("Cancel").click();
    wait(&mut h, "Auto-continue on reset");
    assert!(!chats.usage_limit(id)?.unwrap().scheduled);

    // The setting for every chat leaves this one's choice alone, and decides once there is none.
    every.set(true);
    h.state_mut().updated = None;
    h.run_steps(3);
    h.get_by_label("Auto-continue on reset");
    db.execute("UPDATE chat_usage_limits SET auto=0", [])
        .unwrap();
    wait(&mut h, "Cancel");
    h.get_by_label(&format!("Auto {short}"));
    h.get_by_label("Cancel").click();
    wait(&mut h, "Auto-continue on reset");

    reset(-1000);
    wait(&mut h, "Claude is back");
    h.get_by_label("Continue");
    db.execute("UPDATE chat_usage_limits SET auto=2", [])
        .unwrap();
    wait(&mut h, super::FAILED);

    // Another message takes the limit's place before the click arrives.
    db.execute(turn, [id.to_string(), Uuid::new_v4().to_string()])
        .unwrap();
    h.state_mut().updated = Some(Instant::now());
    h.get_by_label("Continue").click();
    h.run_steps(2);
    let until = Instant::now() + Duration::from_secs(10);
    while h.query_by_label("Claude is back").is_some() {
        assert!(Instant::now() < until);
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(chats.history(id, None, 5)?.len(), 2);
    Ok(())
}
