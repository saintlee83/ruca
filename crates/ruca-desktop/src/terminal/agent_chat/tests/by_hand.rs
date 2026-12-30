//! An agent that says which conversation it has open, most of them started by hand in a shell. Its
//! hooks' files are written here, and this test stands for its process and the session's worker.
use super::*;
use crate::terminal::session_title::TEST_HOME;
use ruca_sessions::resources::birth;
use std::os::unix::fs::PermissionsExt;

struct ByHand {
    folder: PathBuf,
    db: Connection,
    path: PathBuf,
    _owner: fs::File,
}

impl ByHand {
    fn window(root: &Path) -> io::Result<(Self, Window)> {
        let (app, path) = window(root)?;
        // A folder as the worker starts nothing.
        assert!(app.sessions.start(&path, &[], &path).is_err());
        let id = app.sessions.list()?[0].id;
        let folder = root.join("state/sessions").join(id.to_string());
        let owner = fs::File::options()
            .write(true)
            .open(folder.join("owner.lock"))?;
        owner.lock()?;
        let db = Connection::open(folder.join("session.sqlite3")).unwrap();
        // As the worker leaves it when the shell runs.
        db.execute_batch(
            "ALTER TABLE input ADD COLUMN chat_enter INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE input ADD COLUMN chat_body INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE input ADD COLUMN reader INTEGER;
             CREATE TABLE typed_line(pending INTEGER NOT NULL, refused INTEGER NOT NULL);
             INSERT INTO typed_line VALUES(0,0);
             UPDATE session SET state='running',error=NULL,stop=0;",
        )
        .unwrap();
        let mut pane = Terminal::attach(app.sessions.open(id)?)?;
        pane.name = Some("Shell".into());
        Self::shown(app, pane, folder, db, path, owner)
    }

    /// The same for one that Ruca started with Continue in CLI.
    fn managed(root: &Path, provider: Provider) -> io::Result<(Self, Window, Uuid)> {
        let (app, path) = window(root)?;
        let fixture = Fixture::of(provider, &app, &path)?;
        let reader = "ALTER TABLE input ADD COLUMN reader INTEGER";
        fixture.db.execute(reader, []).unwrap();
        let pane = fixture.terminal(&app, "Agent")?;
        let folder = root.join("state/sessions").join(fixture.id.to_string());
        let thread = fixture.source.thread();
        let (made, h) = Self::shown(app, pane, folder, fixture.db, path, fixture._owner)?;
        Ok((made, h, thread))
    }

    fn shown(
        mut app: Desktop,
        pane: Terminal,
        folder: PathBuf,
        db: Connection,
        path: PathBuf,
        owner: fs::File,
    ) -> io::Result<(Self, Window)> {
        db.execute_batch(
            "CREATE TABLE resource_root(worker INTEGER,worker_born INTEGER,pid INTEGER,born INTEGER);",
        )
        .unwrap();
        let pid = std::process::id();
        db.execute(
            "INSERT INTO resource_root VALUES(0,0,?,?)",
            params![pid, birth(pid)],
        )
        .unwrap();
        app.benches.insert(
            path.clone(),
            Tabs::new(vec![Tab::Terminal(Split::Leaf(pane))], 0),
        );
        let made = Self {
            folder,
            db,
            path,
            _owner: owner,
        };
        Ok((made, paint(app)))
    }

    fn write(&self, name: &str, text: &str) {
        let file = self.folder.join(name);
        fs::write(&file, text).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn says(&self, h: &mut Window, agent: &str, state: &str, conversation: impl std::fmt::Display) {
        let pid = std::process::id();
        // Two reports within the clock's step would look like one.
        std::thread::sleep(Duration::from_millis(20));
        self.write("agent-conversation", &format!("{pid} {conversation}\n"));
        self.write("agent-report", &format!("{state} {pid} {agent}\n"));
        self.pane(h).poll();
        h.run_steps(3);
    }

    fn pane<'a>(&self, h: &'a mut Window) -> &'a mut Terminal {
        let tabs = h.state_mut().benches.get_mut(&self.path).unwrap();
        tabs.terminals_mut().next().unwrap().leaves_mut().remove(0)
    }

    fn view<'a>(&self, h: &'a mut Window) -> &'a LinkedChat {
        self.pane(h).linked_chat.as_ref().unwrap()
    }

    fn input(&self) -> Vec<(Vec<u8>, Option<u32>)> {
        let mut rows = self
            .db
            .prepare("SELECT data,reader FROM input ORDER BY id")
            .unwrap();
        rows.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn reads(&self, h: &mut Window, answer: &str) {
        let until = Instant::now() + Duration::from_secs(60);
        while self.view(h).turns.last().map(|t| t.answer.as_str()) != Some(answer) {
            assert!(Instant::now() < until, "{answer} is not shown");
            std::thread::sleep(Duration::from_millis(20));
            h.step();
        }
    }
}

fn save(path: &Path, lines: &[String]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, lines.join("\n") + "\n").unwrap();
}

fn offered(h: &Window) -> bool {
    h.query_all_by_label("Continue in chat").next().is_some()
}

fn shows(h: &Window, words: &str) -> bool {
    h.query_all_by_label_contains(words).next().is_some()
}

fn can_send(h: &Window) -> bool {
    let node = h.get_by_role_and_label(Role::Button, "Send");
    !node.accesskit_node().is_disabled()
}

#[test]
fn an_agent_started_by_hand_is_shown_as_a_chat_and_back() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (shell, mut h) = ByHand::window(&root)?;
    TEST_HOME.set(Some(root.join("home")));
    assert!(!offered(&h), "no agent runs");
    let id = Uuid::new_v4();
    let file = root.join(format!("home/.claude/projects/-project/{id}.jsonl"));
    let line = |kind: &str, text: &str| {
        format!(
            r#"{{"type":"{kind}","sessionId":"{id}","message":{{"role":"{kind}","content":[{{"type":"text","text":"{text}"}}]}}}}"#
        )
    };
    let mut lines = vec![line("user", "Fix it"), line("assistant", "Fixed.")];
    save(&file, &lines);

    // It is shown while it works and while it asks, which typing alone does not end, and says so.
    for (state, why) in [("working", "is working"), ("waiting", "asked you")] {
        shell.says(&mut h, "claude", state, id);
        click(&mut h, "Continue in chat");
        assert!(shell.pane(&mut h).chat_visible(), "{state}");
        assert!(shows(&h, why), "{state}");
        text(&mut h, "x");
        assert!(!can_send(&h), "{state}");
        h.key_press(Key::Backspace);
        // The way there stands below what the terminal shows, besides the one in the pane's bar.
        let ways = h.query_all_by_label("Continue in terminal").count();
        assert_eq!(ways, if state == "waiting" { 2 } else { 1 });
        click(&mut h, "Continue in terminal");
    }
    shell.pane(&mut h).send_input(b"\x1b[C")?;
    shell.db.execute("DELETE FROM input", []).unwrap();
    click(&mut h, "Continue in chat");
    assert!(shows(&h, "asked you"));
    click(&mut h, "Continue in terminal");

    shell.says(&mut h, "claude", "done", id);
    click(&mut h, "Continue in chat");
    assert!(shell.pane(&mut h).chat_visible());
    assert!(!shows(&h, "asked you"));
    shell.reads(&mut h, "Fixed.");
    assert_eq!(shell.view(&mut h).turns[0].prompt, "Fix it");
    assert!(shell.input().is_empty(), "showing it sends nothing");
    assert!(
        h.state().sessions.chats()?.list()?.is_empty(),
        "nothing of it is kept"
    );

    // Somebody types in the terminal.
    text(&mut h, "Now test it");
    assert!(can_send(&h));
    shell
        .db
        .execute("UPDATE typed_line SET pending=1", [])
        .unwrap();
    h.run_steps(2);
    assert!(!can_send(&h));
    shell
        .db
        .execute("UPDATE typed_line SET pending=0", [])
        .unwrap();
    h.run_steps(2);
    click(&mut h, "Send");
    let pid = Some(std::process::id());
    assert_eq!(
        shell.input(),
        [(b"Now test it".to_vec(), pid), (b"\r".to_vec(), pid)]
    );
    assert!(shell.view(&mut h).draft.is_empty());

    // The worker found that the keys go elsewhere now.
    shell
        .db
        .execute_batch("DELETE FROM input; UPDATE typed_line SET refused=1")
        .unwrap();
    h.run_steps(3);
    assert_eq!(shell.view(&mut h).draft, "Now test it");
    assert!(shell.view(&mut h).error.is_some());
    click(&mut h, "Send");
    assert_eq!(shell.input().len(), 2);
    shell.db.execute("DELETE FROM input", []).unwrap();

    // It works on it, asks, and is done: only then the next message goes.
    text(&mut h, "And again");
    for state in ["working", "waiting"] {
        shell.says(&mut h, "claude", state, id);
        assert!(!can_send(&h), "{state}");
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert!(shell.input().is_empty(), "{state}");
    }
    lines.extend([line("user", "Now test it"), line("assistant", "Tested.")]);
    save(&file, &lines);
    shell.says(&mut h, "claude", "done", id);
    assert!(can_send(&h));
    shell.reads(&mut h, "Tested.");

    // Another window's message was held back, not the one the agent got from here.
    let refuse = |refused: bool| {
        shell
            .db
            .execute("UPDATE typed_line SET refused=?", [refused])
            .unwrap();
    };
    refuse(true);
    h.run_steps(3);
    assert_eq!(shell.view(&mut h).draft, "And again");
    refuse(false);

    // Another conversation is not the one shown.
    let other = Uuid::new_v4();
    shell.says(&mut h, "claude", "done", other);
    assert!(!can_send(&h));
    shell.says(&mut h, "claude", "done", id);

    click(&mut h, "Continue in terminal");
    assert!(!shell.pane(&mut h).chat_visible());
    click(&mut h, "Continue in chat");
    assert_eq!(shell.view(&mut h).draft, "And again");

    // Held back while the terminal is shown, it comes back in the chat of the next conversation.
    click(&mut h, "Send");
    click(&mut h, "Continue in terminal");
    shell.db.execute("DELETE FROM input", []).unwrap();
    refuse(true);
    shell.says(&mut h, "claude", "done", other);
    click(&mut h, "Continue in chat");
    h.run_steps(3);
    assert_eq!(shell.view(&mut h).draft, "And again");

    // The agent is gone and the shell reads the terminal.
    fs::remove_file(shell.folder.join("agent-report"))?;
    shell.pane(&mut h).follow_agent(false, false);
    h.state_mut().settings.agent_status_hooks = false;
    h.run_steps(3);
    assert!(!can_send(&h));
    click(&mut h, "Continue in terminal");
    assert!(!offered(&h));
    assert!(shell.input().is_empty());
    TEST_HOME.set(None);
    Ok(())
}

#[test]
fn copilot_started_by_hand_is_shown_from_its_own_history() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (shell, mut h) = ByHand::window(&root)?;
    TEST_HOME.set(Some(root.join("home")));
    let id = Uuid::new_v4();
    // Not saved yet.
    shell.says(&mut h, "copilot", "done", id);
    click(&mut h, "Continue in chat");
    let until = Instant::now() + Duration::from_secs(30);
    while shell.view(&mut h).history.problem().is_none() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(20));
        h.step();
    }
    let line = |kind: &str, data: &str| format!(r#"{{"type":"{kind}","data":{{{data}}}}}"#);
    save(
        &root.join(format!("home/.copilot/session-state/{id}/events.jsonl")),
        &[
            line("session.start", &format!(r#""sessionId":"{id}""#)),
            line("user.message", r#""content":"Ship it""#),
            line(
                "assistant.message",
                r#""content":"I look.","parentToolCallId":"t1""#,
            ),
            line("assistant.message", r#""content":"Shipped.""#),
        ],
    );
    shell.reads(&mut h, "Shipped.");
    let view = shell.view(&mut h);
    assert_eq!(view.turns[0].prompt, "Ship it");
    assert_eq!(view.history.problem(), None);
    text(&mut h, "Thanks");
    click(&mut h, "Send");
    assert_eq!(shell.input()[0].0, b"Thanks");
    TEST_HOME.set(None);
    Ok(())
}

#[test]
fn opencode_started_by_hand_is_shown_until_it_leaves_the_conversation() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (shell, mut h) = ByHand::window(&root)?;
    TEST_HOME.set(Some(root.join("home")));
    // Its first page has a prompt too, but no conversation yet.
    shell.says(&mut h, "opencode", "idle", "");
    assert!(!offered(&h));

    let folder = root.join("home/.local/share/opencode");
    fs::create_dir_all(&folder)?;
    let store = Connection::open(folder.join("opencode.db")).unwrap();
    store.pragma_update(None, "journal_mode", "WAL").unwrap();
    store
        .execute_batch(
            "CREATE TABLE session (id TEXT PRIMARY KEY);
             CREATE TABLE message (id TEXT, session_id TEXT, time_created INTEGER, data TEXT);
             CREATE TABLE part (id TEXT, message_id TEXT, data TEXT);
             INSERT INTO session VALUES ('ses_1'), ('ses_2');",
        )
        .unwrap();
    let say = |session: &str, at: i64, role: &str, text: &str| {
        store
            .execute(
                "INSERT INTO message VALUES (?2, ?1, ?2, json_object('role', ?3))",
                params![session, at, role],
            )
            .unwrap();
        store
            .execute(
                "INSERT INTO part VALUES (?1, ?1, json_object('type', 'text', 'text', ?2))",
                params![at, text],
            )
            .unwrap();
    };
    say("ses_1", 1, "user", "Ship it");
    say("ses_1", 2, "assistant", "I look.");
    say("ses_1", 3, "assistant", "Shipped.");
    say("ses_2", 4, "user", "Something else");
    shell.says(&mut h, "opencode", "done", "ses_1");
    click(&mut h, "Continue in chat");
    shell.reads(&mut h, "I look.\n\nShipped.");
    assert_eq!(shell.view(&mut h).turns.len(), 1);
    assert_eq!(shell.view(&mut h).turns[0].prompt, "Ship it");

    // A menu, or another conversation, of which the plugin tells without a new state.
    let pid = std::process::id();
    let goes = |h: &mut Window, id: &str| {
        shell.write("agent-conversation", &format!("{pid} {id}\n"));
        h.run_steps(3);
    };
    text(&mut h, "!ls");
    for id in ["", "ses_2"] {
        goes(&mut h, id);
        assert!(!can_send(&h), "{id}");
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert!(shell.input().is_empty(), "{id}");
    }
    goes(&mut h, "ses_1");
    assert!(can_send(&h));
    let pane = shell.pane(&mut h);
    pane.session.feed_find_fixture("\x1b[?2004h");
    click(&mut h, "Send");
    // Typed key by key, this would be a command for a shell.
    assert_eq!(shell.input()[0].0, b"\x1b[200~!ls\x1b[201~");
    say("ses_1", 5, "user", "!ls");
    say("ses_1", 6, "assistant", "Not a command.");
    shell.reads(&mut h, "Not a command.");
    TEST_HOME.set(None);
    Ok(())
}

/// The home folder that agents keep their history in here, and what is in a file of Claude's.
struct Claude(PathBuf);

impl Claude {
    fn at(root: &Path) -> Self {
        TEST_HOME.set(Some(root.join("home")));
        Self(root.join("home/.claude/projects/-project"))
    }

    fn save(&self, id: Uuid, said: &[(&str, serde_json::Value)]) {
        let lines: Vec<_> = said
            .iter()
            .map(|(kind, content)| {
                let text = serde_json::json!([{"type":"text","text":content}]);
                let content = if content.is_string() { &text } else { content };
                let message = serde_json::json!({"role":kind,"content":content});
                serde_json::json!({"type":kind,"sessionId":id,"message":message}).to_string()
            })
            .collect();
        save(&self.0.join(format!("{id}.jsonl")), &lines);
    }
}

impl Drop for Claude {
    fn drop(&mut self) {
        TEST_HOME.set(None);
    }
}

#[test]
fn a_chat_continued_in_claude_shows_claude_s_own_history_once_it_names_it() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (pane, mut h, thread) = ByHand::managed(&root, Provider::Claude)?;
    let claude = Claude::at(&root);
    let tool = serde_json::json!([{"type":"text","text":"I **look**."},
        {"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo test"}}]);
    claude.save(
        thread,
        &[("user", "In the terminal".into()), ("assistant", tool)],
    );
    let other = Uuid::new_v4();
    claude.save(
        other,
        &[("user", "secret".into()), ("assistant", "hidden".into())],
    );

    // Nobody knows yet what the terminal has open.
    click(&mut h, "Continue in chat");
    assert!(shows(&h, "saved answer"));
    assert!(shows(&h, "“Agent status hooks” in Settings"));
    pane.says(&mut h, "claude", "done", other);
    assert!(shows(&h, "saved answer"));
    assert!(shows(&h, "The agent has another conversation open."));
    assert!(!pane.view(&mut h).told);

    pane.says(&mut h, "claude", "working", thread);
    pane.reads(&mut h, "I **look**.");
    h.run_steps(3);
    assert!(!shows(&h, "saved answer"));
    assert!(!shows(&h, "Agent status hooks"));
    assert!(shows(&h, "In the terminal"));
    assert!(shows(&h, "cargo test"));
    assert!(shows(&h, "Working"));

    // The first key or Enter of a message could allow what it asks for.
    text(&mut h, "Go on");
    assert!(can_send(&h));
    pane.says(&mut h, "claude", "waiting", thread);
    assert!(shows(&h, "Waiting for your answer in the terminal"));
    assert!(shows(
        &h,
        "The agent asked you something. Answer it in the terminal. If you turned it down"
    ));
    assert!(!can_send(&h));
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(pane.input().is_empty());
    assert_eq!(pane.view(&mut h).draft, "Go on");

    // It stays with its own conversation.
    pane.says(&mut h, "claude", "done", other);
    std::thread::sleep(Duration::from_millis(2100));
    h.run_steps(5);
    assert!(shows(&h, "In the terminal"));
    assert!(shows(&h, "The agent has another conversation open."));
    assert!(!shows(&h, "secret"));
    assert!(!shows(&h, "hidden"));
    click(&mut h, "Send");
    assert!(pane.input().is_empty() && pane.view(&mut h).error.is_some());
    Ok(())
}

#[test]
fn a_chat_continued_in_copilot_sends_nothing_into_another_conversation() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (pane, mut h, thread) = ByHand::managed(&root, Provider::Copilot)?;
    click(&mut h, "Continue in chat");
    text(&mut h, "Go on");
    pane.says(&mut h, "copilot", "done", Uuid::new_v4());
    click(&mut h, "Send");
    assert!(pane.input().is_empty() && pane.view(&mut h).error.is_some());
    pane.says(&mut h, "copilot", "done", thread);
    click(&mut h, "Send");
    assert_eq!(pane.input()[0].0, b"Go on");
    Ok(())
}

#[test]
fn a_question_of_codex_is_told_in_the_chat_and_the_way_to_it_works() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (pane, mut h, _) = ByHand::managed(&root, Provider::Codex)?;
    click(&mut h, "Continue in chat");
    let asks = "The agent asked you something. Answer it in the terminal.";
    assert!(!shows(&h, asks));
    text(&mut h, "p");
    let says = |h: &mut Window, state: &str| {
        let said = format!("\x1b]7501;state={state}:app=codex\x1b\\");
        pane.pane(h).session.feed_find_fixture(&said);
        h.run_steps(3);
    };
    // Its dialog takes a letter for an answer.
    says(&mut h, "blocked");
    assert!(!can_send(&h));
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(pane.input().is_empty());
    says(&mut h, "working");
    assert!(can_send(&h) && !shows(&h, asks));
    says(&mut h, "blocked");
    let note = h.get_by_label(asks).rect();
    let ways = h.query_all_by_label("Continue in terminal");
    let way = ways.max_by(|a, b| a.rect().top().total_cmp(&b.rect().top()));
    let way = way.unwrap();
    assert!(
        (way.rect().top() - note.bottom()).abs() < 12.,
        "it stands by the words"
    );
    way.click();
    h.run_steps(3);
    assert!(!pane.pane(&mut h).chat_visible());
    assert!(pane.input().is_empty());
    Ok(())
}

#[test]
fn a_file_named_in_a_terminal_s_chat_opens_from_the_folder_of_its_agent() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (shell, mut h) = ByHand::window(&root)?;
    let claude = Claude::at(&root);
    let folder = shell.path.join("inner");
    fs::create_dir(&folder)?;
    fs::write(folder.join("a.rs"), "fn a() {}\n")?;
    let id = Uuid::new_v4();
    let answer = "See [the code](a.rs) and [another](../../secret.txt).";
    fs::write(root.join("secret.txt"), "no")?;
    claude.save(
        id,
        &[("user", "Where?".into()), ("assistant", answer.into())],
    );
    shell.pane(&mut h).cwd = folder;
    shell.says(&mut h, "claude", "done", id);
    click(&mut h, "Continue in chat");
    shell.reads(&mut h, answer);
    h.run_steps(3);
    let mut open = |link: &str| {
        h.get_by_role_and_label(Role::Link, link).click();
        h.run_steps(3);
        let front = h.state().front_tab();
        (
            matches!(front, Some(Tab::File(path)) if path == Path::new("inner/a.rs")),
            h.state().error.clone(),
        )
    };
    let (opened, error) = open("another");
    assert!(!opened && error.unwrap().contains("does not identify a file"));
    assert!(open("the code").0);
    Ok(())
}

#[test]
fn a_step_in_a_terminal_s_chat_tells_and_opens_files_from_the_folder_of_its_agent() -> io::Result<()>
{
    use serde_json::json;
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (shell, mut h) = ByHand::window(&root)?;
    let claude = Claude::at(&root);
    let folder = shell.path.join("inner");
    fs::create_dir(&folder)?;
    for name in ["a.rs", "b.rs"] {
        fs::write(folder.join(name), "one\ntwo\n")?;
    }
    let call = |name: &str, input: serde_json::Value| json!({"type":"tool_use","id":name,"name":name,"input":input});
    let calls = json!([
        call("Read", json!({"file_path":folder.join("a.rs"),"offset":2})),
        call("Grep", json!({"pattern":"one","path":folder})),
        call("Glob", json!({"pattern":"two","path":"sub"})),
        call(
            "Edit",
            json!({"file_path":folder.join("b.rs"),"old_string":"one","new_string":"1"})
        ),
    ]);
    let done = json!([{"type":"tool_result","tool_use_id":"Edit","content":"ok"}]);
    let id = Uuid::new_v4();
    claude.save(
        id,
        &[
            ("user", "Look".into()),
            ("assistant", calls),
            ("user", done),
        ],
    );
    // The shell went there through a link, which the agent has resolved.
    let link = root.join("link");
    std::os::unix::fs::symlink(&folder, &link)?;
    shell.pane(&mut h).cwd = link;
    shell.says(&mut h, "claude", "working", id);
    click(&mut h, "Continue in chat");
    let until = Instant::now() + Duration::from_secs(30);
    let run = "Reading 1 file, searching 2 times, and editing 1 file, Edited b.rs";
    while !shows(&h, run) {
        assert!(Instant::now() < until, "the steps are not shown");
        std::thread::sleep(Duration::from_millis(20));
        h.step();
    }
    click(&mut h, run);
    h.run_steps(3);
    for (name, told) in [("a.rs", "a.rs:2"), ("b.rs", "b.rs")] {
        let file = h.get_by_role_and_label(Role::Link, name);
        assert_eq!(file.accesskit_node().description().as_deref(), Some(told));
    }
    // Only the search that was not in the agent's own folder says where.
    assert_eq!(h.query_all_by_label("in").count(), 1);
    h.get_by_label("sub");
    for name in ["a.rs", "b.rs"] {
        h.get_by_role_and_label(Role::Link, name).click();
        h.run_steps(3);
        assert_eq!(h.state().error, None);
        let file = Path::new("inner").join(name);
        assert!(matches!(h.state().front_tab(), Some(Tab::File(path)) if *path == file));
        h.state_mut().benches.get_mut(&shell.path).unwrap().front = 0;
        h.run_steps(3);
    }
    Ok(())
}

#[test]
fn the_chat_of_a_terminal_keeps_its_place_and_has_the_window_s_find() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (shell, mut h) = ByHand::window(&root)?;
    let claude = Claude::at(&root);
    let id = Uuid::new_v4();
    let answer = "a line\n\n".repeat(80) + "the end";
    claude.save(
        id,
        &[
            ("user", "Tell".into()),
            ("assistant", answer.as_str().into()),
        ],
    );
    shell.says(&mut h, "claude", "done", id);
    click(&mut h, "Continue in chat");
    shell.reads(&mut h, &answer);
    h.run_steps(3);
    assert_eq!(shell.view(&mut h).scroll, None, "it opens at the end");
    shell.pane(&mut h).linked_chat.as_mut().unwrap().scroll = Some(300.);
    h.run_steps(3);
    click(&mut h, "Continue in terminal");
    click(&mut h, "Continue in chat");
    h.run_steps(3);
    assert_eq!(shell.view(&mut h).scroll, Some(300.));

    // The keys that size a chat's text do it here too.
    let size = |h: &Window| serde_json::to_value(&h.state().settings.chat_appearance).unwrap();
    let before = size(&h);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Plus);
    h.run_steps(3);
    assert_ne!(size(&h), before);

    let ctx = h.ctx.clone();
    let find = crate::shortcuts::Command::Find;
    assert!(h.state().palette_lists(&h.ctx, find));
    h.state_mut().run_command(&ctx, find);
    h.run_steps(3);
    text(&mut h, "the end");
    let until = Instant::now() + Duration::from_secs(30);
    while h.query_by_label("1/1").is_none() {
        assert!(Instant::now() < until, "nothing was found");
        std::thread::sleep(Duration::from_millis(20));
        h.step();
    }
    h.run_steps(30);
    assert_ne!(shell.view(&mut h).scroll, Some(300.));
    assert!(shell.view(&mut h).draft.is_empty());
    Ok(())
}

#[test]
fn a_reported_codex_or_gemini_session_is_read_without_typing_for_it() -> io::Result<()> {
    for agent in ["codex", "gemini"] {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let (shell, mut h) = ByHand::window(&root)?;
        let home = root.join("home");
        TEST_HOME.set(Some(home.clone()));
        let id = Uuid::new_v4().to_string();
        if agent == "codex" {
            shell.says(&mut h, agent, "done", &id);
            assert!(!offered(&h));
            assert!(shell.pane(&mut h).told_chat().is_none());
            h.state_mut().settings.follow_codex_threads = true;
            shell.pane(&mut h).follow_agent(true, true);
            let sessions = home.join(".codex/sessions/2026/01/01");
            let file = sessions.join(format!("rollout-2026-01-01T01-01-01-{id}.jsonl"));
            save(&file, &[
                format!(r#"{{"type":"session_meta","payload":{{"id":"{id}","source":"cli"}}}}"#),
                r#"{"type":"event_msg","payload":{"type":"user_message","message":"Check it"}}"#.into(),
                r#"{"type":"event_msg","payload":{"type":"agent_message","message":"Done"}}"#.into(),
            ]);
            save(
                &home.join(".codex/session_index.jsonl"),
                &[format!(r#"{{"id":"{id}","thread_name":"Checked"}}"#)],
            );
        } else {
            let folder = home.join(".gemini/tmp/project/chats");
            let file = folder.join(format!("session-2026-01-01-{}.jsonl", &id[..8]));
            save(
                &file,
                &[
                    format!(r#"{{"sessionId":"{id}"}}"#),
                    r#"{"type":"user","id":"u","content":"Check it"}"#.into(),
                    r#"{"type":"gemini","id":"a","content":"old"}"#.into(),
                    r#"{"$patch":{"id":"a","content":"Done"}}"#.into(),
                ],
            );
            let other = folder.join(format!("session-2026-01-02-{}.jsonl", &id[..8]));
            save(
                &other,
                &[
                    format!(r#"{{"sessionId":"{}"}}"#, Uuid::new_v4()),
                    r#"{"type":"user","id":"u","content":"Another chat"}"#.into(),
                ],
            );
        }
        shell.says(&mut h, agent, "done", &id);
        assert!(offered(&h));
        click(&mut h, "Continue in chat");
        shell.reads(&mut h, "Done");
        assert_eq!(shell.view(&mut h).turns[0].prompt, "Check it");
        assert!(shows(&h, "Last reported conversation"));
        assert!(h.query_by_role_and_label(Role::Button, "Send").is_none());
        assert!(shell.input().is_empty());
        if agent == "codex" {
            let deadline = Instant::now() + Duration::from_secs(60);
            while shell.pane(&mut h).session_title() != Some("Checked") {
                assert!(Instant::now() < deadline);
                h.step();
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        click(&mut h, "Continue in terminal");
        assert!(!shell.pane(&mut h).chat_visible());
        if agent == "codex" {
            h.state_mut().settings.follow_codex_threads = false;
            shell.pane(&mut h).follow_agent(true, false);
            assert!(shell.pane(&mut h).told_chat().is_none());
            assert!(shell.pane(&mut h).session_title().is_none());
            assert!(shell.pane(&mut h).linked_chat.is_none());
        }
        TEST_HOME.set(None);
    }
    Ok(())
}

#[test]
fn an_automation_or_older_worker_keeps_its_own_input_while_its_chat_is_open() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (shell, mut h) = ByHand::window(&root)?;
    let claude = Claude::at(&root);
    let id = Uuid::new_v4();
    claude.save(
        id,
        &[("user", "Audit".into()), ("assistant", "Done".into())],
    );
    shell.pane(&mut h).takes_messages = false;
    shell.says(&mut h, "claude", "done", id);
    click(&mut h, "Continue in chat");
    shell.reads(&mut h, "Done");
    assert!(h.query_by_role_and_label(Role::Button, "Send").is_none());
    assert!(shell.input().is_empty());
    drop(claude);
    Ok(())
}

#[test]
fn an_orchestration_draft_never_types_or_answers_a_waiting_terminal() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (shell, mut h) = ByHand::window(&root)?;
    let claude = Claude::at(&root);
    let id = Uuid::new_v4();
    claude.save(
        id,
        &[("user", "Example".into()), ("assistant", "Reply".into())],
    );
    shell.says(&mut h, "claude", "done", id);
    let stamp = shell.pane(&mut h).contact_key().unwrap();
    assert!(
        shell
            .pane(&mut h)
            .check_contact(&shell.path, &stamp)
            .is_ok()
    );
    shell.says(&mut h, "claude", "waiting", id);
    assert!(
        shell
            .pane(&mut h)
            .check_contact(&shell.path, &stamp)
            .is_err()
    );
    assert!(shell.pane(&mut h).insert_contact("yes".into()).is_err());
    assert!(shell.input().is_empty());
    let next = Uuid::new_v4();
    shell.says(&mut h, "claude", "done", next);
    assert!(
        shell
            .pane(&mut h)
            .check_contact(&shell.path, &stamp)
            .is_err()
    );
    let stamp = shell.pane(&mut h).contact_key().unwrap();
    shell
        .pane(&mut h)
        .check_contact(&shell.path, &stamp)
        .map_err(io::Error::other)?;
    shell
        .pane(&mut h)
        .insert_contact("Check this first".into())
        .map_err(io::Error::other)?;
    assert_eq!(shell.view(&mut h).draft, "Check this first");
    assert!(shell.pane(&mut h).chat_visible());
    assert!(
        shell
            .pane(&mut h)
            .insert_contact("overwrite".into())
            .is_err()
    );
    assert_eq!(shell.view(&mut h).draft, "Check this first");
    assert!(shell.input().is_empty());
    Ok(())
}

fn codex_log(root: &Path, id: Uuid) {
    let home = root.join("home");
    TEST_HOME.set(Some(home.clone()));
    save(
        &home.join(format!(".codex/sessions/2026/01/01/rollout-2026-01-01T01-01-01-{id}.jsonl")),
        &[
            format!(r#"{{"type":"session_meta","payload":{{"id":"{id}","source":"cli"}}}}"#),
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"From hook"}}"#.into(),
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"Hook-only reply"}}"#.into(),
        ],
    );
    save(
        &home.join(".codex/session_index.jsonl"),
        &[format!(
            r#"{{"id":"{id}","thread_name":"Hook-only title"}}"#
        )],
    );
}

#[test]
fn a_managed_codex_keeps_the_original_chat_and_unsent_input_after_opt_out() -> io::Result<()> {
    for hooks in [true, false] {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let (pane, mut h, id) = ByHand::managed(&root, Provider::Codex)?;
        codex_log(&root, id);
        h.state_mut().settings.follow_codex_threads = true;
        pane.pane(&mut h).follow_agent(true, true);
        let source = pane.pane(&mut h).chat_source().unwrap();
        pane.says(&mut h, "codex", "done", id);
        click(&mut h, "Continue in chat");
        pane.reads(&mut h, "Hook-only reply");
        assert!(pane.view(&mut h).own && pane.view(&mut h).told);
        text(&mut h, "My unsent message");
        assert_eq!(pane.view(&mut h).draft, "My unsent message");
        if !hooks {
            click(&mut h, "Continue in terminal");
        }

        h.state_mut().settings.agent_status_hooks = hooks;
        h.state_mut().settings.follow_codex_threads = !hooks;
        pane.pane(&mut h).follow_agent(hooks, !hooks);
        h.run_steps(4);
        assert_eq!(pane.pane(&mut h).chat_visible(), hooks);
        assert_eq!(pane.pane(&mut h).chat_source(), Some(source));
        assert!(pane.pane(&mut h).unsent_message());
        assert!(pane.pane(&mut h).told_chat().is_none());
        let view = pane.view(&mut h);
        assert!(!view.own && !view.told && view.local.is_none());
        assert_eq!(view.turns.last().unwrap().answer, "saved answer");
        assert_eq!(view.draft, "My unsent message");
        if !hooks {
            click(&mut h, "Continue in chat");
        }
        assert!(shows(&h, "saved answer"));
        assert!(!shows(&h, "Hook-only reply"));
        pane.says(&mut h, "codex", "done", id);
        assert_eq!(pane.view(&mut h).draft, "My unsent message");
        assert!(!pane.view(&mut h).told);
        assert!(pane.input().is_empty());
        TEST_HOME.set(None);
    }
    Ok(())
}

#[test]
fn a_hand_launched_codex_loses_its_history_immediately_on_opt_out() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let (shell, mut h) = ByHand::window(&root)?;
    let id = Uuid::new_v4();
    codex_log(&root, id);
    h.state_mut().settings.follow_codex_threads = true;
    shell.pane(&mut h).follow_agent(true, true);
    shell.says(&mut h, "codex", "done", id);
    click(&mut h, "Continue in chat");
    shell.reads(&mut h, "Hook-only reply");
    h.state_mut().settings.follow_codex_threads = false;
    shell.pane(&mut h).follow_agent(true, false);
    shell.says(&mut h, "codex", "done", id);
    assert!(shell.pane(&mut h).linked_chat.is_none());
    assert!(shell.pane(&mut h).told_chat().is_none());
    assert!(shell.pane(&mut h).session_title().is_none());
    assert!(!offered(&h) && !shows(&h, "Hook-only reply"));
    assert!(shell.input().is_empty());
    TEST_HOME.set(None);
    Ok(())
}

#[test]
fn a_reviewed_draft_needs_another_review_after_switching_cli_conversations() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let (shell, mut h) = ByHand::window(&root)?;
    let claude = Claude::at(&root);
    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
    for id in [first, second] {
        claude.save(
            id,
            &[("user", "Question".into()), ("assistant", "Done".into())],
        );
    }
    shell.says(&mut h, "claude", "done", first);
    let original = "Review before publishing";
    shell
        .pane(&mut h)
        .insert_contact(original.into())
        .map_err(io::Error::other)?;
    h.run_steps(4);
    assert!(can_send(&h));
    let activate = |h: &mut Window, label: &str| {
        // The pane header exposes its controls on focus or hover. Reviewing
        // a draft leaves focus in the dialog rather than the terminal.
        if label.starts_with("Continue in ") {
            h.get_all_by_role_and_label(Role::Button, label)
                .next()
                .unwrap()
                .hover();
            h.run_steps(3);
        }
        h.get_all_by_role_and_label(Role::Button, label)
            .find(|button| !button.accesskit_node().is_disabled())
            .unwrap_or_else(|| panic!("expected an enabled {label}"))
            .click_accesskit();
        h.run_steps(5);
    };
    let change = |h: &mut Window, id: Uuid| {
        assert!(shell.view(h).reviewing.is_none());
        activate(h, "Continue in terminal");
        assert!(!shell.view(h).visible);
        shell.says(h, "claude", "done", id);
        activate(h, "Continue in chat");
        assert!(shell.view(h).visible);
        assert_eq!(shell.view(h).thread, id.to_string());
    };
    change(&mut h, second);
    assert!(!can_send(&h));
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(shell.input().is_empty());
    click(&mut h, "Review draft destination…");
    assert!(shows(&h, &first.to_string()) && shows(&h, &second.to_string()));
    activate(&mut h, "Cancel");
    assert!(shell.view(&mut h).reviewing.is_none());
    assert_eq!(shell.view(&mut h).draft, original);
    assert!(!can_send(&h));
    change(&mut h, first);
    assert!(can_send(&h));
    change(&mut h, second);
    click(&mut h, "Review draft destination…");
    // A session change while the authorization dialog is open invalidates it.
    shell.says(&mut h, "claude", "done", first);
    assert!(h.query_by_label("Use draft here").is_none());
    assert!(shell.input().is_empty());
    shell.says(&mut h, "claude", "done", second);
    assert!(!can_send(&h));
    click(&mut h, "Review draft destination…");
    activate(&mut h, "Use draft here");
    assert!(shell.view(&mut h).reviewing.is_none());
    assert_eq!(shell.view(&mut h).draft, original);
    assert!(can_send(&h));
    assert!(shell.input().is_empty(), "a review cannot type or send");
    click(&mut h, "Send");
    assert_eq!(shell.input()[0].0, original.as_bytes());
    Ok(())
}

#[test]
fn an_initial_empty_codex_rollout_keeps_local_answers_but_a_later_reset_clears_them()
-> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let (pane, mut h, _) = ByHand::managed(&root, Provider::Codex)?;
    click(&mut h, "Continue in chat");
    let view = pane.pane(&mut h).linked_chat.as_mut().unwrap();
    let empty = || history::Shown {
        turns: Default::default(),
        earlier: false,
    };
    view.followed(empty());
    assert_eq!(view.turns.last().unwrap().answer, "saved answer");
    assert!(!view.own && view.local.is_none());
    let mut rollout = view.turns.as_ref().clone();
    rollout.last_mut().unwrap().answer = "Real reply".into();
    view.followed(history::Shown {
        turns: Arc::new(rollout),
        earlier: false,
    });
    assert!(view.own);
    assert_eq!(view.turns.last().unwrap().answer, "Real reply");
    view.followed(empty());
    assert!(view.turns.is_empty());
    Ok(())
}

#[test]
fn opting_out_after_codex_changed_sessions_cannot_reenable_sending() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let (pane, mut h, id) = ByHand::managed(&root, Provider::Codex)?;
    codex_log(&root, id);
    h.state_mut().settings.follow_codex_threads = true;
    pane.pane(&mut h).follow_agent(true, true);
    pane.says(&mut h, "codex", "done", id);
    click(&mut h, "Continue in chat");
    pane.reads(&mut h, "Hook-only reply");
    text(&mut h, "Still for the first session");
    pane.says(&mut h, "codex", "done", Uuid::new_v4());
    h.state_mut().settings.follow_codex_threads = false;
    pane.pane(&mut h).follow_agent(true, false);
    h.run_steps(4);
    assert!(!can_send(&h));
    assert_eq!(pane.view(&mut h).draft, "Still for the first session");
    assert!(pane.input().is_empty());
    h.state_mut().settings.follow_codex_threads = true;
    pane.pane(&mut h).follow_agent(true, true);
    pane.says(&mut h, "codex", "done", id);
    assert!(can_send(&h));
    assert!(pane.input().is_empty());
    TEST_HOME.set(None);
    Ok(())
}

#[test]
fn an_earlier_hand_written_draft_survives_a_read_only_codex_session_and_opt_out() -> io::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let (shell, mut h) = ByHand::window(&root)?;
    let claude = Claude::at(&root);
    let first = Uuid::new_v4();
    claude.save(
        first,
        &[("user", "Test".into()), ("assistant", "Ready".into())],
    );
    shell.says(&mut h, "claude", "done", first);
    click(&mut h, "Continue in chat");
    text(&mut h, "My original draft");
    click(&mut h, "Continue in terminal");

    let second = Uuid::new_v4();
    codex_log(&root, second);
    h.state_mut().settings.follow_codex_threads = true;
    shell.pane(&mut h).follow_agent(true, true);
    shell.says(&mut h, "codex", "done", second);
    click(&mut h, "Continue in chat");
    shell.reads(&mut h, "Hook-only reply");
    click(&mut h, "Continue in terminal");
    h.state_mut().settings.follow_codex_threads = false;
    shell.pane(&mut h).follow_agent(true, false);
    h.run_steps(4);
    assert!(shell.pane(&mut h).unsent_message());
    click(&mut h, "Review unsent draft");
    let detached = shell.view(&mut h);
    assert!(detached.read_only && !detached.told && detached.thread.is_empty());
    assert!(detached.turns.is_empty());
    assert_eq!(detached.draft, "My original draft");
    assert!(!shows(&h, "Hook-only reply"));
    assert!(h.query_by_role_and_label(Role::Button, "Send").is_none());
    click(&mut h, "Continue in terminal");
    shell.says(&mut h, "claude", "done", first);
    click(&mut h, "Continue in chat");
    assert_eq!(shell.view(&mut h).draft, "My original draft");
    assert!(can_send(&h));
    assert!(shell.input().is_empty());
    Ok(())
}
