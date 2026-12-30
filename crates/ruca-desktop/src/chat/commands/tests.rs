use super::*;
use egui::{Event, Key};
use egui_kittest::{Harness, kittest::Queryable};
use rusqlite::{Connection, params};
use std::{path::Path, time::Duration};

type Window = Harness<'static, Chat>;

/// A chat with one finished turn, resumed by `thread`.
fn chat(root: &Path, provider: Provider) -> io::Result<(Store, Uuid, Connection)> {
    let sessions = Store::at(&root.join("profile"))?;
    let id = sessions.chats()?.create(root, provider)?;
    let db = Connection::open(root.join("profile/sessions/chats.sqlite3")).unwrap();
    db.execute("UPDATE chats SET thread=?", [Uuid::new_v4().to_string()])
        .unwrap();
    turn(&db, id, "completed");
    Ok((sessions, id, db))
}

fn turn(db: &Connection, id: Uuid, state: &str) {
    db.execute(
        "INSERT INTO turns(chat,session,prompt,answer,state,created,finished) VALUES(?,?,'go','done',?,1,2)",
        params![id.to_string(), Uuid::new_v4().to_string(), state],
    )
    .unwrap();
}

fn window(sessions: &Store, root: &Path, mut chat: Chat, provider: Provider) -> Window {
    let (store, cwd) = (sessions.clone(), root.to_owned());
    chat.providers = Some(vec![provider]);
    chat.focus_composer = true;
    let mut width = "comfortable".to_owned();
    let mut h = Harness::builder()
        .with_size(egui::vec2(820.0, 700.0))
        .build_ui_state(
            move |ui, chat: &mut Chat| {
                chat.show(ui, &store, &cwd, &mut width, None);
            },
            chat,
        );
    h.run_steps(4);
    h
}

fn send(h: &mut Window, text: &str) {
    h.input_mut().events.push(Event::Text(text.into()));
    crate::job::calm::settle(h);
    h.key_press(Key::Enter);
    h.run_steps(3);
}

fn names(chat: &Chat, agent: Provider, busy: bool) -> Vec<&'static str> {
    chat.commands(agent, busy, true)
        .iter()
        .map(|row| row.name)
        .collect()
}

#[test]
fn only_what_the_chat_can_run_is_offered() {
    let mut chat = Chat::of(Uuid::new_v4());
    chat.pinned = false;
    chat.thread = Some("thread".into());
    chat.plan.chat = Some(false);
    assert_eq!(
        names(&chat, Provider::Claude, false),
        [
            "new",
            "model",
            "effort",
            "permissions",
            "clear",
            "compact",
            "init",
            "review",
            "context",
            "goal",
            "plan",
            "mcp",
            "resume"
        ]
    );
    // Claude's own commands wait in the queue like a message.
    assert_eq!(
        names(&chat, Provider::Claude, true),
        [
            "new", "compact", "init", "review", "context", "plan", "mcp", "resume"
        ]
    );
    chat.model = Some("gpt-5.6-sol".into());
    chat.plan.chat = None;
    assert_eq!(
        names(&chat, Provider::Codex, false),
        [
            "new",
            "model",
            "effort",
            "permissions",
            "clear",
            "goal",
            "mcp",
            "resume"
        ]
    );
    assert_eq!(
        names(&chat, Provider::OpenCode, false),
        ["new", "model", "clear", "goal", "resume"]
    );
    // It can go back, but not be forked.
    chat.rewind.offered = true;
    assert_eq!(
        names(&chat, Provider::OpenCode, false),
        ["new", "model", "clear", "goal", "resume", "rewind-files"]
    );
    assert!(names(&chat, Provider::Codex, false).contains(&"fork"));
    // Nothing said yet, so nothing to clear, compact or leave.
    let chat = Chat::default();
    assert_eq!(
        names(&chat, Provider::Claude, false),
        [
            "model",
            "effort",
            "permissions",
            "init",
            "review",
            "goal",
            "plan",
            "resume"
        ]
    );
}

#[test]
fn clear_starts_the_next_turn_fresh_and_sends_nothing() -> io::Result<()> {
    for (provider, rewound) in [
        (Provider::Claude, false),
        (Provider::Codex, false),
        (Provider::Claude, true),
    ] {
        let root = tempfile::tempdir()?;
        let (sessions, id, db) = chat(root.path(), provider)?;
        if rewound {
            db.execute_batch(
                "INSERT INTO chat_rewinds SELECT id,thread,'a message' FROM chats;
                 UPDATE chats SET thread=NULL;",
            )
            .unwrap();
        }
        let mut h = window(&sessions, root.path(), Chat::of(id), provider);
        send(&mut h, "/clear");
        for _ in 0..200 {
            if !h.state().commands.clearing() && h.query_by_label("Context cleared").is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            h.run_steps(2);
        }
        h.get_by_label("Context cleared");
        assert_eq!(h.state().composer(), "");
        assert_eq!(h.state().error, None);
        let chats = sessions.chats()?;
        assert_eq!(chats.thread(id)?, None);
        assert_eq!(chats.pending_fork(id)?, None);
        assert_eq!(chats.history(id, None, 5)?.len(), 1);
        assert!(chats.queue_list(id)?.is_empty());
        // A second one has nothing to clear, and says so.
        send(&mut h, "/clear");
        assert_eq!(
            h.state().error.as_deref(),
            Some("This chat has no context to clear.")
        );
        assert_eq!(chats.history(id, None, 5)?.len(), 1);
    }
    Ok(())
}

#[test]
fn a_command_that_cannot_run_keeps_the_draft_and_is_never_queued() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (sessions, id, _db) = chat(root.path(), Provider::Claude)?;
    let mut h = window(&sessions, root.path(), Chat::of(id), Provider::Claude);
    send(&mut h, "/clear and fix the tests");
    assert_eq!(h.state().composer(), "/clear and fix the tests");
    assert!(h.state().error.as_ref().unwrap().contains("on its own"));
    assert!(sessions.chats()?.thread(id)?.is_some());

    let ctx = h.ctx.clone();
    let chat = h.state_mut();
    chat.prompt = "/clear".into();
    assert!(chat.run_command(&ctx, &sessions, Provider::Claude, true, true));
    let chat = h.state();
    assert_eq!(chat.composer(), "/clear");
    assert!(
        chat.error
            .as_ref()
            .unwrap()
            .starts_with("Wait for the agent")
    );
    assert!(!chat.commands.clearing());
    assert!(sessions.chats()?.queue_list(id)?.is_empty());
    Ok(())
}

#[test]
fn a_clear_reviewed_before_another_window_s_turn_is_refused() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (sessions, id, db) = chat(root.path(), Provider::Claude)?;
    let mut chat = Chat::of(id);
    chat.load(&sessions, root.path())?;
    turn(&db, id, "completed");
    let ctx = egui::Context::default();
    chat.prompt = "/clear".into();
    assert!(chat.run_command(&ctx, &sessions, Provider::Claude, false, true));
    let until = std::time::Instant::now() + Duration::from_secs(90);
    while chat.commands.clearing() {
        assert!(std::time::Instant::now() < until, "/clear never ended");
        std::thread::sleep(Duration::from_millis(5));
        chat.poll_clear(&ctx);
    }
    assert!(chat.error.as_ref().unwrap().contains("another window"));
    assert!(sessions.chats()?.thread(id)?.is_some());
    // On an earlier page the latest turn was not seen at all.
    chat.before = Some(2);
    chat.load(&sessions, root.path())?;
    chat.prompt = "/clear".into();
    assert!(chat.run_command(&ctx, &sessions, Provider::Claude, false, true));
    assert!(!chat.commands.clearing());
    assert!(chat.error.as_ref().unwrap().contains("latest message"));
    assert_eq!(chat.composer(), "/clear");
    Ok(())
}

#[test]
fn the_picker_lists_commands_first_and_opens_their_menus() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (sessions, id, _db) = chat(root.path(), Provider::Codex)?;
    sessions
        .chats()?
        .options(id, Some(Some("gpt-5.6-sol".into())), None)?;
    for (typed, row, shown) in [
        (
            "/mo",
            "/model Choose the model and reasoning effort",
            "Default model",
        ),
        ("/eff", "/effort Choose reasoning effort", "Default effort"),
        (
            "/perm",
            "/permissions Choose what Codex is allowed to do",
            "Accept edits",
        ),
    ] {
        let mut h = window(&sessions, root.path(), Chat::of(id), Provider::Codex);
        h.input_mut().events.push(Event::Text(typed.into()));
        h.run_steps(3);
        assert!(h.query_by_label(shown).is_none(), "{typed}");
        h.get_by_label(row);
        h.key_press(Key::Enter);
        h.run_steps(4);
        h.get_by_label(shown);
        assert_eq!(h.state().composer(), "", "{typed}");
    }
    assert_eq!(sessions.chats()?.history(id, None, 5)?.len(), 1);
    Ok(())
}

#[test]
fn a_command_opens_the_model_search_ready_to_type_in() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (sessions, id, _db) = chat(root.path(), Provider::Claude)?;
    let mut h = window(&sessions, root.path(), Chat::of(id), Provider::Claude);
    send(&mut h, "/model");
    h.input_mut().events.push(Event::Text("son".into()));
    h.run_steps(3);
    assert_eq!(h.state().model_query, "son");
    assert_eq!(h.state().composer(), "");
    h.get_by_label("Sonnet");
    assert!(h.query_by_label("Haiku").is_none());
    Ok(())
}

#[test]
fn a_goal_command_sends_its_words_as_the_goal() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (sessions, id, _db) = chat(root.path(), Provider::Claude)?;
    let mut h = window(&sessions, root.path(), Chat::of(id), Provider::Claude);
    let key = egui::Id::new("capture-chat-submission");
    h.ctx
        .data_mut(|d| d.insert_temp::<Vec<egui::Id>>(key, vec![]));
    let sent = |h: &Window| h.ctx.data(|d| d.get_temp::<Vec<egui::Id>>(key)).unwrap();
    send(&mut h, "/goal");
    assert!(h.state().goal_mode && sent(&h).is_empty());
    h.state_mut().goal_mode = false;
    send(&mut h, "/goal ship the release");
    assert!(h.state().goal_mode);
    assert_eq!(h.state().composer(), "ship the release");
    assert_eq!(sent(&h).len(), 1);
    // A long paste is part of the goal's words, and alone it waits for the owner to send it.
    let ctx = h.ctx.clone();
    let long = "g".repeat(40 * 1024);
    for (command, sends, goal) in [
        ("/goal", false, long.clone()),
        ("/goal ship", true, format!("ship\n\n{long}")),
    ] {
        let chat = h.state_mut();
        chat.goal_mode = false;
        chat.prompt = command.into();
        assert!(chat.documents.paste(&long, ""));
        let done = chat.run_command(&ctx, &sessions, Provider::Claude, false, true);
        assert_eq!((done, chat.composer()), (!sends, goal.as_str()));
        assert!(chat.documents.is_empty());
    }
    // `/goal clear` leaves the goal instead of naming one "clear".
    let chats = sessions.chats()?;
    chats.options(id, None, Some(Some("ship".into())))?;
    h.state_mut().prompt = "/goal clear".into();
    assert!(
        h.state_mut()
            .run_command(&ctx, &sessions, Provider::Claude, false, true)
    );
    assert!(!h.state().goal_mode);
    assert_eq!(chats.options(id, None, None)?.goal, None);
    Ok(())
}

#[test]
fn a_command_of_the_agent_or_a_picked_skill_goes_to_the_agent() {
    let mut chat = Chat::of(Uuid::new_v4());
    for (text, agent, own) in [
        ("/clear", Provider::OpenCode, true),
        ("/CLEAR", Provider::Claude, true),
        ("/compact", Provider::Claude, false),
        ("/effort", Provider::Claude, true),
        ("/effort high", Provider::Gemini, false),
        ("/permissions", Provider::OpenCode, false),
        ("/clearing", Provider::Claude, false),
        ("/new/path", Provider::Claude, false),
        ("clear", Provider::Claude, false),
        ("/plan the move", Provider::Claude, true),
        ("/plan", Provider::Codex, false),
    ] {
        chat.prompt = text.into();
        assert_eq!(chat.own_command(agent).is_some(), own, "{text}");
    }
    chat.commands.skill = Some("clear".into());
    chat.prompt = "/clear the cache".into();
    assert!(chat.own_command(Provider::Claude).is_none());
}

#[test]
fn resume_opens_the_session_history_searched_for_its_words() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    h.state_mut().right_sidebar_open = false;
    let chat = h.state_mut().open_chat_draft(path);
    chat.prompt = "/resume login bug".into();
    chat.focus_composer = true;
    h.run_steps(3);
    h.key_press(Key::Enter);
    h.run_steps(3);
    let app = h.state();
    assert!(app.right_sidebar_open);
    assert!(app.activity == crate::right_sidebar::Activity::Agents);
    assert_eq!(app.agent_search, "login bug");
    assert!(app.sessions.chats()?.list()?.is_empty());
    Ok(())
}
