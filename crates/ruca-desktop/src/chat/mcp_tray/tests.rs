use super::*;
use crate::chat::Chat;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::{Store, Uuid};
use rusqlite::{Connection, params};
use serde_json::json;
use std::{io, path::Path};

type Window = Harness<'static, Chat>;

fn window(sessions: &Store, root: &Path, id: Uuid, agent: Provider) -> Window {
    let (store, cwd) = (sessions.clone(), root.to_owned());
    let mut chat = Chat::of(id);
    chat.providers = Some(vec![agent]);
    let mut width = "comfortable".to_owned();
    let show = move |ui: &mut egui::Ui, chat: &mut Chat| {
        chat.show(ui, &store, &cwd, &mut width, None);
    };
    let mut h = Harness::builder()
        .with_size(vec2(900.0, 700.0))
        .build_ui_state(show, chat);
    h.run_steps(4);
    h
}

/// Reads the store again, as the pane does every 700 ms.
fn reload(h: &mut Window) {
    h.state_mut().updated = None;
    h.run_steps(3);
}

fn run(h: &mut Window, sessions: &Store, agent: Provider) -> bool {
    h.state_mut().prompt = "/mcp".into();
    let ctx = h.ctx.clone();
    let ran = h.state_mut().run_command(&ctx, sessions, agent, true, true);
    h.run_steps(3);
    ran
}

fn turn(db: &Connection, chat: Uuid, state: &str, servers: serde_json::Value) {
    let (chat, session) = (chat.to_string(), Uuid::new_v4().to_string());
    db.execute(
        "INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,'go','done',?,1)",
        params![chat, session, state],
    )
    .unwrap();
    if servers.is_array() {
        db.execute(
            "INSERT OR REPLACE INTO chat_mcp_servers(chat,turn,servers) VALUES(?,?,?)",
            params![chat, session, servers.to_string()],
        )
        .unwrap();
    }
}

#[test]
fn slash_mcp_shows_what_the_agent_said_of_its_servers() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = Store::at(&root.path().join("profile"))?;
    let id = sessions.chats()?.create(root.path(), Provider::Claude)?;
    let db = Connection::open(root.path().join("profile/sessions/chats.sqlite3")).unwrap();
    let mut h = window(&sessions, root.path(), id, Provider::Claude);
    assert!(h.query_by_label("MCP servers").is_none());
    assert!(run(&mut h, &sessions, Provider::Claude));
    assert_eq!(h.state().composer(), "");
    h.get_by_label("MCP servers");
    h.get_by_label("· Connect when you send your next message");

    let server = |name: &str, status: &str, source: &str, tools: Option<u8>| {
        json!({"name":name,"status":status,"source":source,"tools":tools,
            "error":(status == "Failed").then_some("connection refused")})
    };
    let servers = json!([
        server("probe", "NeedsSignIn", "project", None),
        server("postgres", "Failed", "project", None),
        server("Linear", "Connected", "claudeai", Some(70)),
        server("slow", "Connecting", "dynamic", None),
    ]);
    turn(&db, id, "completed", servers);
    reload(&mut h);
    for text in [
        "· 1 connected",
        "· 1 needs sign-in",
        "· 1 failed",
        "Project",
        "claude.ai",
        "probe",
        "70 tools",
        "Failed: connection refused",
        "Not connected before the turn ended",
    ] {
        h.get_by_label(text);
    }
    turn(&db, id, "completed", serde_json::Value::Null);
    reload(&mut h);
    assert!(h.query_by_label("70 tools").is_none());
    h.get_by_label("· Nothing reported for the last message");
    turn(&db, id, "completed", json!([]));
    reload(&mut h);
    h.get_by_label("· None set up for this chat");
    h.get_by_label("Close MCP servers").click();
    h.run_steps(3);
    assert!(h.query_by_label("MCP servers").is_none());

    // Another conversation starts with it closed.
    assert!(run(&mut h, &sessions, Provider::Claude));
    let other = sessions.chats()?.create(root.path(), Provider::Claude)?;
    h.state_mut().open(other);
    h.run_steps(3);
    assert!(h.query_by_label("MCP servers").is_none());
    Ok(())
}

#[test]
fn an_agent_that_says_nothing_of_its_servers_has_no_tray() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = Store::at(&root.path().join("profile"))?;
    let id = sessions.chats()?.create(root.path(), Provider::Gemini)?;
    let mut h = window(&sessions, root.path(), id, Provider::Gemini);
    let gemini = h.state().commands(Provider::Gemini, false, true);
    assert!(gemini.iter().all(|row| row.name != "mcp"));
    // It goes to the agent as it was typed.
    assert!(!run(&mut h, &sessions, Provider::Gemini));
    assert!(h.query_by_label("MCP servers").is_none());

    let used = |status| Server {
        name: "docs".into(),
        status,
        source: None,
        tools: None,
        error: None,
    };
    let told = [used(Status::Used)];
    assert_eq!(
        summary(Some(&told), false, true),
        [("1 used".into(), false)]
    );
    assert_eq!(
        status(&used(Status::Connecting), Provider::Codex, true),
        "Connecting…"
    );
    Ok(())
}
