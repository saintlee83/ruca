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

pub(super) type Window = Harness<'static, Chat>;

pub(super) struct Fixture {
    pub sessions: Store,
    pub id: Uuid,
    session: Uuid,
    pub db: rusqlite::Connection,
}

impl Fixture {
    /// A chat whose turn runs in a worker that is still to start.
    pub fn new(root: &Path) -> io::Result<Self> {
        Self::of(root, Provider::Claude)
    }

    fn of(root: &Path, agent: Provider) -> io::Result<Self> {
        let path = root.join("profile");
        let sessions = Store::at(&path)?;
        let id = sessions.chats()?.create(root, agent)?;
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

    pub fn ask(&self, tool: &str, input: Value) -> String {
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
        if tool == "ExitPlanMode" {
            let plan = input_plan(&request);
            self.db
                .execute("INSERT INTO chat_plans VALUES(?,?)", [&item, plan])
                .unwrap();
        }
        item
    }

    pub fn codex(&self, request: Value) -> String {
        let item = self.ask("Codex", json!({}));
        let sql = "UPDATE chat_asks SET request=? WHERE item=?";
        self.db.execute(sql, [&request.to_string(), &item]).unwrap();
        item
    }

    pub fn answer(&self, item: &str) -> Option<Value> {
        let answer: Option<String> = self
            .db
            .query_row("SELECT answer FROM chat_asks WHERE item=?", [item], |r| {
                r.get(0)
            })
            .unwrap();
        answer.map(|text| serde_json::from_str(&text).unwrap())
    }

    pub fn window(&self, root: &Path) -> Window {
        self.window_of(root, 0.25)
    }

    /// `frame`: how many seconds each one lasts.
    pub fn window_of(&self, root: &Path, frame: f32) -> Window {
        let mut chat = Chat::of(self.id);
        chat.providers = Some(vec![Provider::Claude]);
        let (sessions, cwd) = (self.sessions.clone(), root.to_owned());
        let mut width = "comfortable".to_owned();
        Harness::builder()
            .with_size(egui::vec2(900., 860.))
            .with_step_dt(frame)
            .build_ui_state(
                move |ui, chat: &mut Chat| {
                    crate::focus::begin(ui.ctx());
                    chat.show(ui, &sessions, &cwd, &mut width, None);
                    crate::terminal::finish_paste_frame(ui.ctx());
                    crate::focus::finish(ui.ctx(), false);
                },
                chat,
            )
    }
}

fn input_plan(request: &Value) -> &String {
    let Value::String(plan) = &request["input"]["plan"] else {
        panic!("{request}")
    };
    plan
}

pub(super) fn until(h: &mut Window, what: &str, ready: impl Fn(&Window) -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !ready(h) {
        assert!(Instant::now() < end, "still waiting: {what}");
        std::thread::sleep(Duration::from_millis(20));
        h.step();
    }
}

pub(super) fn press(h: &mut Window, label: &str) {
    // A card of another height takes some frames to find its place.
    h.run_steps(4);
    until(h, label, |h| {
        h.query_by_label(label)
            .is_some_and(|node| !node.accesskit_node().is_disabled())
    });
    h.get_by_label(label).click();
    h.run_steps(2);
}

pub(super) fn write(h: &mut Window, field: &str, text: &str) {
    h.run_steps(4);
    h.get_by_label(field).click();
    h.run_steps(2);
    h.input_mut().events.push(Event::Text(text.into()));
    h.run_steps(2);
}

pub(super) fn says(h: &Window, text: &str) -> bool {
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
fn an_answer_that_was_begun_is_asked_about_when_ruca_ends() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    let chat = h.state_mut().open_chat_draft(workspace);
    chat.asks.left.words.push("Use the wiki".into());
    let places = crate::unsent::tests::asked(&h);
    assert_eq!(places.len(), 1);
    assert!(places[0].starts_with("Answer to an agent: "), "{places:?}");
    Ok(())
}

#[test]
fn what_is_written_on_a_card_takes_lines_and_outlives_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let plan = f.ask("ExitPlanMode", json!({"plan":"# Plan"}));
    let mut h = f.window(root.path());
    until(&mut h, "the card", |h| says(h, "Review proposed plan"));
    write(&mut h, "Or tell Claude what to change…", "Test it");
    h.key_down_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
    h.run_steps(2);
    // A key that is held was not meant for the card.
    h.key_down(egui::Key::Enter);
    h.run_steps(4);
    assert!(h.query_by_label("Send and keep planning").is_some());
    h.key_up(egui::Key::Enter);
    h.input_mut().events.push(Event::Text("twice".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    until(&mut h, "the answer", |_| f.answer(&plan).is_some());
    assert_eq!(f.answer(&plan), Some(json!({"deny":"Test it\ntwice"})));

    let tool = f.ask("Bash", json!({"command":"ls"}));
    until(&mut h, "the next card", |h| says(h, "Allow Bash?"));
    assert!(!h.state().loses_answer(), "nothing is written");
    write(&mut h, "Or tell Claude what to do instead…", "Use the wiki");
    assert!(h.state().loses_answer());
    f.db.execute("UPDATE turns SET state='interrupted'", [])
        .unwrap();
    until(&mut h, "the notice", |h| {
        h.query_by_label("Add to message").is_some()
    });
    assert!(h.state().loses_answer(), "it is still only here");
    press(&mut h, "Add to message");
    assert_eq!(h.state().composer(), "Use the wiki");
    assert!(!h.state().loses_answer());
    assert_eq!(f.answer(&tool), None);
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

#[test]
fn a_plan_is_read_in_full_answered_from_any_window_and_kept() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let show = |last: &str| {
        let plan = format!("# Move the parser\n\n1. Write it\u{202e}\n2. {last}");
        f.ask(
            "ExitPlanMode",
            json!({"plan":plan,"planFilePath":"/plans/a.md"}),
        )
    };
    let first = show("Ship it");
    let (mut h, mut other) = (f.window(root.path()), f.window(root.path()));
    until(&mut h, "the card", |h| says(h, "Review proposed plan"));
    assert!(says(&h, "Plan file: /plans/a.md"));
    // Markdown, not its marks, and nothing hidden.
    assert!(says(&h, "Move the parser") && !says(&h, "# Move the parser"));
    assert!(says(&h, "Write it⟨U+202E⟩"));
    assert!(
        h.query_by_label("Allow for the rest of this turn")
            .is_none()
    );
    write(&mut h, "Or tell Claude what to change…", "Test it");
    press(&mut h, "Send and keep planning");
    until(&mut h, "the answer", |_| f.answer(&first).is_some());
    assert_eq!(f.answer(&first), Some(json!({"deny":"Test it"})));

    let second = show("Test it");
    until(&mut other, "the next plan", |h| {
        says(h, "You asked Claude to keep planning: Test it")
    });
    press(&mut other, "Approve plan");
    until(&mut other, "the answer", |_| f.answer(&second).is_some());
    assert_eq!(f.answer(&second), Some(json!("once")));
    until(&mut h, "the answer", |h| {
        says(h, "You approved the plan") && h.query_by_label("Approve plan").is_none()
    });
    assert!(!says(&h, "Move the parser"));
    h.run_steps(4);
    h.query_all_by_label("Show plan").last().unwrap().click();
    h.run_steps(4);
    assert!(says(&h, "Move the parser") && says(&h, "Test it"));
    Ok(())
}

#[test]
fn a_codex_card_offers_what_codex_takes_and_its_words_become_a_message() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::of(root.path(), Provider::Codex)?;
    let command = f.codex(
        json!({"method":"item/commandExecution/requestApproval","params":{
        "command":"ls","cwd":"/work","reason":"To look","additionalPermissions":{"network":{"enabled":true}}}}),
    );
    let more = f.codex(
        json!({"method":"item/permissions/requestApproval","params":{
        "cwd":"/work","permissions":{"network":{"enabled":true}}}}),
    );
    let last = f.codex(
        json!({"method":"item/commandExecution/requestApproval","params":{"command":"pwd"}}),
    );
    let mut h = f.window(root.path());
    let hint = "Or tell Codex what to do instead…";
    until(&mut h, "the command", |h| says(h, "Allow this command?"));
    for text in ["ls", "/work", "Reason: To look", "network access"] {
        assert!(says(&h, text), "{text}");
    }
    assert!(
        h.query_by_label("Allow for the rest of this turn")
            .is_none()
    );
    press(&mut h, "Allow");
    until(&mut h, "the permissions", |h| {
        says(h, "Allow more permissions?")
    });
    assert_eq!(f.answer(&command), Some(json!("once")));
    assert!(h.query_by_label("Allow").is_none());
    write(&mut h, hint, "Work without it");
    press(&mut h, "Deny and send");
    until(&mut h, "the answer", |_| f.answer(&more).is_some());
    assert_eq!(f.answer(&more), Some(json!({"deny":null})));
    until(&mut h, "the queue", |h| says(h, "Work without it"));
    until(&mut h, "the last card", |h| says(h, "pwd"));
    write(&mut h, hint, "Look yourself");
    f.db.execute("UPDATE turns SET state='interrupted'", [])
        .unwrap();
    until(&mut h, "the notice", |h| {
        h.query_by_label("Add to message").is_some()
    });
    press(&mut h, "Add to message");
    assert_eq!(h.state().composer(), "Look yourself");
    assert_eq!(f.answer(&last), None);
    let queue = f.sessions.chats()?.queue_list(f.id)?;
    assert_eq!((queue.len(), &*queue[0].prompt), (1, "Work without it"));
    Ok(())
}

#[test]
fn a_copilot_card_shows_the_command_and_offers_one_time_only() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let item = f.ask("this command", json!({}));
    let request = json!({"method":"session/request_permission","params":{
        "toolCall":{"title":"Tidy\u{202e} up","kind":"execute","rawInput":{"command":"rm -r build"}},
        "options":[{"optionId":"a","kind":"allow_once"},{"optionId":"b","kind":"allow_always"},
            {"optionId":"c","kind":"reject_once"}]}});
    f.db.execute(
        "UPDATE chat_asks SET request=? WHERE item=?",
        [&request.to_string(), &item],
    )
    .unwrap();
    let mut h = f.window(root.path());
    until(&mut h, "the card", |h| says(h, "Allow this command?"));
    assert!(says(&h, "Tidy⟨U+202E⟩ up") && says(&h, "rm -r build"));
    let absent = "Allow for the rest of this turn";
    assert!(h.query_by_label(absent).is_none());
    assert!(h.query_by_label("Deny and send").is_some());
    press(&mut h, "Allow");
    until(&mut h, "the row", |h| says(h, "You allowed this command"));
    assert_eq!(f.answer(&item), Some(json!("once")));
    Ok(())
}

#[test]
fn an_opencode_card_takes_words_and_only_the_answers_a_question_allows() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::of(root.path(), Provider::OpenCode)?;
    let command = f.codex(json!({"method":"permission.asked","params":{
        "id":"per_1","permission":"bash","metadata":{"command":"rm -r build"}}}));
    let choices =
        json!([{"label":"One","description":"The first"},{"label":"Two","description":""}]);
    let question = f.codex(
        json!({"method":"question.asked","params":{"id":"que_1","questions":[
        {"question":"Which?","header":"W","options":choices,"custom":false},
        {"question":"What else?","header":"E","options":choices,"multiple":true}]}}),
    );
    let mut h = f.window(root.path());
    until(&mut h, "the card", |h| says(h, "Allow this command?"));
    let hint = "Or tell OpenCode what to do instead…";
    write(&mut h, hint, "Keep the logs");
    press(&mut h, "Deny and send");
    until(&mut h, "the question", |h| says(h, "Which?"));
    assert_eq!(f.answer(&command), Some(json!({"deny":"Keep the logs"})));
    assert!(says(&h, "The first"));
    for absent in ["Type your answer", "Other"] {
        assert!(h.query_by_label(absent).is_none(), "{absent}");
    }
    press(&mut h, "Two");
    press(&mut h, "One");
    write(&mut h, "Type your answer", "A demo");
    press(&mut h, "Submit");
    until(&mut h, "the answer", |_| f.answer(&question).is_some());
    assert_eq!(
        f.answer(&question).unwrap()["picked"],
        json!([{"options":[1],"other":""},{"options":[0],"other":"A demo"}])
    );
    Ok(())
}

#[test]
fn a_plan_that_waits_for_an_answer_can_be_quoted() -> io::Result<()> {
    use crate::chat::selection::tests::{add, places, select};
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    f.ask(
        "ExitPlanMode",
        json!({"plan": "First we look.\n\nThen we leap."}),
    );
    let mut h = f.window(root.path());
    until(&mut h, "the plan", |h| {
        !places(h, "Then we leap.").is_empty()
    });
    h.run_steps(6);
    select(&mut h, "we look", "we leap");
    add(&mut h);
    assert_eq!(h.state().prompt, "> we look.\n> \n> Then we leap\n\n");
    Ok(())
}
