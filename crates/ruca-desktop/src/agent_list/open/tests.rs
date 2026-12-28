//! No agent runs: the terminals are records of sessions whose program is this test, and what an
//! agent says of itself is written as its hook writes it.
use super::super::transcripts::tests::{A, B, C, Panel, claude, press, right_click, settle, write};
use super::*;
use crate::{
    right_sidebar::Activity,
    split::Split,
    tabs::{Tab, Tabs},
    tests::window,
};
use eframe::egui::{Event, ImeEvent, Key, Modifiers, PointerButton};
use egui_kittest::kittest::{NodeT, Queryable};
use ruca_sessions::{chat::Provider, resources::birth};
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt};

const ASKED: &str = "This session may be open already";

/// A terminal that runs for as long as this lives.
struct Stand {
    id: Uuid,
    folder: PathBuf,
    _owner: fs::File,
}

impl Stand {
    fn new(app: &Desktop, workspace: &Path, program: &str) -> Self {
        let known: HashSet<Uuid> = (app.sessions.list().unwrap().iter())
            .map(|info| info.id)
            .collect();
        // A folder as the worker starts nothing.
        let start = (app.sessions).start_for_desktop(workspace, workspace, &[], &[], workspace);
        assert!(start.is_err());
        let list = app.sessions.list().unwrap();
        let id = list.iter().find(|i| !known.contains(&i.id)).unwrap().id;
        let folder = (app.store.profile_dir())
            .join("sessions")
            .join(id.to_string());
        let mut lock = fs::File::options();
        let owner = lock.write(true).open(folder.join("owner.lock")).unwrap();
        owner.lock().unwrap();
        let db = rusqlite::Connection::open(folder.join("session.sqlite3")).unwrap();
        db.execute_batch(
            "CREATE TABLE resource_root(worker INTEGER,worker_born INTEGER,pid INTEGER,born INTEGER);
             UPDATE session SET state='running',error=NULL,stop=0;",
        )
        .unwrap();
        let pid = std::process::id();
        db.execute(
            "INSERT INTO resource_root VALUES(0,0,?,?)",
            rusqlite::params![pid, birth(pid)],
        )
        .unwrap();
        db.execute("UPDATE session SET title=?", [program]).unwrap();
        // Linux can stamp a file a few milliseconds early, which makes a report older than the pane.
        std::thread::sleep(Duration::from_millis(20));
        Self {
            id,
            folder,
            _owner: owner,
        }
    }

    fn says(&self, agent: &str, state: &str, session: &str) {
        let pid = std::process::id();
        for (file, line) in [
            ("agent-conversation", format!("{pid} {session}\n")),
            ("agent-report", format!("{state} {pid} {agent}\n")),
        ] {
            let file = self.folder.join(file);
            fs::write(&file, line).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    fn pane(&self, h: &Panel) -> Terminal {
        Terminal::attach(h.state().sessions.open(self.id).unwrap()).unwrap()
    }
}

/// The Agents list over the logs of `agent` that `make` writes.
fn listed(temp: &Path, agent: &'static str, make: impl Fn(&Path, &Path)) -> (Panel, PathBuf) {
    let mut h = window(temp).unwrap();
    h.set_size(egui::vec2(1500., 1100.));
    let cwd = h.state().workspace.clone().unwrap();
    let root = temp.canonicalize().unwrap().join("logs");
    make(&root, &cwd);
    // Found, but never run: a launch takes an ended session instead.
    let bin = temp.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join(agent), "").unwrap();
    fs::set_permissions(bin.join(agent), fs::Permissions::from_mode(0o755)).unwrap();
    let app = h.state_mut();
    app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
    app.agent_list.scan.roots = vec![(agent, root)];
    app.agent_list.everywhere = true;
    app.activity = Activity::Agents;
    app.benches
        .insert(cwd.clone(), Tabs::new(vec![Tab::Browser], 0));
    assert!(app.sessions.start(&cwd, &[], &cwd).is_err());
    let ended = app.sessions.list().unwrap().remove(0).id;
    h.ctx.data_mut(|d| d.insert_temp(next_shell(), ended));
    settle(&mut h);
    (h, cwd)
}

/// Holds the ended session that a launch takes, until one does.
fn next_shell() -> egui::Id {
    egui::Id::new("next-test-shell")
}

/// Whether a terminal was started since the last look, to resume a session.
fn started(h: &mut Panel) -> bool {
    settle(h);
    wait(h, |h| h.state().session_starts.is_empty());
    let next = h.ctx.data(|d| d.get_temp::<Uuid>(next_shell()));
    if next.is_some() {
        return false;
    }
    let sessions = h.state().sessions.list().unwrap();
    let ended = sessions.iter().find(|info| info.state != State::Running);
    let ended = ended.unwrap().id;
    h.ctx.data_mut(|d| d.insert_temp(next_shell(), ended));
    true
}

/// The second's look at every pane.
fn look(h: &mut Panel) {
    h.state_mut().polled_at = Instant::now() - Duration::from_secs(5);
    h.run_steps(2);
}

fn click(h: &mut Panel, label: &str) {
    let at = h.get_by_label(label).rect().center();
    press(h, at, PointerButton::Primary);
    settle(h);
}

fn says(h: &Panel, row: &str) -> Option<String> {
    h.get_by_label(row).accesskit_node().description()
}

fn wait(h: &mut Panel, done: impl Fn(&Panel) -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    while !done(h) {
        assert!(
            Instant::now() < until,
            "it never came: {:?}",
            h.state().error
        );
        std::thread::sleep(Duration::from_millis(10));
        h.run_steps(2);
    }
}

fn in_front(h: &Panel, workspace: &Path, terminal: &Stand) -> bool {
    let front = h.state().benches[workspace].front();
    front.is_some_and(|tab| tab.has_session(terminal.id))
}

#[test]
fn a_click_goes_to_the_terminal_that_has_the_session_wherever_it_is() {
    let temp = tempfile::tempdir().unwrap();
    let (mut h, cwd) = listed(temp.path(), "claude", |root, cwd| {
        claude(root, A, cwd, "Fix the build");
        claude(root, B, cwd, "Add a test");
    });
    assert_eq!(says(&h, "Fix the build"), None);
    // Typed by hand into a shell: the command of the terminal says nothing of it.
    let shell = Stand::new(h.state(), &cwd, "zsh");
    let pane = shell.pane(&h);
    let tabs = vec![Tab::Terminal(Split::Leaf(pane)), Tab::Browser];
    (h.state_mut().benches).insert(cwd.clone(), Tabs::new(tabs, 1));
    shell.says("claude", "working", A);
    look(&mut h);
    let open = |status: &str| Some(format!("Open in a terminal · {status}"));
    assert_eq!(says(&h, "Fix the build"), open("Working"));
    assert_eq!(says(&h, "Add a test"), None);
    click(&mut h, "Fix the build");
    assert!(in_front(&h, &cwd, &shell));
    assert!(!started(&mut h));
    // The user went on to another session there.
    shell.says("claude", "waiting", B);
    look(&mut h);
    assert_eq!(says(&h, "Fix the build"), None);
    assert_eq!(says(&h, "Add a test"), open("Needs attention"));

    // It has no tab in the window: its workspace was not opened yet, or a command started it.
    let tabs = Tabs::new(vec![Tab::Browser], 0);
    h.state_mut().benches.insert(cwd.clone(), tabs);
    h.state_mut().agent_list.open.looked = None;
    h.run_steps(2);
    wait(&mut h, |h| says(h, "Add a test") == open("Needs attention"));
    click(&mut h, "Add a test");
    assert!(in_front(&h, &cwd, &shell));
    drop(shell);

    let other = temp.path().canonicalize().unwrap().join("other");
    fs::create_dir(&other).unwrap();
    let shell = Stand::new(h.state(), &other, "zsh");
    shell.says("claude", "idle", A);
    let tabs = Tabs::new(vec![Tab::Browser], 0);
    h.state_mut().benches.insert(cwd.clone(), tabs);
    right_click(&mut h, "Fix the build");
    // The mark can be a few seconds late. What the click does is not.
    let item = [
        crate::agent_list::transcripts::resume::JUMP,
        "Resume in Terminal",
    ]
    .into_iter()
    .find(|item| h.query_by_label(item).is_some());
    click(&mut h, item.unwrap());
    wait(&mut h, |h| h.state().workspace.as_ref() == Some(&other));
    assert!(in_front(&h, &other, &shell), "{:?}", h.state().error);
    assert!(!started(&mut h));
}

fn codex(root: &Path, id: &str, cwd: &Path, prompt: &str) {
    let day = root.join("2026/02/05");
    write(
        &day.join(format!("rollout-2026-02-05T20-10-01-{id}.jsonl")),
        &[
            json!({"timestamp":"2026-02-05T20:10:01.000Z","type":"session_meta",
                "payload":{"id":id,"cwd":cwd,"source":"cli"}}),
            json!({"type":"event_msg","payload":{"type":"user_message","message":prompt}}),
        ],
    );
}

#[test]
fn a_session_that_may_be_open_is_not_resumed_without_asking() {
    let temp = tempfile::tempdir().unwrap();
    let (mut h, cwd) = listed(temp.path(), "codex", |root, cwd| {
        codex(root, A, cwd, "Fix the build");
    });
    // Codex tells nobody which session it has. This one was here before the window.
    let terminal = Stand::new(h.state(), &cwd, "codex");
    let show = |h: &mut Panel, argv: &[&str]| {
        let mut pane = terminal.pane(h);
        if !argv.is_empty() {
            let argv: Vec<_> = argv.iter().map(Into::into).collect();
            pane.started_with(&argv);
        }
        let tabs = vec![Tab::Terminal(Split::Leaf(pane)), Tab::Browser];
        (h.state_mut().benches).insert(cwd.clone(), Tabs::new(tabs, 1));
        look(h);
    };
    show(&mut h, &[]);
    assert_eq!(says(&h, "Fix the build"), None, "no mark for a guess");
    click(&mut h, "Fix the build");
    h.get_by_label(ASKED);
    crate::controls::dialog_tests::fits_small(&mut h, "Cancel");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label(ASKED).is_none());
    assert!(!started(&mut h));
    click(&mut h, "Fix the build");
    click(&mut h, "Go to Terminal");
    assert!(h.query_by_label(ASKED).is_none());
    assert!(in_front(&h, &cwd, &terminal));
    // Started here on this very session, until the user goes to another one there.
    show(&mut h, &["codex", "resume", A]);
    assert_eq!(
        says(&h, "Fix the build").as_deref(),
        Some("Open in a terminal · Idle")
    );
    click(&mut h, "Fix the build");
    assert!(in_front(&h, &cwd, &terminal));
    let tabs = h.state_mut().benches.get_mut(&cwd).unwrap();
    let split = tabs.terminals_mut().next().unwrap();
    split.leaves_mut()[0].note_input(b"/resume\r");
    click(&mut h, "Fix the build");
    h.get_by_label(ASKED);
    assert!(!started(&mut h));
    click(&mut h, "Resume Anyway");
    assert!(started(&mut h));
    // A new session of its own is not one from before it.
    show(&mut h, &["codex"]);
    click(&mut h, "Fix the build");
    assert!(h.query_by_label(ASKED).is_none());
    assert!(started(&mut h));

    // Codex keeps a file for each session it has open. One from before it did can run here.
    let locks = temp.path().join("thread-writer-locks");
    fs::create_dir(&locks).unwrap();
    let first = fs::File::create(locks.join(".coordination.lock")).unwrap();
    show(&mut h, &[]);
    click(&mut h, "Fix the build");
    h.get_by_label(ASKED);
    h.key_press(Key::Escape);
    h.run_steps(3);
    first
        .set_modified(UNIX_EPOCH + Duration::from_secs(1))
        .unwrap();
    click(&mut h, "Fix the build");
    assert!(h.query_by_label(ASKED).is_none());
    assert!(started(&mut h));
    show(&mut h, &[]);
    fs::write(locks.join(format!("{A}.lock")), "").unwrap();
    click(&mut h, "Fix the build");
    h.get_by_label(ASKED);
    assert!(!started(&mut h));
}

/// Its programs are children of this test, as those of a terminal are of its shell.
#[cfg(target_os = "linux")]
#[test]
fn a_second_agent_in_a_terminal_can_have_the_session_too() {
    use std::process::{Command, Stdio};
    let temp = tempfile::tempdir().unwrap();
    let (h, cwd) = listed(temp.path(), "claude", |root, cwd| {
        claude(root, A, cwd, "Fix the build");
    });
    let mut row = h.state().agent_list.rows[0].clone();
    // No other test runs one of this name.
    row.agent = "copilot".into();
    let (store, owners) = (h.state().sessions.clone(), h.state().terminal_owners());
    let shell = Stand::new(h.state(), &cwd, "zsh");
    let look = || {
        let running = elsewhere(&store, &owners, &HashSet::new(), true).unwrap();
        find(&store, &row, running, None).unwrap()
    };
    assert!(matches!(look(), Found::Nowhere));
    let program = temp.path().join("copilot");
    // Not by this process: what another test starts meanwhile would hold the file open for writing.
    let copied = Command::new("cp").arg("/bin/bash").arg(&program).status();
    assert!(copied.unwrap().success());
    // Each starts another one itself.
    let start = |name: &str| {
        let ready = temp.path().join(name);
        let agent = Command::new(&program)
            .args(["-c", r#""$0" -c 'echo > "$0"; read x' "$1"; true"#])
            .args([&program, &ready])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let until = Instant::now() + Duration::from_secs(60);
        while !ready.exists() {
            assert!(Instant::now() < until, "it did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        agent
    };
    let end = |mut agent: std::process::Child| {
        drop(agent.stdin.take());
        agent.wait().unwrap();
    };
    let first = start("first");
    assert!(matches!(look(), Found::Unsure(all) if all.len() == 1));
    shell.says("copilot", "idle", B);
    assert!(matches!(look(), Found::Nowhere));
    // The user stopped that one and started another.
    let second = start("second");
    assert!(matches!(look(), Found::Unsure(all) if all.len() == 1));
    end(first);
    assert!(matches!(look(), Found::Nowhere));
    end(second);
}

#[test]
fn a_click_while_the_user_goes_elsewhere_opens_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let (mut h, cwd) = listed(temp.path(), "claude", |root, cwd| {
        claude(root, A, cwd, "Fix the build");
    });
    let row = h.state().agent_list.rows[0].clone();
    let ctx = h.ctx.clone();
    h.state_mut().request_open(&ctx, &cwd, &row);
    h.state_mut().page = Page::Tasks;
    wait(&mut h, |h| !h.state().agent_list.open.asked());
    assert!(!started(&mut h));
    assert!(h.state().page == Page::Tasks);
    // The records cannot be read: a second agent could start on the session.
    h.state_mut().page = Page::Workbench;
    let sessions = h.state().store.profile_dir().join("sessions");
    let away = sessions.with_extension("away");
    fs::rename(&sessions, &away).unwrap();
    h.state_mut().request_open(&ctx, &cwd, &row);
    wait(&mut h, |h| !h.state().agent_list.open.asked());
    fs::rename(&away, &sessions).unwrap();
    assert!(!started(&mut h));
    let error = h.state().error.clone().unwrap();
    assert!(error.starts_with("The session was not opened"), "{error}");
}

#[test]
fn a_chat_that_has_the_session_is_opened_instead_of_an_agent() {
    let temp = tempfile::tempdir().unwrap();
    let (mut h, cwd) = listed(temp.path(), "claude", |root, cwd| {
        claude(root, A, cwd, "Fix the build");
    });
    let row = h.state().agent_list.rows[0].clone();
    let store = h.state().sessions.clone();
    let found = |row: &Row, running| find(&store, row, running, None).unwrap();
    assert!(matches!(found(&row, vec![]), Found::Nowhere));
    // Made after the list was read.
    let chat = store
        .chats()
        .unwrap()
        .create(&cwd, Provider::Claude)
        .unwrap();
    let db = h.state().store.profile_dir().join("sessions/chats.sqlite3");
    let db = rusqlite::Connection::open(db).unwrap();
    db.execute("UPDATE chats SET thread=?", [A]).unwrap();
    assert!(matches!(found(&row, vec![]), Found::Chat(id) if id == chat));
    let ctx = h.ctx.clone();
    h.state_mut().request_open(&ctx, &cwd, &row);
    settle(&mut h);
    assert!(!started(&mut h));
    let opened = |h: &Panel| match h.state().benches[&cwd].front() {
        Some(Tab::Conversation(id, _)) => *id == chat,
        Some(Tab::Chat) => true,
        _ => false,
    };
    wait(&mut h, |h| opened(h));

    // Its own row, once a terminal goes on with it.
    let mut own = row.clone();
    own.log = None;
    own.chat = chat;
    assert!(matches!(found(&own, vec![]), Found::Chat(id) if id == chat));
    // Its shell went there through a link.
    let alias = temp.path().join("alias");
    std::os::unix::fs::symlink(&cwd, &alias).unwrap();
    let terminal = |id: Option<&str>| {
        let mut session = AgentSession::told("claude", None, false);
        session.id = id.map(Into::into);
        Running {
            id: Uuid::nil(),
            created_ms: 0,
            owner: None,
            folders: vec![alias.clone()],
            session: Some(session),
            name: "claude".into(),
            status: "Idle",
        }
    };
    let here = || vec![terminal(Some(B)), terminal(Some(A))];
    assert!(matches!(found(&own, here()), Found::Terminal(at) if at.has(&row)));
    let marks = |terminals: Vec<Running>, chats: &[(Uuid, &'static str)]| {
        let terminals = terminals.into_iter();
        let marks = Marks {
            terminals: terminals
                .filter_map(|t| Some((t.session?, t.status)))
                .collect(),
            chats: chats.iter().copied().collect(),
        };
        marks.of(&own).map(Mark::says)
    };
    let shown = &[(chat, "Working")];
    assert_eq!(marks(here(), shown).unwrap(), "Open in a terminal · Idle");
    assert_eq!(
        marks(vec![terminal(None)], shown).unwrap(),
        "Open in a chat · Working"
    );
    assert_eq!(marks(vec![terminal(None)], &[]), None);
    // Not known which one Claude has there, for a session no chat has.
    db.execute("DELETE FROM chats", []).unwrap();
    let unsure = |running| matches!(found(&row, running), Found::Unsure(all) if all.len() == 1);
    assert!(unsure(vec![terminal(None), terminal(Some(B))]));
}

#[test]
fn the_keys_of_the_search_field_go_through_the_rows() {
    let temp = tempfile::tempdir().unwrap();
    let (mut h, cwd) = listed(temp.path(), "claude", |root, cwd| {
        for (id, title, day) in [(A, "빌드 one", 7), (B, "빌드 two", 6), (C, "Other", 5)] {
            let log = claude(root, id, cwd, title);
            let text = fs::read_to_string(&log).unwrap();
            fs::write(&log, text.replace("2026-02-05", &format!("2026-02-0{day}"))).unwrap();
        }
    });
    let field = egui::Id::new("agent-search");
    // Whether a press is a repeated one, egui sees by the release that is missing.
    let event = |key, pressed| Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let send = |h: &mut Panel, events: Vec<Event>| {
        h.input_mut().events.extend(events);
        h.run_steps(3);
    };
    let press = |h: &mut Panel, key| send(h, vec![event(key, true), event(key, false)]);
    let marked = |h: &Panel| {
        let app = h.state();
        let mut rows = app.agent_list.rows.iter();
        rows.find(|row| app.agent_list.keys.marks(row.chat))
            .map(|row| row.title.clone())
    };
    let shell = Stand::new(h.state(), &cwd, "zsh");
    let tabs = vec![Tab::Terminal(Split::Leaf(shell.pane(&h))), Tab::Browser];
    (h.state_mut().benches).insert(cwd.clone(), Tabs::new(tabs, 1));
    shell.says("claude", "idle", B);
    look(&mut h);
    assert_eq!(marked(&h), None, "the keyboard is elsewhere");
    h.ctx.memory_mut(|m| m.request_focus(field));
    h.run_steps(3);
    assert_eq!(marked(&h).as_deref(), Some("빌드 one"));
    send(
        &mut h,
        vec![event(Key::ArrowDown, true), event(Key::ArrowDown, true)],
    );
    assert_eq!(marked(&h).as_deref(), Some("Other"));
    // The keyboard stays in the field, so a screen reader is told.
    let told = |h: &Panel| {
        let mut nodes = h.query_all_by_value("Other, 3 of 3");
        nodes.any(|node| node.accesskit_node().live() == egui::accesskit::Live::Polite)
    };
    assert!(told(&h));
    // No further than the last one.
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::ArrowUp);
    assert_eq!(marked(&h).as_deref(), Some("빌드 two"));
    assert!(h.ctx.memory(|m| m.has_focus(field)));
    assert!(!told(&h));
    // The text goes on where it was.
    for text in ["o", "t"] {
        send(&mut h, vec![Event::Text(text.into())]);
        press(&mut h, Key::ArrowUp);
    }
    assert_eq!(h.state().agent_search, "ot");
    h.state_mut().agent_search.clear();
    h.run_steps(3);

    // A syllable that is not finished: its keys are the input method's.
    let ime = |text: &str| Event::Ime(ImeEvent::Preedit(text.into()));
    send(&mut h, vec![Event::Ime(ImeEvent::Enabled), ime("빌")]);
    press(&mut h, Key::ArrowDown);
    let end = Event::Ime(ImeEvent::Commit("빌".into()));
    send(&mut h, vec![end, event(Key::Enter, true)]);
    // It is held down a little longer.
    send(&mut h, vec![event(Key::Enter, true)]);
    send(&mut h, vec![event(Key::Enter, false)]);
    assert_eq!(h.state().agent_search, "빌");
    assert!(h.ctx.memory(|m| m.has_focus(field)));
    assert!(!started(&mut h));
    assert!(!in_front(&h, &cwd, &shell));
    // The text changed, so the first match is marked again.
    assert_eq!(marked(&h).as_deref(), Some("빌드 one"));
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Enter);
    assert!(in_front(&h, &cwd, &shell));

    // Nothing to open: the keyboard stays.
    h.state_mut().agent_search = "nothing like it".into();
    h.ctx.memory_mut(|m| m.request_focus(field));
    h.run_steps(3);
    press(&mut h, Key::Enter);
    assert!(!started(&mut h));
    assert!(h.ctx.memory(|m| m.has_focus(field)));

    // Asked about a session that may be open, the user can go on in the field.
    let terminal = Stand::new(h.state(), &cwd, "claude");
    let tabs = vec![Tab::Terminal(Split::Leaf(terminal.pane(&h))), Tab::Browser];
    (h.state_mut().benches).insert(cwd.clone(), Tabs::new(tabs, 1));
    h.state_mut().agent_search.clear();
    h.run_steps(3);
    // The row marked before still is, once it is listed again.
    assert_eq!(marked(&h).as_deref(), Some("빌드 two"));
    press(&mut h, Key::ArrowUp);
    press(&mut h, Key::Enter);
    settle(&mut h);
    h.get_by_label(ASKED);
    h.key_press(Key::Escape);
    // The field may still have the keyboard from before the question.
    wait(&mut h, |h| {
        h.query_by_label(ASKED).is_none() && h.ctx.memory(|m| m.has_focus(field))
    });
    assert!(!started(&mut h));
}

#[test]
fn a_log_and_the_subagents_are_shown_and_never_changed() {
    let temp = tempfile::tempdir().unwrap();
    let (mut h, _) = listed(temp.path(), "claude", |root, cwd| {
        let log = claude(root, A, cwd, "Fix the build");
        let side = json!({"type":"user","isSidechain":true,
            "message":{"content":"Look for the cause"},"note":"\u{202e}"});
        write(
            &log.with_extension("").join("subagents/agent-a1.jsonl"),
            &[side],
        );
    });
    let log = h.state().agent_list.rows[0].log.clone().unwrap();
    let kept = fs::read(&log).unwrap();
    right_click(&mut h, "Fix the build");
    click(&mut h, "Open Log");
    let records = |h: &Panel| h.query_all_by_label_contains("{\"").next().is_some();
    wait(&mut h, records);
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.state().agent_list.log.is_none());
    assert!(!records(&h));

    click(&mut h, "1 subagent");
    wait(&mut h, |h| h.query_by_label("Look for the cause").is_some());
    let line = h.get_by_label("Look for the cause");
    // Its file was written a moment ago.
    let details = line.accesskit_node().description();
    assert_eq!(details.as_deref(), Some("Working · 1 msgs"));
    click(&mut h, "Look for the cause");
    wait(&mut h, records);
    assert!(h.query_all_by_label_contains("⟨U+202E⟩").next().is_some());
    click(&mut h, "Close log");
    assert!(h.state().agent_list.log.is_none());
    assert_eq!(fs::read(&log).unwrap(), kept);
    assert!(!started(&mut h));
}
