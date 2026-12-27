use super::*;
use crate::chat::{
    Chat, HISTORY_PAGE, Provider, Workspace, appearance,
    edit_cards::tests::{PATCH, edit},
    egui, step_line,
};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::{Store, Uuid, chat::edits::Kind};
use rusqlite::{Connection, params};
use std::{io, path::Path};

fn step(action: &str, started_ms: Option<u64>, ended_ms: Option<u64>) -> Step {
    Step {
        action: action.into(),
        target: format!("{action} target"),
        started_ms,
        ended_ms,
        ..Step::default()
    }
}

#[test]
fn a_verb_claims_only_what_is_so() {
    for (action, doing, tried) in [
        ("Read", "Reading", "Tried to read"),
        ("Edited", "Editing", "Tried to edit"),
        ("Wrote", "Editing", "Tried to edit"),
        ("Ran", "Running", "Tried to run"),
        ("Searched", "Searching", "Tried to search"),
        ("Fetched", "Fetching", "Tried to fetch"),
        ("Other", "Other", "Other"),
    ] {
        let open = step(action, Some(1), None);
        assert_eq!((verb(&open, true), verb(&open, false)), (doing, tried));
        let mut done = step(action, Some(1), Some(2));
        assert_eq!(verb(&done, true), action);
        done.failed = true;
        let failed = if action == "Ran" { "Ran" } else { tried };
        assert_eq!(verb(&done, false), failed);
        // Kept before times were, it reads as it did, also while a turn runs.
        assert_eq!(verb(&step(action, None, None), true), action);
    }
    // A tool of an MCP server is called, whatever its agent names it.
    let mut call = step("mcp__a__b", None, None);
    assert_eq!(verb(&call, true), "Called");
    call.started_ms = Some(1);
    let said = (verb(&call, true), verb(&call, false));
    assert_eq!(said, ("Calling", "Tried to call"));
}

#[test]
fn times_are_the_stored_ones_and_never_made_up() {
    let clock = |start, end, live| clock(&step("Read", start, end), live, 90_000);
    assert_eq!(clock(Some(1_000), Some(1_340), false).unwrap(), "340ms");
    assert_eq!(clock(Some(1_000), Some(73_999), true).unwrap(), "1m 12s");
    assert_eq!(clock(Some(78_000), None, true).unwrap(), "12s");
    assert_eq!(clock(Some(89_500), None, true), None);
    // Cut off with its turn, it counts no further, and one never seen to start has no time.
    assert_eq!(clock(Some(1_000), None, false), None);
    assert_eq!(clock(None, Some(5_000), true), None);
    // A clock set back gives nothing below zero.
    assert_eq!(clock(Some(5_000), Some(4_000), false).unwrap(), "0ms");
    let thought = |start, end| thought(&step(THOUGHT, start, end), true);
    assert_eq!(thought(Some(1_000), Some(13_400)), "Thought for 12s");
    assert_eq!(thought(Some(1_000), Some(1_200)), "Thought for 1s");
    assert_eq!(thought(None, Some(1_200)), "Thought");
    assert_eq!(thought(Some(1_000), None), "Thinking");
    // OpenCode 2 tells no times, and tells it whole.
    assert_eq!(thought(None, None), "Thought");
    let open = step(THOUGHT, Some(1), None);
    assert!(listed(&open, true) && !listed(&open, false));
    assert!(!listed(&step(THOUGHT, Some(1), Some(2)), true));
}

/// As the database holds it.
fn retry(cause: &str, tries: Option<(u64, u64)>, next_ms: Option<u64>) -> serde_json::Value {
    serde_json::json!({"cause":cause,"tries":tries,"next_ms":next_ms,"said":"429 rate limit",
        "told_ms":0})
}

#[test]
fn a_wait_reads_in_orca_s_words_and_counts_down() {
    let line = |cause, tries, next_ms| {
        let retry = serde_json::from_value(retry(cause, tries, next_ms)).unwrap();
        waits(&retry, 100_000)
    };
    let tries = Some((2, 10));
    for (said, told) in [
        (
            line("rate_limited", tries, Some(103_001)),
            "Rate limited · retrying in 4s (2/10)",
        ),
        (
            line("server_busy", None, Some(172_000)),
            "Server busy · retrying in 1m 12s",
        ),
        // The time has come, or was not told.
        (
            line("server_busy", tries, Some(100_000)),
            "Server busy · retrying (2/10)",
        ),
        (line("failed", None, None), "Request failed · retrying"),
    ] {
        assert_eq!(said, told);
    }
}

#[test]
fn the_running_turn_says_that_its_agent_waits_until_it_goes_on() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let id = store.chats()?.create(root.path(), Provider::Claude)?;
    let db = Connection::open(root.path().join("profile/sessions/chats.sqlite3")).unwrap();
    let turn = Uuid::new_v4().to_string();
    // It begins in the future, so that nobody misses its worker.
    db.execute(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'go','running',4102444800000)",
        [&id.to_string(), &turn],
    )
    .unwrap();
    let wait = |next_ms| {
        let retry = retry("rate_limited", Some((1, 5)), Some(next_ms)).to_string();
        let wait = "INSERT OR REPLACE INTO chat_turn_retries(session,retry) VALUES(?,?)";
        db.execute(wait, [&turn, &retry]).unwrap();
    };
    wait(4_102_444_800_000);
    let mut chat = Chat::of(id);
    chat.providers = Some(vec![Provider::Claude]);
    let (cwd, mut width) = (root.path().to_owned(), "comfortable".to_owned());
    let mut h = Harness::builder()
        .with_size(egui::vec2(820., 600.))
        .build_ui_state(
            move |ui, chat: &mut Chat| chat.show(ui, &store, &cwd, &mut width, None),
            chat,
        );
    h.run_steps(4);
    let waits = |text: Option<String>| {
        text.is_some_and(|t| t.starts_with("Rate limited · retrying in ") && t.ends_with(" (1/5)"))
    };
    let line = h.query_all_by(|node| waits(node.value())).next();
    let line = line.unwrap().rect();
    assert!(h.query_by_label_contains("Working for").is_none());
    let over = egui::Event::PointerMoved(line.center());
    h.input_mut().events.push(over);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while h.query_by_label("429 rate limit").is_none() {
        assert!(std::time::Instant::now() < until, "no reason is shown");
        h.run_steps(4);
    }
    // It asked again long ago, or went on.
    let long_ago = || wait(1);
    let went_on = || db.execute_batch("DELETE FROM chat_turn_retries").unwrap();
    for over in [&long_ago as &dyn Fn(), &went_on] {
        over();
        h.state_mut().updated = None;
        h.run_steps(4);
        h.get_by_label_contains("Working for");
        assert!(h.query_by_label_contains("Rate limited").is_none());
    }
    Ok(())
}

#[test]
fn a_running_line_shows_its_clock_without_asking_for_frames() {
    // Over an hour ago, so the seconds do not matter.
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as u64;
    let line = |live| {
        let mut long = step("Ran", Some(now - 3_700_000), None);
        long.target = "cargo test ".repeat(40);
        let mut h = Harness::builder()
            .with_size(egui::vec2(400., 100.))
            .build_ui(move |ui| {
                step_line(ui, &long, live, Path::new("/w"), &mut Default::default());
            });
        h.run();
        h
    };
    let h = line(true);
    h.get_by_label("Running");
    // It stays in view beside a long command.
    let clock = h.get_by_label_contains("1h 1m ").rect();
    assert!(clock.right() <= 400., "{clock:?}");
    let delay = h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    assert_eq!(delay, std::time::Duration::MAX);
    let h = line(false);
    h.get_by_label("Tried to run");
    assert!(h.query_by_label_contains("1h ").is_none());
}

#[test]
fn a_cleared_context_is_marked_and_the_changed_files_can_be_hidden() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let id = store.chats()?.create(root.path(), Provider::Claude)?;
    let db = Connection::open(root.path().join("profile/sessions/chats.sqlite3")).unwrap();
    let steps = serde_json::to_string(&[edit("a.rs", Kind::Edited, PATCH)])?;
    for steps in [steps.as_str(), "[]"] {
        db.execute(
            "INSERT INTO turns(chat,session,prompt,answer,state,created,finished,steps)
             VALUES(?,?,'go','done','completed',1,2001,?)",
            params![id.to_string(), Uuid::new_v4().to_string(), steps],
        )
        .unwrap();
    }
    db.execute("UPDATE chats SET thread=?", [Uuid::new_v4().to_string()])
        .unwrap();
    let version = store.chats()?.chat_context(id)?.version.unwrap();
    let mut chat = Chat::of(id);
    chat.providers = Some(vec![Provider::Claude]);
    let (cwd, sessions) = (root.path().to_owned(), store.clone());
    let mut h = Harness::builder()
        .with_size(egui::vec2(820., 900.))
        .build_ui_state(
            move |ui, (chat, changed_files): &mut (Chat, bool)| {
                let workspace = Workspace {
                    active: true,
                    drafts: None,
                    changed_files: *changed_files,
                    behavior: Default::default(),
                    pictures: None,
                    peers: &[],
                    cwd: &cwd,
                    files: None,
                };
                let mut width = "comfortable".to_owned();
                let mut look = appearance::Preferences::default();
                chat.show_styled(ui, &sessions, workspace, &mut width, &mut look, None);
            },
            (chat, true),
        );
    h.run_steps(4);
    h.get_by_label("a.rs");
    assert!(h.query_by_label("Context cleared").is_none());
    store
        .chats()?
        .clear_chat_context(id, &version, Uuid::new_v4())?;
    let marked: Vec<_> = store.chats()?.history(id, None, HISTORY_PAGE)?;
    assert_eq!(
        marked.iter().map(|t| t.context_cleared).collect::<Vec<_>>(),
        [false, true]
    );
    h.state_mut().0.updated = None;
    h.state_mut().1 = false;
    h.run_steps(4);
    h.get_by_label("Context cleared");
    assert!(h.query_by_label("a.rs").is_none());
    Ok(())
}

#[test]
fn the_changed_files_are_listed_until_the_setting_is_turned_off() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    assert!(h.state().settings.chat_changed_files);
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, None);
    h.run_steps(3);
    h.get_by_label("Chat").click();
    h.run_steps(4);
    h.get_by_label("File changes per turn").click();
    h.run_steps(2);
    assert!(!h.state().settings.chat_changed_files);
    Ok(())
}
