use super::*;
use crate::{
    Desktop, Store, configure_style,
    split::Split,
    tabs::{Tab, Tabs},
};
use egui::accesskit::Role;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_sessions::{
    Uuid,
    chat::{
        Provider,
        mentions::{Mention, Target, notes},
    },
};
use rusqlite::{Connection, params};
use std::{fs, path::PathBuf, time::Duration};

type Window = Harness<'static, Desktop>;

fn window(root: &Path) -> io::Result<(Desktop, PathBuf)> {
    let project = root.join("project");
    fs::create_dir(&project)?;
    let store = Store::new(root.join("state"));
    store.add(&project)?;
    let mut app = Desktop::new(store)?;
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    app.settings.tab_order_recent = false;
    let path = app.workspace.clone().unwrap();
    Ok((app, path))
}

fn paint(app: Desktop) -> Window {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1560., 820.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    crate::job::calm::settle(&mut h);
    h
}

// Use the real launch/attachment schema but hold the worker lock ourselves.
// Passing a directory as the worker guarantees no client can start, even on
// developer machines with an agent installed. Inspect the exact queued bytes.
struct Fixture {
    id: Uuid,
    source: TerminalChat,
    db: Connection,
    chats: Connection,
    _owner: fs::File,
}

impl Fixture {
    fn new(app: &Desktop, path: &Path) -> io::Result<Self> {
        Self::of(Provider::Codex, app, path)
    }

    fn of(provider: Provider, app: &Desktop, path: &Path) -> io::Result<Self> {
        let sessions = &app.sessions;
        let profile = app.store.profile_dir().join("sessions");
        let chat = sessions.chats()?.create(path, provider)?;
        let thread = Uuid::new_v4().to_string();
        let source = TerminalChat::new(chat, provider, &thread).unwrap();
        let chats = Connection::open(profile.join("chats.sqlite3")).unwrap();
        chats
            .execute(
                "UPDATE chats SET thread=? WHERE id=?",
                params![thread, chat.to_string()],
            )
            .unwrap();
        let mention = Mention::new("Parser", Target::Chat(chat), "ruca-session").unwrap();
        let prompt = format!("Ask @\"Parser\"{}", notes(&[mention]));
        chats.execute("INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,?,?,'completed',1)",
            params![chat.to_string(),Uuid::new_v4().to_string(),prompt,"saved answer"]).unwrap();
        let old = sessions.list()?;
        assert!(sessions.start_chat_terminal(path, source, path).is_err());
        let id = sessions
            .list()?
            .into_iter()
            .find(|entry| !old.iter().any(|old| old.id == entry.id))
            .unwrap()
            .id;
        let root = profile.join(id.to_string());
        let owner = fs::File::options()
            .read(true)
            .write(true)
            .open(root.join("owner.lock"))?;
        owner.lock()?;
        let db = Connection::open(root.join("session.sqlite3")).unwrap();
        db.execute("UPDATE terminal_chat SET ready=2", []).unwrap();
        db.execute("UPDATE session SET state='running',error=NULL,stop=0", [])
            .unwrap();
        assert_eq!(
            sessions.open(id)?.info()?.state,
            ruca_sessions::State::Running
        );
        Ok(Self {
            id,
            source,
            db,
            chats,
            _owner: owner,
        })
    }

    fn terminal(&self, app: &Desktop, name: &str) -> io::Result<Terminal> {
        let mut pane = Terminal::attach(app.sessions.open(self.id)?)?;
        pane.name = Some(name.to_owned());
        Ok(pane)
    }

    fn input(&self) -> Vec<u8> {
        self.db
            .prepare("SELECT data FROM input ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get::<_, Vec<u8>>(0))
            .unwrap()
            .flat_map(Result::unwrap)
            .collect()
    }

    fn pane<'a>(&self, h: &'a Window) -> &'a Terminal {
        let app = h.state();
        app.benches[app.workspace.as_ref().unwrap()]
            .terminals()
            .flat_map(|split| split.leaves())
            .find(|t| t.id() == self.id)
            .unwrap()
    }
}

fn click(h: &mut Window, label: &str) {
    h.get_all_by_role_and_label(Role::Button, label)
        .find(|node| !node.accesskit_node().is_disabled())
        .expect("an enabled action")
        .click();
    h.run_steps(4);
}

fn text(h: &mut Window, input: &str) {
    h.input_mut().events.push(egui::Event::Text(input.into()));
    h.run_steps(2);
}

#[test]
fn a_pane_is_renamed_from_its_title_by_keyboard_but_not_by_one_click() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let fixture = Fixture::new(&app, &path)?;
    let pane = fixture.terminal(&app, "Agent")?;
    let tabs = Tabs::new(vec![Tab::Terminal(Split::Leaf(pane))], 0);
    app.benches.insert(path, tabs);
    let mut h = paint(app);
    let focus = |h: &mut Window| {
        h.get_by_label("Rename pane Agent").focus();
        h.run_steps(2);
    };
    focus(&mut h);
    let pos = h.get_by_label("Rename pane Agent").rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }
    h.run_steps(2);
    assert!(fixture.pane(&h).naming.is_none());
    focus(&mut h);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert_eq!(fixture.pane(&h).naming.as_deref(), Some("Agent"));
    Ok(())
}

#[test]
fn only_a_followed_notification_returns_a_scrolled_terminal_and_its_chat_to_the_end()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let fixture = Fixture::new(&app, &path)?;
    let mut pane = fixture.terminal(&app, "Agent")?;
    let lines = "live output\r\n".repeat(120);
    pane.session.feed_find_fixture(&lines);
    pane.session.scroll(8);
    let tabs = Tabs::new(vec![Tab::Terminal(Split::Leaf(pane)), Tab::Browser], 0);
    app.benches.insert(path.clone(), tabs);
    let mut h = paint(app);
    let place = |h: &Window| {
        let pane = fixture.pane(h);
        pane.session.with_screen(|s| s.scrollback())
    };
    let leaf = |h: &mut Window, act: &dyn Fn(&mut Terminal)| {
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        tabs.terminals_mut()
            .flat_map(|split| split.leaves_mut())
            .for_each(act);
    };
    let key = crate::activity::ThreadKey::Terminal(fixture.id);

    leaf(&mut h, &|pane| pane.session.feed_find_fixture("more\r\n"));
    h.run_steps(3);
    assert!(place(&h) >= 8);
    h.state_mut().open_notified((path.clone(), key));
    h.run_steps(3);
    assert_eq!(place(&h), 0);

    // The same pane shown as a chat keeps its own place.
    click(&mut h, "Continue in chat");
    leaf(&mut h, &|pane| {
        pane.linked_chat.as_mut().unwrap().scroll = Some(5.0)
    });
    h.run_steps(3);
    let chat = |h: &Window| fixture.pane(h).linked_chat.as_ref().unwrap().scroll;
    assert_eq!(chat(&h), Some(5.0));
    h.state_mut().open_notified((path.clone(), key));
    h.run_steps(3);
    assert_eq!(chat(&h), None);
    Ok(())
}

#[test]
fn continue_in_cli_reuses_the_same_group_pane_and_never_submits_on_switch() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let fixture = Fixture::new(&app, &path)?;
    let mut tabs = Tabs::new(
        vec![
            Tab::Browser,
            Tab::Conversation(fixture.source.chat(), "Original".into()),
        ],
        0,
    );
    tabs.move_to_group(1, true, false, false);
    tabs.focus(1);
    app.benches.insert(path.clone(), tabs);
    let mut h = paint(app);
    h.ctx
        .data_mut(|d| d.insert_temp(egui::Id::new("next-test-shell"), fixture.id));
    click(&mut h, "Continue in CLI");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !h.state().session_starts.is_empty() {
        h.step();
        assert!(Instant::now() < deadline);
    }
    h.run_steps(3);
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    assert_eq!(tabs.list.len(), 3);
    assert!(tabs.in_group(tabs.front));
    let Tab::Terminal(split) = &mut tabs.list[tabs.front] else {
        panic!("lost CLI tab")
    };
    let terminal = split.focused_mut();
    assert_eq!(terminal.id(), fixture.id);
    terminal.name = Some("Resumed".into());
    terminal
        .session
        .feed_find_fixture(&"live output\r\n".repeat(120));
    terminal.session.scroll(8);
    h.run_steps(3);
    click(&mut h, "Continue in chat");
    let pane = fixture.pane(&h);
    assert!(pane.chat_visible());
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(pane.input_id()));
    assert!(!h.state().terminal_has_keyboard());
    let view = pane.linked_chat.as_ref().unwrap();
    assert_eq!(view.turns[0].answer, "saved answer");
    assert!(h.query_all_by_label("Ask @\"Parser\"").next().is_some());
    assert!(h.query_by_label_contains("[Ruca ").is_none());
    assert!(view.live.contains("live output"));
    // Codex says when it asks something, but not in which conversation.
    h.get_by_label_contains("Codex does not say which conversation it has open.");
    let pos = h.ctx.read_response(pane.input_id()).unwrap().rect.center() - egui::vec2(0., 120.);
    h.input_mut().events.extend([
        egui::Event::PointerMoved(pos),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., 250.),
            modifiers: Modifiers::NONE,
        },
    ]);
    h.run_steps(14);
    let offset = fixture
        .pane(&h)
        .linked_chat
        .as_ref()
        .unwrap()
        .scroll
        .expect("transcript can scroll independently");
    text(&mut h, "saved draft");
    click(&mut h, "Continue in terminal");
    let pane = fixture.pane(&h);
    assert!(!pane.chat_visible());
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(pane.input_id()));
    assert_eq!(pane.session.with_screen(|s| s.scrollback()), 8);
    assert!(fixture.input().is_empty());
    click(&mut h, "Continue in chat");
    let reopened = fixture.pane(&h).linked_chat.as_ref().unwrap();
    assert_eq!(reopened.draft, "saved draft");
    assert!((reopened.scroll.unwrap() - offset).abs() < 5.0);
    h.state_mut().benches.get_mut(&path).unwrap().focus(1);
    h.state_mut().settings.chat_behavior.continue_button = false;
    h.run_steps(3);
    assert!(h.query_by_label("Continue in CLI").is_none());
    h.state_mut().settings.chat_behavior.continue_button = true;
    h.run_steps(3);
    click(&mut h, "Continue in CLI");
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.list.len(), 3);
    assert!(tabs.in_group(tabs.front));
    assert_eq!(tabs.front().unwrap().key(), fixture.id.to_string());
    assert!(!fixture.pane(&h).chat_visible());
    assert!(fixture.input().is_empty());
    assert_eq!(h.state().sessions.list()?.len(), 1);
    Ok(())
}

#[test]
fn a_hidden_split_tab_switches_only_its_active_leaf_and_sends_to_its_live_input() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let left = Fixture::new(&app, &path)?;
    let right = Fixture::new(&app, &path)?;
    let mut first = left.terminal(&app, "Left")?;
    first.defer_focus();
    let mut second = right.terminal(&app, "Right")?;
    second.last_active = true;
    second.session.feed_find_fixture("\x1b[?2004h");
    let split = Split::Branch {
        ratio: Default::default(),
        down: false,
        first: Box::new(Split::Leaf(first)),
        second: Box::new(Split::Leaf(second)),
    };
    let mut tabs = Tabs::new(vec![Tab::Terminal(split), Tab::Browser], 1);
    tabs.titles
        .insert(left.id.to_string(), "Agent workspace".to_owned());
    app.benches.insert(path.clone(), tabs);
    let mut h = paint(app);
    h.get_by_role_and_label(Role::Button, "Agent workspace")
        .click_secondary();
    h.run_steps(3);
    click(&mut h, "Continue in chat");
    assert_eq!(h.state().benches[&path].front, 0);
    assert!(!left.pane(&h).chat_visible());
    assert!(right.pane(&h).chat_visible());
    let id = right.pane(&h).input_id();
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(id));
    text(&mut h, "only here");
    h.input_mut().events.extend([
        egui::Event::Ime(egui::ImeEvent::Enabled),
        egui::Event::Ime(egui::ImeEvent::Commit("한글".into())),
        egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        },
        egui::Event::Ime(egui::ImeEvent::Disabled),
    ]);
    h.run_steps(3);
    assert!(right.input().is_empty());
    assert!(left.input().is_empty());
    let draft = right.pane(&h).linked_chat.as_ref().unwrap().draft.clone();
    assert_eq!(draft, "only here한글");
    click(&mut h, "Send");
    assert_eq!(right.input(), format!("{draft}\r").as_bytes());
    assert!(
        right
            .pane(&h)
            .linked_chat
            .as_ref()
            .unwrap()
            .draft
            .is_empty()
    );
    assert!(left.input().is_empty());
    click(&mut h, "Continue in terminal");
    h.input_mut().events.push(egui::Event::Key {
        key: Key::T,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    text(&mut h, "terminal input");
    assert_eq!(right.input(), format!("{draft}\rterminal input").as_bytes());
    assert_eq!(right.db.query_row("SELECT group_concat(chat_enter, '') FROM (SELECT chat_enter FROM input ORDER BY id)",[], |r|r.get::<_,String>(0)).unwrap(),"010");
    assert!(left.input().is_empty());
    click(&mut h, "Continue in chat");
    text(&mut h, "separate draft");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(right.pane(&h).linked_chat.as_ref().unwrap().terminal_input);
    assert_eq!(right.input(), format!("{draft}\rterminal input").as_bytes());
    assert_eq!(
        right.pane(&h).linked_chat.as_ref().unwrap().draft,
        "separate draft"
    );
    let tabs = &h.state().benches[&path];
    let Some(Tab::Terminal(split)) = tabs.front() else {
        panic!()
    };
    assert_eq!(split.focused().id(), right.id);
    assert_eq!(split.leaves().len(), 2);
    assert_eq!(tabs.list[0].key(), left.id.to_string());
    Ok(())
}

#[test]
fn reopening_restores_the_hidden_view_without_the_draft_or_a_second_worker() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let agent = Fixture::new(&app, &path)?;
    let pane = agent.terminal(&app, "Original")?;
    app.benches.insert(
        path.clone(),
        Tabs::new(vec![Tab::Terminal(Split::Leaf(pane)), Tab::Browser], 0),
    );
    let mut h = paint(app);
    text(&mut h, "unsent CLI text");
    click(&mut h, "Continue in chat");
    text(&mut h, "private text in composer");
    click(&mut h, "Browser");
    let places = crate::unsent::tests::asked(&h);
    assert!(places.len() == 1 && places[0].starts_with("Message to a terminal’s agent"));
    let state = h.state().snapshot(&h.ctx);
    assert_eq!(
        state.workspaces[path.to_str().unwrap()].terminal_chats,
        vec![agent.id]
    );
    let json = serde_json::to_string(&state)?;
    assert!(!json.contains("private text in composer"));
    assert!(!json.contains("unsent CLI text"));
    assert!(!json.contains(&agent.source.thread().to_string()));
    state.store(h.state().store.profile_dir())?;
    drop(h);
    let mut h = paint(Desktop::new(Store::new(root.path().join("state")))?);
    assert!(matches!(
        h.state().benches[&path].front(),
        Some(Tab::Browser)
    ));
    assert!(agent.pane(&h).chat_visible());
    assert_ne!(
        h.ctx.memory(|m| m.focused()),
        Some(agent.pane(&h).input_id())
    );
    click(&mut h, "Original");
    let pane = agent.pane(&h);
    assert!(pane.chat_visible());
    assert_eq!(pane.chat_source(), Some(agent.source));
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(pane.input_id()));
    assert!(pane.linked_chat.as_ref().unwrap().draft.is_empty());
    assert!(pane.linked_chat.as_ref().unwrap().terminal_input);
    assert_eq!(h.state().sessions.list()?.len(), 1);
    assert_eq!(agent.input(), b"unsent CLI text");
    click(&mut h, "Close Pane");
    assert!(
        !h.state().benches[&path]
            .list
            .iter()
            .any(|tab| tab.has_session(agent.id))
    );
    assert_eq!(
        agent
            .db
            .query_row("SELECT stop FROM session", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert!(
        h.state().snapshot(&h.ctx).workspaces[path.to_str().unwrap()]
            .terminal_chats
            .is_empty()
    );
    Ok(())
}

#[test]
fn stale_or_exited_sources_never_dispatch_the_composer_or_restore_the_cover() -> io::Result<()> {
    for exited in [false, true] {
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        let agent = Fixture::new(&app, &path)?;
        let mut pane = agent.terminal(&app, "Original")?;
        assert!(pane.show_chat(root.path()).is_err());
        assert!(!pane.chat_visible());
        app.benches.insert(
            path.clone(),
            Tabs::new(vec![Tab::Terminal(Split::Leaf(pane))], 0),
        );
        let mut h = paint(app);
        click(&mut h, "Continue in chat");
        text(&mut h, "do not send");
        let snapshot = h.state().snapshot(&h.ctx);
        if exited {
            agent
                .db
                .execute("UPDATE session SET state='exited'", [])
                .unwrap();
        } else {
            agent
                .chats
                .execute("UPDATE chats SET thread=?", [Uuid::new_v4().to_string()])
                .unwrap();
        }
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert!(agent.input().is_empty());
        assert_eq!(
            agent.pane(&h).linked_chat.as_ref().unwrap().draft,
            "do not send"
        );
        if !exited {
            assert!(agent.pane(&h).linked_chat.as_ref().unwrap().error.is_some());
        }
        snapshot.store(h.state().store.profile_dir())?;
        drop(h);
        let h = paint(Desktop::new(Store::new(root.path().join("state")))?);
        let terminal = agent.pane(&h);
        assert!(!terminal.chat_visible());
        assert!(terminal.switch_action().is_none());
        assert!(agent.input().is_empty());
        assert_eq!(h.state().sessions.list()?.len(), 1);
        assert!(h.state().session_starts.is_empty());
    }
    Ok(())
}

#[test]
fn a_full_queue_keeps_both_writes_out_and_retains_the_draft_for_retry() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let agent = Fixture::new(&app, &path)?;
    let mut pane = agent.terminal(&app, "Original")?;
    pane.session.feed_find_fixture("\x1b[?2004h");
    app.benches.insert(
        path.clone(),
        Tabs::new(vec![Tab::Terminal(Split::Leaf(pane))], 0),
    );
    for _ in 0..31 {
        agent
            .db
            .execute("INSERT INTO input(data) VALUES(X'')", [])
            .unwrap();
    }
    let mut h = paint(app);
    click(&mut h, "Continue in chat");
    h.input_mut()
        .events
        .push(egui::Event::Paste("first\u{200b}\nsecond".into()));
    h.run_steps(3);
    let view = agent.pane(&h).linked_chat.as_ref().unwrap();
    assert!(view.error.as_deref().unwrap().contains("hidden character"));
    assert_eq!(view.draft, "first\nsecond");
    click(&mut h, "Send");
    assert!(agent.input().is_empty());
    assert_eq!(
        agent
            .db
            .query_row("SELECT COUNT(*) FROM input", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        31
    );
    assert_eq!(
        agent.pane(&h).linked_chat.as_ref().unwrap().draft,
        "first\nsecond"
    );
    agent.db.execute("DELETE FROM input", []).unwrap();
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(agent.input(), b"\x1b[200~first\rsecond\x1b[201~\r");
    Ok(())
}

#[test]
fn another_attachment_can_start_and_finish_a_line_while_chat_is_visible() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let agent = Fixture::new(&app, &path)?;
    let pane = agent.terminal(&app, "Original")?;
    let mut client = app.sessions.open(agent.id)?;
    app.benches.insert(
        path.clone(),
        Tabs::new(vec![Tab::Terminal(Split::Leaf(pane))], 0),
    );
    let mut h = paint(app);
    click(&mut h, "Continue in chat");
    text(&mut h, "my draft");
    client.send(b"another client")?;
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(agent.input(), b"another client");
    assert!(
        h.get_by_role_and_label(Role::Button, "Send")
            .accesskit_node()
            .is_disabled()
    );
    // Model the detached worker acknowledgement without running a CLI.
    agent
        .db
        .execute_batch(
            "BEGIN IMMEDIATE; UPDATE terminal_chat SET line_pending=1; DELETE FROM input; COMMIT;",
        )
        .unwrap();
    click(&mut h, "Continue in terminal");
    click(&mut h, "Continue in chat");
    assert!(
        h.get_by_role_and_label(Role::Button, "Send")
            .accesskit_node()
            .is_disabled()
    );
    assert_eq!(
        agent.pane(&h).linked_chat.as_ref().unwrap().draft,
        "my draft"
    );
    agent
        .db
        .execute("UPDATE terminal_chat SET line_pending=0", [])
        .unwrap();
    h.run_steps(2);
    click(&mut h, "Send");
    assert_eq!(agent.input(), b"my draft\r");
    Ok(())
}

#[test]
fn raw_and_chat_clients_cannot_insert_between_the_input_check_and_submission() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (app, path) = window(root.path())?;
    let agent = Fixture::new(&app, &path)?;
    let source = agent.source;
    for _ in 0..8 {
        let mut raw = app.sessions.open(agent.id)?;
        let mut chat = app.sessions.open(agent.id)?;
        let start = std::sync::Barrier::new(2);
        let result = std::thread::scope(|scope| {
            let typing = scope.spawn(|| {
                start.wait();
                raw.send(b"other")
            });
            start.wait();
            let result = chat.submit_terminal_chat(source, b"message");
            typing.join().unwrap().unwrap();
            result
        });
        match result {
            Ok(()) => assert_eq!(agent.input(), b"message\rother"),
            Err(error) => {
                assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
                assert_eq!(agent.input(), b"other");
            }
        }
        agent.db.execute("DELETE FROM input", []).unwrap();
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod by_hand;
mod fork;
mod image_paste;
mod switch_key;

#[test]
fn workspace_card_continues_a_verified_native_thread_without_sending_the_draft() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, path) = window(temp.path())?;
    let fixture = Fixture::new(&app, &path)?;
    let id = fixture.source.chat();
    let mut tabs = Tabs::new(
        vec![Tab::Browser, Tab::Conversation(id, "Source".into())],
        0,
    );
    tabs.titles.insert(tabs.list[1].key(), "Card thread".into());
    tabs.move_to_group(1, true, false, false);
    tabs.focus(0);
    let mut chat = crate::chat::Chat::of(id);
    chat.add_to_composer("keep this draft");
    app.conversations.insert(id, chat);
    app.benches.insert(path.clone(), tabs);
    app.sidebar_open = true;
    let mut h = paint(app);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(row) = h
            .query_all_by_label("Card thread")
            .find(|node| node.rect().left() < 180.)
        {
            row.click_secondary();
            break;
        }
        h.step();
        assert!(Instant::now() < deadline, "card did not load");
    }
    h.run_steps(4);
    h.get_by_label("Workspace");
    h.ctx
        .data_mut(|d| d.insert_temp(egui::Id::new("next-test-shell"), fixture.id));
    click(&mut h, "Continue in terminal");
    while !h.state().session_starts.is_empty() {
        h.step();
        assert!(Instant::now() < deadline);
    }
    h.run_steps(3);
    let tabs = &h.state().benches[&path];
    assert!(tabs.in_group(tabs.front));
    assert!(matches!(tabs.front(),Some(Tab::Terminal(split)) if split.focused().id()==fixture.id));
    assert_eq!(h.state().conversations[&id].composer(), "keep this draft");
    assert!(fixture.input().is_empty());
    Ok(())
}

#[test]
fn a_chat_in_view_goes_on_with_what_its_terminal_printed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    app.reader = Some(Default::default());
    let agent = Fixture::new(&app, &path)?;
    let mut pane = agent.terminal(&app, "Agent")?;
    pane.show_chat(&path)?;
    let tab = Tab::Terminal(Split::Leaf(pane));
    app.benches.insert(path, Tabs::new(vec![tab], 0));
    // The steps of a window. What asks to be drawn within one counts as asked for at once.
    let mut h = Harness::builder()
        .with_step_dt(1.0 / 60.0)
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    h.run_steps(4);
    let flood = "a\r\n".repeat(200_000);
    agent
        .db
        .execute(
            "INSERT INTO output SELECT position+?1,CAST(?2 AS BLOB) FROM session",
            params![flood.len(), flood],
        )
        .and(agent.db.execute(
            "UPDATE session SET position=position+?1,revision=revision+1",
            [flood.len()],
        ))
        .unwrap();
    let (ask, asked) = std::sync::mpsc::channel();
    h.ctx.set_request_repaint_callback(move |info| {
        if info.delay.is_zero() {
            let _ = ask.send(());
        }
    });
    let limit = Instant::now() + Duration::from_secs(30);
    let mut parts = 0;
    while parts < 5 {
        assert!(Instant::now() < limit, "{parts} parts");
        while asked.try_recv().is_ok() {}
        h.step();
        if agent.pane(&h).session.behind() {
            let out = &h.output().viewport_output[&egui::ViewportId::ROOT];
            // What the reader found after the frame had looked, it asks a frame for itself.
            if !out.repaint_delay.is_zero() {
                let left = limit.saturating_duration_since(Instant::now());
                asked.recv_timeout(left).expect("the next frame");
            }
            parts += 1;
        }
    }
    Ok(())
}

#[test]
fn window_title_prioritizes_agent_bells_in_hidden_splits_and_skips_plain_shells() -> io::Result<()>
{
    let dir = tempfile::tempdir()?;
    let (mut app, path) = window(dir.path())?;
    let ctx = egui::Context::default();
    let title = |app: &Desktop| {
        let out = ctx.run(Default::default(), |ctx| app.sync_window_title(ctx));
        out.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .find_map(|cmd| match cmd {
                egui::ViewportCommand::Title(name) => Some(name.clone()),
                _ => None,
            })
    };
    let first = Fixture::new(&app, &path)?;
    let second = Fixture::new(&app, &path)?;
    let mut plain = first.terminal(&app, "private shell")?;
    plain.title = "zsh".into();
    plain.argv = None;
    plain.rung = true;
    plain.working = true;
    let mut agent = second.terminal(&app, "confidential title")?;
    agent.title = "codex".into();
    agent.working = true;
    let split = Split::Branch {
        ratio: Default::default(),
        first: Box::new(Split::Leaf(plain)),
        second: Box::new(Split::Leaf(agent)),
        down: true,
    };
    app.benches.insert(
        path.clone(),
        Tabs::new(vec![Tab::Browser, Tab::Terminal(split)], 0),
    );
    assert_eq!(title(&app).as_deref(), Some("◌ Ruca"));
    let mut update = |working, rung, ended| {
        let tabs = app.benches.get_mut(&path).unwrap();
        let mut leaves = tabs.terminals_mut().next().unwrap().leaves_mut();
        leaves[1].working = working;
        leaves[1].rung = rung;
        leaves[1].ended = ended;
        drop(leaves);
        title(&app)
    };
    assert_eq!(update(true, true, false).as_deref(), Some("● Ruca"));
    assert!(update(false, true, false).is_none());
    assert_eq!(update(false, true, true).as_deref(), Some("Ruca"));
    assert!(first.input().is_empty() && second.input().is_empty());
    Ok(())
}

#[test]
fn shortcut_to_a_linked_composer_cannot_redirect_a_terminal_candidate() -> io::Result<()> {
    use egui::{
        Event,
        ImeEvent::{Commit, Disabled, Enabled, Preedit},
    };
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let left = Fixture::new(&app, &path)?;
    let right = Fixture::new(&app, &path)?;
    let first = left.terminal(&app, "First")?;
    let mut second = right.terminal(&app, "Second")?;
    second.show_chat(&path)?;
    second.linked_chat.as_mut().unwrap().draft = "existing ".into();
    app.benches.insert(
        path,
        Tabs::new(
            vec![
                Tab::Terminal(Split::Leaf(first)),
                Tab::Terminal(Split::Leaf(second)),
            ],
            0,
        ),
    );
    let mut h = paint(app);
    assert_eq!(
        h.ctx.memory(|m| m.focused()),
        Some(left.pane(&h).input_id())
    );
    h.input_mut()
        .events
        .extend([Event::Ime(Enabled), Event::Ime(Preedit("하".into()))]);
    h.run_steps(2);
    assert_eq!(left.pane(&h).preedit, "하");
    h.input_mut().events.extend([
        Event::Key {
            key: Key::PageDown,
            physical_key: Some(Key::PageDown),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::CTRL,
        },
        Event::Ime(Preedit("한".into())),
    ]);
    h.run_steps(2);
    assert_eq!(
        h.ctx.memory(|m| m.focused()),
        Some(right.pane(&h).input_id())
    );
    let draft = |h: &Window| right.pane(h).linked_chat.as_ref().unwrap().draft.clone();
    assert_eq!(draft(&h), "existing ");
    h.input_mut().events.extend([
        Event::Ime(Disabled),
        Event::Ime(Commit("한".into())),
        Event::Ime(Disabled),
    ]);
    h.run_steps(2);
    assert_eq!(draft(&h), "existing ");
    // The discarded native commit may precede its Enter by several frames.
    h.run_steps(4);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(draft(&h), "existing ");
    text(&mut h, "fresh");
    assert_eq!(draft(&h), "existing fresh");
    assert!(left.input().is_empty() && right.input().is_empty());
    Ok(())
}

#[test]
fn agent_tabs_follow_their_own_conversation_title_until_it_is_left() -> io::Result<()> {
    use crate::terminal::session_title::{Follow, TEST_PROMPT};
    TEST_PROMPT.set(true);
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let history = root.path().join("codex");
    fs::create_dir(&history)?;
    let agents = [Fixture::new(&app, &path)?, Fixture::new(&app, &path)?];
    let threads = agents.each_ref().map(|agent| agent.source.thread());
    let name = |names: [&str; 2]| {
        let lines = threads.iter().zip(names);
        let lines =
            lines.map(|(id, name)| format!("{{\"id\":\"{id}\",\"thread_name\":\"{name}\"}}\n"));
        fs::write(
            history.join("session_index.jsonl"),
            lines.collect::<String>(),
        )
    };
    name(["Fix the parser", "Write the docs"])?;
    let mut tabs = Vec::new();
    for (agent, thread) in agents.iter().zip(threads) {
        let mut pane = Terminal::attach(app.sessions.open(agent.id)?)?;
        assert!(
            pane.session_title.is_none(),
            "tests must not read real history"
        );
        pane.session.feed_find_fixture("\x1b]0;Program title\x07");
        pane.session_title = Some(Follow::at(Provider::Codex, thread, history.clone()));
        tabs.push(Tab::Terminal(Split::Leaf(pane)));
    }
    app.benches.insert(path.clone(), Tabs::new(tabs, 0));
    let mut h = paint(app);
    let titles = |h: &Window| [0, 1].map(|at| h.state().benches[&path].title(at));
    let wait = |h: &mut Window, expected: [&str; 2]| {
        let deadline = Instant::now() + Duration::from_secs(30);
        while titles(h) != expected {
            assert!(Instant::now() < deadline, "{:?}", titles(h));
            std::thread::sleep(Duration::from_millis(50));
            h.step();
        }
    };
    wait(&mut h, ["Fix the parser", "Write the docs"]);
    name(["Fix the parser again", "Write the docs"])?;
    wait(&mut h, ["Fix the parser again", "Write the docs"]);
    assert_eq!(agents[0].pane(&h).header().0, "Fix the parser again");
    let saved = serde_json::to_string(&h.state().snapshot(&h.ctx))?;
    assert!(!saved.contains("Fix the parser"));

    let split = |h: &mut Window, at: usize, act: &dyn Fn(&mut Terminal)| {
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        let Tab::Terminal(split) = &mut tabs.list[at] else {
            panic!()
        };
        act(split.focused_mut());
    };
    split(&mut h, 1, &|pane| pane.name = Some("Mine".into()));
    assert_eq!(titles(&h), ["Fix the parser again", "Mine"]);
    split(&mut h, 1, &|pane| {
        pane.name = None;
        pane.ended = true;
    });
    assert_eq!(titles(&h), ["Fix the parser again", "Program title"]);
    split(&mut h, 0, &|pane| pane.run("/new"));
    assert_eq!(titles(&h)[0], "Program title");

    // A prompt names a pane that has no session name, until its conversation is left.
    let codex = ["codex", "--", "Fix the lexer. Then test it"].map(Into::into);
    split(&mut h, 0, &|pane| {
        pane.started_with(&codex);
        pane.run("Now write docs");
    });
    assert_eq!(titles(&h)[0], "Fix the lexer");
    let beside = agents[0].pane(&h).header();
    assert_eq!(beside, ("Fix the lexer".into(), "Codex".into()));
    let saved = serde_json::to_string(&h.state().snapshot(&h.ctx))?;
    assert!(!saved.contains("Fix the lexer"));
    split(&mut h, 0, &|pane| pane.run("/new"));
    assert_eq!(titles(&h)[0], "Program title");
    split(&mut h, 0, &|pane| pane.run("1"));
    assert_eq!(titles(&h)[0], "Program title");
    split(&mut h, 0, &|pane| pane.run("Write the docs; then stop"));
    assert_eq!(titles(&h)[0], "Write the docs");
    split(&mut h, 0, &|pane| {
        pane.session_title = Some(Follow::at(Provider::Codex, threads[0], history.clone()));
    });
    wait(&mut h, ["Fix the parser again", "Write the docs"]);
    split(&mut h, 0, &|pane| pane.name = Some("Mine".into()));
    assert_eq!(titles(&h)[0], "Mine");
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn a_chat_sends_nothing_into_another_conversation_the_agent_went_to() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let fixture = Fixture::of(Provider::Claude, &app, &path)?;
    let pane = fixture.terminal(&app, "Agent")?;
    let tabs = Tabs::new(vec![Tab::Terminal(Split::Leaf(pane))], 0);
    app.benches.insert(path.clone(), tabs);
    // The titles are not looked at again, so only the hooks' files tell where the agent is.
    app.polled_at = Instant::now() + Duration::from_secs(3600);
    let mut h = paint(app);
    let pid = std::process::id();
    let made =
        "CREATE TABLE resource_root(worker INTEGER,worker_born INTEGER,pid INTEGER,born INTEGER)";
    fixture.db.execute_batch(made).unwrap();
    let born = ruca_sessions::resources::birth(pid);
    let own = params![pid, born];
    let row = "INSERT INTO resource_root VALUES(0,0,?,?)";
    fixture.db.execute(row, own).unwrap();
    let folder = PathBuf::from(fixture.db.path().unwrap());
    let tell = |id: Uuid| {
        use std::os::unix::fs::PermissionsExt;
        for (name, line) in [
            ("agent-conversation", format!("{pid} {id}\n")),
            ("agent-report", format!("idle {pid} claude\n")),
        ] {
            let file = folder.with_file_name(name);
            fs::write(&file, line).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        }
    };
    click(&mut h, "Continue in chat");
    text(&mut h, "for the first");
    tell(Uuid::new_v4());
    click(&mut h, "Send");
    let view = |h: &Window| {
        let view = fixture.pane(h).linked_chat.as_ref().unwrap();
        (view.draft.clone(), view.error.clone().unwrap_or_default())
    };
    let (draft, error) = view(&h);
    assert_eq!(draft, "for the first");
    assert!(error.contains("another conversation"), "{error}");
    assert!(fixture.input().is_empty());
    click(&mut h, "Continue in terminal");
    click(&mut h, "Continue in chat");
    assert!(!fixture.pane(&h).chat_visible());
    h.state_mut().error = None;
    tell(fixture.source.thread());
    click(&mut h, "Continue in chat");
    click(&mut h, "Send");
    assert_eq!(fixture.input(), b"for the first\r");
    Ok(())
}

#[test]
fn a_message_can_mention_the_agents_and_open_chats_of_its_own_workspace_only() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let agent = Fixture::new(&app, &path)?;
    let ended = Fixture::new(&app, &path)?;
    let elsewhere = root.path().join("elsewhere");
    fs::create_dir(&elsewhere)?;
    let foreign = Fixture::new(&app, &elsewhere)?;
    let live = agent.terminal(&app, "Live")?;
    ended
        .db
        .execute("UPDATE session SET state='exited'", [])
        .unwrap();
    let mut over = ended.terminal(&app, "Over")?;
    over.poll();
    assert!(over.ended);
    let far = foreign.terminal(&app, "Far")?;
    let tab = |fixture: &Fixture, name: &str| Tab::Conversation(fixture.source.chat(), name.into());
    let tabs = vec![
        tab(&agent, "Here"),
        tab(&foreign, "Not here"),
        Tab::Terminal(Split::Leaf(live)),
        Tab::Terminal(Split::Leaf(over)),
    ];
    app.benches.insert(path.clone(), Tabs::new(tabs, 0));
    let far = vec![Tab::Terminal(Split::Leaf(far)), tab(&foreign, "There")];
    app.benches.insert(elsewhere, Tabs::new(far, 0));
    app.open_chat_draft(path.clone()).add_to_composer("See @");
    let mut h = paint(app);
    let until = std::time::Instant::now() + Duration::from_secs(60);
    while h.query_by_label_contains("Chat · ").is_none() {
        assert!(std::time::Instant::now() < until, "no chat is offered");
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(10));
    }
    let rows: Vec<_> = ["Agent · ", "Chat · "]
        .iter()
        .flat_map(|kind| h.query_all_by_label_contains(kind))
        // Not what a screen reader is told of the marked one, which is a value.
        .filter_map(|row| row.accesskit_node().label())
        .collect();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows[0].starts_with("Agent · Live · "), "{rows:?}");
    assert!(agent.input().is_empty() && foreign.input().is_empty());
    Ok(())
}
