use super::*;
use crate::chat::{Chat, Provider};
use egui::accesskit::Role;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use rusqlite::{Connection, params};
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

type Window = Harness<'static, Chat>;

struct Fixture {
    id: Uuid,
    db: Connection,
    sessions: Store,
}

impl Fixture {
    fn new(root: &Path) -> io::Result<Self> {
        let profile = root.join("profile");
        let sessions = Store::at(&profile)?;
        let id = sessions.chats()?.create(root, Provider::Codex)?;
        let db = Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        Ok(Self { id, db, sessions })
    }

    fn add(&self, prompt: &str, answer: &str) -> u64 {
        let sql = "INSERT INTO turns(chat,session,prompt,answer,state,created)
            VALUES(?,?,?,?,'completed',1700000000000)";
        let session = Uuid::new_v4().to_string();
        let row = params![self.id.to_string(), session, prompt, answer];
        self.db.execute(sql, row).unwrap();
        self.db.last_insert_rowid() as u64
    }

    fn window(&self, root: &Path) -> Window {
        let (sessions, cwd) = (self.sessions.clone(), root.to_owned());
        let mut chat = Chat::of(self.id);
        chat.providers = Some(vec![Provider::Codex]);
        let mut width = "comfortable".to_owned();
        let mut h = Harness::builder()
            .with_size(egui::vec2(1000., 700.))
            .build_ui_state(
                move |ui, chat: &mut Chat| chat.show(ui, &sessions, &cwd, &mut width, None),
                chat,
            );
        h.run_steps(3);
        h.get_by_label("Your messages").click();
        until(&mut h, "the list", |h| h.state().rail.read);
        h
    }
}

fn until(h: &mut Window, what: &str, ready: impl Fn(&Window) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !ready(h) {
        assert!(Instant::now() < end, "still waiting: {what}");
        std::thread::sleep(Duration::from_millis(10));
        h.step();
    }
    h.run_steps(2);
}

fn filter(h: &mut Window, text: &str) {
    h.state_mut().rail.filter = text.to_owned();
    h.state_mut().rail.sift(0);
    h.run_steps(2);
}

fn listed(h: &Window) -> Vec<(u64, &str)> {
    let rail = &h.state().rail;
    let rows = rail.found.iter().map(|at| &rail.rows[*at]);
    rows.map(|row| (row.turn, &*row.body)).collect()
}

fn says(h: &Window, text: &str) -> bool {
    h.query_all_by_value(text).next().is_some()
}

#[test]
fn a_message_far_back_is_found_and_shown() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let old = f.add(
        "Paint the Zebra",
        "## Sure\n```sh\nls\n```\n- It is **striped** now",
    );
    for n in 0..150 {
        f.add(
            &format!("Step {n}"),
            &format!("Reply {n}\n\nand more\n\nof it"),
        );
    }
    let mut h = f.window(root.path());
    assert_eq!(h.state().rail.rows.len(), 151);
    assert!(h.state().turns.iter().all(|t| t.number != old));
    // The list begins at its end.
    h.get_by_role_and_label(Role::Button, "Step 149");
    assert!(h.query_by_label("Paint the Zebra").is_none());

    filter(&mut h, "zebra");
    assert_eq!(listed(&h), [(old, "Paint the Zebra")]);
    assert!(!says(&h, "No messages match"));
    let row = h.get_by_role_and_label(Role::Button, "Paint the Zebra");
    let about = row.accesskit_node().description().unwrap();
    assert!(
        about.contains("November 1") && about.ends_with(". Sure It is striped now"),
        "{about}"
    );
    row.click();
    until(&mut h, "the turn", |h| {
        h.state().turns.iter().any(|t| t.number == old)
    });
    let bubble = h
        .get_by_role_and_label(Role::Label, "Paint the Zebra")
        .rect();
    assert!((0. ..300.).contains(&bubble.top()), "{bubble:?}");

    // From there to one that is newer than what is loaded.
    filter(&mut h, "step 120");
    h.get_by_role_and_label(Role::Button, "Step 120").click();
    until(&mut h, "the turn", |h| {
        h.state().turns.iter().any(|t| t.prompt == "Step 120")
    });
    let bubble = h.get_by_role_and_label(Role::Label, "Step 120").rect();
    assert!((0. ..600.).contains(&bubble.top()), "{bubble:?}");

    filter(&mut h, "giraffe");
    assert!(says(&h, "No messages match"));
    Ok(())
}

#[test]
fn a_message_that_went_into_a_long_turn_is_shown() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let half: String = (0..60).map(|n| format!("Line {n}\n\n")).collect();
    let turn = f.add("Begin", &half.repeat(2));
    let steps = serde_json::json!([{"action":"Read your message","target":"Turn left",
        "started_ms":9,"steer":{"images":[],"after":half.len()}}]);
    let sql = "UPDATE turns SET steps=? WHERE number=?";
    f.db.execute(sql, params![steps.to_string(), turn]).unwrap();
    for n in 0..150 {
        f.add(&format!("Step {n}"), "");
    }
    let mut h = f.window(root.path());
    assert!(h.state().turns.iter().all(|t| t.number != turn));
    filter(&mut h, "turn left");
    h.get_by_role_and_label(Role::Button, "Turn left").click();
    until(&mut h, "the turn", |h| {
        h.state().turns.iter().any(|t| t.number == turn)
    });
    let bubble = h.get_by_role_and_label(Role::Label, "Turn left").rect();
    assert!((0. ..300.).contains(&bubble.top()), "{bubble:?}");
    Ok(())
}

#[test]
fn a_message_that_the_running_turn_has_yet_to_read_is_shown() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let turn = f.add("Begin", "Well");
    let steps = r#"[{"action":"Read your message","target":"Go","steer":{"images":[],"after":4}}]"#;
    let sql = "UPDATE turns SET state='running',steps=?,created=4102444800000 WHERE number=?";
    f.db.execute(sql, params![steps, turn]).unwrap();
    let sql = "INSERT INTO chat_steers(id,chat,session,prompt,revision,created,image_ids)
        SELECT ?,chat,session,?,1,1700000000000,'[]' FROM turns";
    for n in 10..60 {
        let row = params![Uuid::new_v4().to_string(), format!("Wait {n}")];
        f.db.execute(sql, row).unwrap();
    }
    let mut h = f.window(root.path());
    assert_eq!(h.state().rail.rows.len(), 52);
    let bubble = |h: &Window| h.get_by_role_and_label(Role::Label, "Wait 12").rect();
    assert!(bubble(&h).top() < 0., "{:?}", bubble(&h));
    filter(&mut h, "wait 12");
    h.get_by_role_and_label(Role::Button, "Wait 12").click();
    h.run_steps(4);
    let bubble = bubble(&h);
    assert!((0. ..300.).contains(&bubble.top()), "{bubble:?}");
    Ok(())
}

#[test]
fn the_list_follows_the_chat_and_leaves_with_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let first = f.add("", "");
    let gone = f.add("One", "");
    let mut h = f.window(root.path());
    assert_eq!(listed(&h), [(first, "Message"), (gone, "One")]);
    f.db.execute("DELETE FROM turns WHERE number=?", [gone])
        .unwrap();
    let next = f.add("Two", "Fine");
    h.state_mut().updated = None;
    until(&mut h, "the new one", |h| {
        listed(h).last() == Some(&(next, "Two"))
    });
    assert_eq!(listed(&h), [(first, "Message"), (next, "Two")]);

    // A list on its way for one chat is none of another's.
    let other = f.sessions.chats()?.create(root.path(), Provider::Codex)?;
    h.state_mut().rail.changed();
    h.step();
    h.state_mut().current = Some(other);
    h.state_mut().updated = None;
    h.step();
    assert!(h.state().rail.rows.is_empty());
    until(&mut h, "the other list", |h| h.state().rail.read);
    assert!(says(&h, "No messages yet"));
    Ok(())
}
