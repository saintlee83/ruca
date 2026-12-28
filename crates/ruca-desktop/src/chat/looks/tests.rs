use super::*;
use crate::chat::Provider;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::{
    Uuid,
    chat::bots::record::{Entry, Excerpt, Record, What},
};
use rusqlite::{Connection, params};
use std::{io, path::PathBuf, time::SystemTime};

type Window = Harness<'static, Chat>;

struct Fixture {
    root: tempfile::TempDir,
    cwd: PathBuf,
    sessions: Store,
    id: Uuid,
    /// Another process's connection.
    db: Connection,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let profile = root.path().join("profile");
        let sessions = Store::at(&profile)?;
        let cwd = root.path().join("work");
        std::fs::create_dir(&cwd)?;
        let id = sessions.chats()?.create(&cwd, Provider::Claude)?;
        let db = Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        Ok(Self {
            root,
            cwd,
            sessions,
            id,
            db,
        })
    }

    fn turn(&self, prompt: &str, state: &str, created: u64) {
        self.db
            .execute(
                "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,?,?,?)",
                params![
                    self.id.to_string(),
                    Uuid::new_v4().to_string(),
                    prompt,
                    state,
                    created
                ],
            )
            .unwrap();
    }

    /// The chat on screen, once what is read beside it is in too.
    fn window(&self) -> Window {
        let (store, cwd) = (self.sessions.clone(), self.cwd.clone());
        let mut width = "comfortable".to_owned();
        let mut chat = Chat::of(self.id);
        chat.providers = Some(vec![Provider::Claude]);
        let mut h = Harness::builder()
            .with_size(egui::vec2(820., 650.))
            .build_ui_state(
                move |ui, chat: &mut Chat| chat.show(ui, &store, &cwd, &mut width, None),
                chat,
            );
        h.run_steps(4);
        h
    }
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    since.unwrap().as_millis() as u64
}

/// Draws one frame in which a look is due, and tells how many reads it took.
fn look(h: &mut Window) -> usize {
    let before = h.state().reads;
    h.state_mut().updated = Instant::now().checked_sub(EVERY);
    h.step();
    h.state().reads - before
}

#[test]
fn an_idle_chat_is_not_read_again_until_somebody_writes() -> io::Result<()> {
    let f = Fixture::new()?;
    f.turn("first words", "completed", 1);
    let mut h = f.window();
    h.get_by_label("first words");
    assert_eq!((0..5).map(|_| look(&mut h)).sum::<usize>(), 0);

    // Another process's turn shows in the very next look, which comes as often as before.
    assert_eq!(EVERY, Duration::from_millis(700));
    f.turn("from elsewhere", "completed", 2);
    assert_eq!(look(&mut h), 1);
    h.get_by_label("from elsewhere");
    assert_eq!(look(&mut h), 0);

    // So does one written through this window's own store.
    f.sessions
        .chats()?
        .options(f.id, Some(Some("opus".into())), None)?;
    assert_eq!(look(&mut h), 1);
    assert_eq!(h.state().model.as_deref(), Some("opus"));
    assert_eq!(look(&mut h), 0);

    // A workspace that went away is still noticed.
    let away = f.root.path().join("away");
    std::fs::rename(&f.cwd, &away)?;
    assert!(h.state().error.is_none());
    assert_eq!(look(&mut h), 1);
    assert!(h.state().error.is_some());
    Ok(())
}

#[test]
fn a_worker_that_dies_without_a_write_is_still_noticed() -> io::Result<()> {
    let f = Fixture::new()?;
    // It never started its session: that is given up 12 seconds after it was asked for.
    f.turn("Do it", "running", now() - 10_500);
    let mut h = f.window();
    assert_eq!(h.state().turns[0].state, "running");
    let deadline = Instant::now() + Duration::from_secs(20);
    // Until then the chat is not read again, and then at once.
    while look(&mut h) == 0 {
        assert!(Instant::now() < deadline, "the turn still runs");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(h.state().turns[0].state, "interrupted");
    // Whoever finds it writes it down, which counts as a change once.
    look(&mut h);
    assert_eq!(look(&mut h), 0);
    Ok(())
}

#[test]
fn what_runs_out_by_itself_keeps_a_chat_from_resting() -> io::Result<()> {
    let f = Fixture::new()?;
    f.turn("first words", "completed", 1);
    let mut h = f.window();
    let what = What::Gate {
        question: Excerpt {
            text: "Which one?".into(),
            cut: false,
        },
        status: "pending".into(),
        resolution: None,
    };
    let entry = Entry {
        turn: None,
        at_ms: 1,
        what,
    };
    h.state_mut().bot_cards.set(Record {
        entries: vec![entry],
        more: false,
    });
    assert_eq!(look(&mut h), 1);
    assert_eq!(look(&mut h), 0);
    h.state_mut().find.open();
    assert_eq!(look(&mut h) + look(&mut h), 2);
    Ok(())
}
