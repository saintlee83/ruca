//! An agent that was started by hand in a shell. Its hooks' files are written here, and this
//! test stands for its process and for the session's worker.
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
        let (mut app, path) = window(root)?;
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
            "CREATE TABLE resource_root(worker INTEGER,worker_born INTEGER,pid INTEGER,born INTEGER);
             ALTER TABLE input ADD COLUMN chat_enter INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE input ADD COLUMN chat_body INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE input ADD COLUMN reader INTEGER;
             CREATE TABLE typed_line(pending INTEGER NOT NULL, refused INTEGER NOT NULL);
             INSERT INTO typed_line VALUES(0,0);
             UPDATE session SET state='running',error=NULL,stop=0;",
        )
        .unwrap();
        let pid = std::process::id();
        db.execute(
            "INSERT INTO resource_root VALUES(0,0,?,?)",
            params![pid, birth(pid)],
        )
        .unwrap();
        let mut pane = Terminal::attach(app.sessions.open(id)?)?;
        pane.name = Some("Shell".into());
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
        let until = Instant::now() + Duration::from_secs(30);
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
            r#"{{"type":"{kind}","sessionId":"{id}","message":{{"role":"{kind}","content":"{text}"}}}}"#
        )
    };
    let mut lines = vec![line("user", "Fix it"), line("assistant", "Fixed.")];
    save(&file, &lines);

    // Neither while it works nor while it asks, which typing alone does not end.
    for (state, why) in [("working", "is working"), ("waiting", "asked you")] {
        shell.says(&mut h, "claude", state, id);
        click(&mut h, "Continue in chat");
        assert!(!shell.pane(&mut h).chat_visible(), "{state}");
        let error = h.state_mut().error.take().unwrap();
        assert!(error.contains(why), "{error}");
        h.run_steps(3);
    }
    shell.pane(&mut h).send_input(b"\x1b[C")?;
    shell.db.execute("DELETE FROM input", []).unwrap();
    click(&mut h, "Continue in chat");
    assert!(!shell.pane(&mut h).chat_visible());
    h.state_mut().error = None;

    shell.says(&mut h, "claude", "done", id);
    click(&mut h, "Continue in chat");
    assert!(shell.pane(&mut h).chat_visible());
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
    shell.pane(&mut h).follow_agent(false);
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
