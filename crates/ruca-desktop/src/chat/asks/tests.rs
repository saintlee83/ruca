use crate::chat::{Chat, Provider};
use eframe::egui::{self, Event};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_sessions::{Store, Uuid};
use serde_json::{Value, json};
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

type Window = Harness<'static, Chat>;

struct Fixture {
    sessions: Store,
    id: Uuid,
    session: Uuid,
    db: rusqlite::Connection,
}

impl Fixture {
    /// A chat whose turn runs in a worker that is still to start.
    fn new(root: &Path) -> io::Result<Self> {
        let path = root.join("profile");
        let sessions = Store::at(&path)?;
        let id = sessions.chats()?.create(root, Provider::Claude)?;
        let db = rusqlite::Connection::open(path.join("sessions/chats.sqlite3")).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        let session = Uuid::new_v4();
        db.execute(
            "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'running','Do it',?)",
            rusqlite::params![id.to_string(), session.to_string(), 4_102_444_800_000_u64],
        )
        .unwrap();
        Ok(Self {
            sessions,
            id,
            session,
            db,
        })
    }

    fn ask(&self, tool: &str, input: Value) -> String {
        let item = Uuid::new_v4().to_string();
        let request = json!({"subtype":"can_use_tool","tool_name":tool,"tool_use_id":"t","input":input,
            "permission_suggestions":[{"type":"addRules","behavior":"allow",
                "destination":"localSettings","rules":[{"toolName":"Bash","ruleContent":"ls:*"}]}]});
        self.db
            .execute(
                "INSERT INTO chat_asks(item,chat,session,created,label,request,state)
                 VALUES(?,?,?,1,?,?,'pending')",
                rusqlite::params![
                    item,
                    self.id.to_string(),
                    self.session.to_string(),
                    tool,
                    request.to_string()
                ],
            )
            .unwrap();
        item
    }

    fn answer(&self, item: &str) -> Option<Value> {
        let answer: Option<String> = self
            .db
            .query_row("SELECT answer FROM chat_asks WHERE item=?", [item], |r| {
                r.get(0)
            })
            .unwrap();
        answer.map(|text| serde_json::from_str(&text).unwrap())
    }

    fn window(&self, root: &Path) -> Window {
        let mut chat = Chat::of(self.id);
        chat.providers = Some(vec![Provider::Claude]);
        let (sessions, cwd) = (self.sessions.clone(), root.to_owned());
        let mut width = "comfortable".to_owned();
        Harness::builder()
            .with_size(egui::vec2(900., 860.))
            .build_ui_state(
                move |ui, chat: &mut Chat| chat.show(ui, &sessions, &cwd, &mut width, None),
                chat,
            )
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

fn press(h: &mut Window, label: &str) {
    // A card of another height takes some frames to find its place.
    h.run_steps(4);
    until(h, label, |h| {
        h.query_by_label(label)
            .is_some_and(|node| !node.accesskit_node().is_disabled())
    });
    h.get_by_label(label).click();
    h.run_steps(2);
}

fn write(h: &mut Window, field: &str, text: &str) {
    h.run_steps(4);
    h.get_by_label(field).click();
    h.run_steps(2);
    h.input_mut().events.push(Event::Text(text.into()));
    h.run_steps(2);
}

fn says(h: &Window, text: &str) -> bool {
    h.query_all_by_value(text).next().is_some()
}

#[test]
fn a_card_shows_the_whole_call_and_one_answer_reaches_both_windows() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let first = f.ask(
        "Bash",
        json!({"timeout":5,"command":"ls\n\u{202e}rm -r build"}),
    );
    let second = f.ask(
        "Write",
        json!({"file_path":"/work/notes.md","content":"hi"}),
    );
    let (mut h, mut other) = (f.window(root.path()), f.window(root.path()));
    for h in [&mut h, &mut other] {
        until(h, "the card", |h| says(h, "Allow Bash?"));
        for text in [
            "ls\n⟨U+202E⟩rm -r build",
            "Allow for the rest of this turn covers this and Bash(ls:*). It is not saved to Claude's settings.",
            "Waiting for your answer",
            "1 more waiting",
        ] {
            assert!(says(h, text), "{text}");
        }
    }
    press(&mut h, "Allow for the rest of this turn");
    until(&mut h, "the next card", |h| says(h, "Allow Write?"));
    // The rest of a double click falls on a card that is not ready for it.
    assert!(h.get_by_label("Allow").accesskit_node().is_disabled());
    assert_eq!(f.answer(&first), Some(json!("turn")));
    assert_eq!(f.answer(&second), None);
    let said = "You allowed Bash for the rest of the turn";
    assert!(says(&h, said));
    until(&mut other, "the other window", |h| {
        says(h, said) && says(h, "Allow Write?")
    });

    write(
        &mut other,
        "Or tell Claude what to do instead…",
        "Use the wiki",
    );
    press(&mut other, "Deny and send");
    let said = "You denied Write: Use the wiki";
    for h in [&mut other, &mut h] {
        until(h, "the answer", |h| {
            says(h, said) && h.query_by_label("Deny").is_none()
        });
    }
    assert_eq!(f.answer(&second), Some(json!({"deny":"Use the wiki"})));
    Ok(())
}

#[test]
fn a_click_on_a_card_answered_elsewhere_does_nothing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let item = f.ask("Bash", json!({"command":"ls"}));
    let mut h = f.window(root.path());
    until(&mut h, "the card", |h| {
        h.query_by_label("Allow")
            .is_some_and(|node| !node.accesskit_node().is_disabled())
    });
    // The turn ends as this window still shows the card.
    f.db.execute("UPDATE turns SET state='interrupted'", [])
        .unwrap();
    h.get_by_label("Allow").click();
    until(&mut h, "the row", |h| {
        says(h, "Ended without an answer: Bash") && h.query_by_label("Allow").is_none()
    });
    assert_eq!(f.answer(&item), None);
    Ok(())
}

#[test]
fn questions_are_stepped_through_and_sent_together() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let item = f.ask(
        "AskUserQuestion",
        json!({"questions":[
            {"question":"Which color?","options":[{"label":"Red","description":"Warm"},{"label":"Blue"}]},
            {"question":"Which parts?","multiSelect":true,"options":[{"label":"Code"},{"label":"Tests"}]},
            {"question":"Why?","options":[{"label":"Speed"}]}]}),
    );
    let mut h = f.window(root.path());
    until(&mut h, "the card", |h| says(h, "Which color?"));
    assert!(says(&h, "Question 1 of 3") && says(&h, "Warm"));
    // A choice puts the typed answer aside.
    write(&mut h, "Type your answer", "Green");
    press(&mut h, "Red");
    press(&mut h, "Next");
    press(&mut h, "Code");
    press(&mut h, "Tests");
    write(&mut h, "Type your answer", "Docs");
    press(&mut h, "Back");
    press(&mut h, "Next");
    press(&mut h, "Next");
    assert!(says(&h, "Why?"));
    press(&mut h, "Submit");
    until(&mut h, "the answer", |_| f.answer(&item).is_some());
    assert_eq!(
        f.answer(&item).unwrap()["picked"],
        json!([{"options":[0],"other":""},{"options":[0,1],"other":"Docs"},{"options":[],"other":""}])
    );
    until(&mut h, "the row", |h| {
        says(
            h,
            "You answered: Which color? → Red — Warm\nWhich parts? → Code, Tests, Docs",
        )
    });
    Ok(())
}
