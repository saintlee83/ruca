//! The reports are written as the hook writes them. No agent runs: the session's program is
//! this test.
use super::*;
use crate::{Desktop, Store, Tab, activity, egui, split::Split, tabs::Tabs};
use ruca_sessions::resources::birth;
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

struct Fixture {
    app: Desktop,
    workspace: PathBuf,
    report: PathBuf,
    _owner: fs::File,
}

impl Fixture {
    fn new(root: &Path) -> io::Result<Self> {
        crate::terminal::session_title::TEST_PROMPT.set(true);
        let store = Store::new(root.join("profile"));
        let folder = root.join("project");
        fs::create_dir(&folder)?;
        let workspace = store.add(&folder)?.path;
        let app = Desktop::new(store)?;
        // A folder as the worker starts nothing.
        assert!(app.sessions.start(&workspace, &[], &workspace).is_err());
        let id = app.sessions.list()?[0].id;
        let folder = root.join("profile/sessions").join(id.to_string());
        let owner = fs::File::options()
            .write(true)
            .open(folder.join("owner.lock"))?;
        owner.lock()?;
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
        let mut made = Self {
            app,
            workspace,
            report: folder.join("agent-report"),
            _owner: owner,
        };
        let session = made.app.sessions.open(id)?;
        let tab = Tab::Terminal(Split::Leaf(Terminal::attach(session)?));
        let tabs = Tabs::new(vec![tab], 0);
        made.app.benches.insert(made.workspace.clone(), tabs);
        // Linux can stamp a file a few milliseconds early, which makes a report older than the pane.
        std::thread::sleep(Duration::from_millis(20));
        Ok(made)
    }

    fn says(&self, state: &str) {
        self.agent_says("claude", state);
    }

    /// The session prints it.
    fn prints(&self, text: &str) {
        let folder = self.report.parent().unwrap();
        let db = rusqlite::Connection::open(folder.join("session.sqlite3")).unwrap();
        db.execute(
            "INSERT INTO output(end,data) SELECT coalesce(max(end),0)+length(?1),?1 FROM output",
            [text.as_bytes()],
        )
        .unwrap();
        db.execute_batch(
            "UPDATE session SET revision=revision+1,position=(SELECT max(end) FROM output)",
        )
        .unwrap();
    }

    fn agent_says(&self, agent: &str, state: &str) {
        let line = format!("{state} {} {agent}\n", std::process::id());
        fs::write(&self.report, line).unwrap();
        let own = fs::Permissions::from_mode(0o600);
        fs::set_permissions(&self.report, own).unwrap();
    }

    fn pane(&mut self) -> &mut Terminal {
        let tabs = self.app.benches.get_mut(&self.workspace).unwrap();
        let split = tabs.terminals_mut().next().unwrap();
        split.leaves_mut().remove(0)
    }

    /// The second's look at every pane; tells whether a window behind others asked for one.
    fn look(&mut self) -> bool {
        self.app.polled_at = Instant::now() - Duration::from_secs(5);
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            focused: false,
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| self.app.poll_sessions(ctx));
        out.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::RequestUserAttention(_)))
    }

    fn status(&mut self) -> &'static str {
        activity::status(self.pane())
    }
}

#[test]
fn a_report_decides_what_the_pane_shows_and_notifies_once() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    assert_eq!(f.pane().running_agent(), None);
    f.says("working");
    assert!(!f.look());
    assert_eq!(f.status(), "Working");
    // Started by hand in a shell, it is an agent's pane for as long as it runs.
    assert_eq!(f.pane().running_agent(), Some("claude"));
    assert!(f.app.session_marks(&f.workspace.clone()).0);
    f.says("waiting");
    assert!(f.look(), "it needs the user");
    assert_eq!(f.status(), "Needs attention");
    assert!(f.app.session_marks(&f.workspace.clone()).1, "it is unread");
    assert!(!f.look(), "told once");
    // Typing answers it; what it prints next says whether it goes on.
    f.pane().send_input(b"1")?;
    assert!(!f.look());
    assert_ne!(f.status(), "Needs attention");
    // Too short a turn to be seen working.
    f.pane().unseen = false;
    f.says("done");
    assert!(f.look(), "it finished");
    assert_eq!(f.status(), "Done");
    // Its last words are not work.
    f.pane().session.output_at = Some(Instant::now());
    f.look();
    assert_eq!(f.status(), "Done");
    // The setting is off: the pane is judged by its output again.
    f.app.settings.agent_status_hooks = false;
    f.look();
    assert_eq!(f.status(), "Working");
    assert_eq!(f.pane().running_agent(), None);
    Ok(())
}

#[test]
fn activity_learns_since_when_an_agent_is_in_its_state() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    let ago = |f: &mut Fixture| {
        let at = f.pane().changed_ms.unwrap();
        crate::sidebar::now_ms().saturating_sub(at) / 1000
    };
    // It has waited since before this window opened.
    f.says("waiting");
    let minute = std::time::SystemTime::now() - Duration::from_secs(60);
    let report = fs::File::options().write(true).open(&f.report)?;
    report.set_modified(minute)?;
    f.look();
    assert!((60..90).contains(&ago(&mut f)), "{}", ago(&mut f));
    f.says("working");
    f.look();
    assert!(ago(&mut f) < 30);
    // Output alone comes and goes all the time: its row moves once a minute, or with news.
    let guess = |f: &mut Fixture, news, before: u64| {
        let at = crate::sidebar::now_ms() - before * 1000;
        f.pane().changed_ms = Some(at);
        f.pane().time_news(news, true, None);
        f.pane().changed_ms != Some(at)
    };
    assert!(!guess(&mut f, false, 30));
    assert!(guess(&mut f, true, 30));
    assert!(guess(&mut f, false, 61));
    Ok(())
}

#[test]
fn agent_needs_input_can_be_silent_and_old_reports_are() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    f.app.settings.notify_needs_input = false;
    f.says("waiting");
    assert!(!f.look());
    assert_eq!(f.status(), "Needs attention");
    // A window opened later shows the state without a second notification.
    f.app.settings.notify_needs_input = true;
    let id = f.pane().id();
    *f.pane() = Terminal::attach(f.app.sessions.open(id)?)?;
    assert!(!f.look());
    assert_eq!(f.status(), "Needs attention");
    Ok(())
}

#[test]
fn an_answer_given_before_the_question_was_read_counts() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    // The window looks once a second. Denied within it, the agent says nothing more.
    f.says("waiting");
    std::thread::sleep(Duration::from_millis(30));
    f.pane().send_input(b"\x1b")?;
    f.look();
    assert_ne!(f.status(), "Needs attention");
    // Typed before the question came up, it is no answer.
    std::thread::sleep(Duration::from_millis(30));
    f.says("waiting");
    f.look();
    assert_eq!(f.status(), "Needs attention");
    Ok(())
}

#[test]
fn a_state_does_not_outlive_its_agent() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    let ago = |seconds| Instant::now() - Duration::from_secs(seconds);
    f.says("working");
    f.look();
    f.pane().reported.at = ago(200);
    f.pane().session.output_at = Some(ago(60));
    f.look();
    assert_eq!(f.status(), "Working", "it still draws");
    // The report of its end was lost.
    f.pane().session.output_at = None;
    f.pane().reported.at = ago(119);
    f.look();
    assert_eq!(f.status(), "Working");
    f.pane().reported.at = ago(121);
    f.look();
    assert_ne!(f.status(), "Working");
    // Escape: no hook tells of it, and the agent falls quiet.
    f.says("working");
    f.look();
    assert_eq!(f.status(), "Working");
    f.pane().reported.at = ago(9);
    f.pane().reported.typed = Some(ago(7));
    f.look();
    assert_ne!(f.status(), "Working");
    // The next prompt is being typed: what that prints is no work of the turn before.
    f.pane().session.output_at = Some(ago(3));
    f.look();
    assert_ne!(f.status(), "Working");
    // The terminal ended.
    f.says("waiting");
    f.look();
    assert_eq!(f.status(), "Needs attention");
    let folder = f.report.parent().unwrap().to_owned();
    let db = rusqlite::Connection::open(folder.join("session.sqlite3")).unwrap();
    db.execute("UPDATE session SET state='exited',code=0", [])
        .unwrap();
    f.look();
    assert!(!f.pane().needs_you());
    Ok(())
}

fn codex(state: &str) -> String {
    format!("\x1b]7501;state={state}:app=codex\x1b\\")
}

#[test]
fn codex_says_in_its_terminal_what_it_does() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    f.pane().title = "codex".into();
    f.prints(&codex("working"));
    assert!(!f.look());
    assert_eq!(f.status(), "Working");
    f.prints(&codex("blocked"));
    assert!(f.look(), "it needs the user");
    assert_eq!(f.status(), "Needs attention");
    assert!(!f.look(), "told once");
    // It says itself when it has its answer: a key that only moves the choice is none.
    f.pane().send_input(b"\x1b[B")?;
    f.look();
    assert_eq!(f.status(), "Needs attention");
    f.prints(&codex("working"));
    f.look();
    assert_eq!(f.status(), "Working");
    // A long quiet command is work all the same.
    f.pane().session.output_at = Some(Instant::now() - Duration::from_secs(600));
    f.look();
    assert_eq!(f.status(), "Working");
    f.pane().unseen = false;
    f.prints(&codex("done"));
    assert!(f.look(), "it finished");
    assert_eq!(f.status(), "Done");
    // Without hooks of Ruca's, the setting changes nothing.
    f.app.settings.agent_status_hooks = false;
    f.prints(&codex("blocked"));
    f.look();
    assert_eq!(f.status(), "Needs attention");
    // A window opened later knows it, and does not tell it again.
    let id = f.pane().id();
    *f.pane() = Terminal::attach(f.app.sessions.open(id)?)?;
    f.pane().title = "codex".into();
    assert!(!f.look());
    assert_eq!(f.status(), "Needs attention");
    f.prints("\x1b]7501;state=clear\x1b\\");
    f.look();
    assert!(!f.pane().needs_you());
    Ok(())
}

#[test]
fn a_program_in_another_pane_cannot_speak_as_codex() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    for title in ["zsh", "claude"] {
        f.pane().title = title.into();
        f.prints(&codex("blocked"));
        assert!(!f.look(), "{title}");
        assert!(!f.pane().needs_you(), "{title}");
    }
    // Here and not in a test beside this one, as every process of a test is below its panes.
    f.pane().title = "zsh".into();
    let program = temp.path().join("codex");
    // Not by this process: what another test starts meanwhile would hold the file open for writing.
    let copied = std::process::Command::new("cp")
        .arg("/bin/sleep")
        .arg(&program)
        .status();
    assert!(copied?.success());
    let mut by_hand = std::process::Command::new(&program).arg("600").spawn()?;
    let until = Instant::now() + Duration::from_secs(90);
    // macOS checks a new program before it runs.
    while f.pane().running_agent().is_none() {
        assert!(Instant::now() < until, "it is not found");
        f.prints(&codex("working"));
        f.look();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(f.pane().running_agent(), Some("codex"));
    assert_eq!(f.status(), "Working");
    f.prints(&codex("blocked"));
    assert!(f.look(), "it needs the user");
    assert_eq!(f.status(), "Needs attention");
    assert!(!f.look(), "told once");
    // A window opened later knows it, and does not tell it again.
    let id = f.pane().id();
    *f.pane() = Terminal::attach(f.app.sessions.open(id)?)?;
    f.pane().title = "zsh".into();
    assert!(!f.look());
    assert_eq!(f.status(), "Needs attention");
    by_hand.kill()?;
    by_hand.wait()?;
    f.look();
    assert!(!f.pane().needs_you(), "it was killed");
    assert_eq!(f.pane().running_agent(), None);
    Ok(())
}

#[test]
fn copilot_and_gemini_wait_until_the_user_types() -> io::Result<()> {
    for agent in ["copilot", "gemini"] {
        let temp = tempfile::tempdir()?;
        let mut f = Fixture::new(&temp.path().canonicalize()?)?;
        f.agent_says(agent, "waiting");
        assert!(f.look(), "{agent}");
        assert_eq!(f.pane().running_agent(), Some(agent));
        assert_eq!(f.status(), "Needs attention");
        // Neither tells of a no.
        f.pane().send_input(b"\x1b")?;
        f.look();
        assert_ne!(f.status(), "Needs attention", "{agent}");
    }
    Ok(())
}

#[test]
fn opencode_waits_until_it_says_otherwise() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    f.agent_says("opencode", "waiting");
    assert!(f.look());
    f.pane().send_input(b"\x1b[C")?;
    f.look();
    assert_eq!(f.status(), "Needs attention");
    assert_eq!(f.pane().running_agent(), Some("opencode"));
    f.agent_says("opencode", "working");
    f.look();
    assert_eq!(f.status(), "Working");
    Ok(())
}

#[test]
fn a_tab_is_named_after_the_conversation_the_agent_has_open() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let mut f = Fixture::new(&root)?;
    let project = root.join("claude/projects/-elsewhere");
    fs::create_dir_all(&project)?;
    let [first, second, codex] = [(); 3].map(|()| Uuid::new_v4());
    for (id, title) in [(first, "Fix the parser"), (second, "Write the docs")] {
        let line = format!("{{\"type\":\"ai-title\",\"aiTitle\":\"{title}\"}}\n");
        fs::write(project.join(format!("{id}.jsonl")), line)?;
    }
    let opens = |f: &Fixture, id: Uuid| {
        let file = f.report.with_file_name("agent-conversation");
        fs::write(&file, format!("{} {id}\n", std::process::id())).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        f.says("working");
    };
    let ctx = egui::Context::default();
    let named = |f: &mut Fixture, title: &str| {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            let pane = f.pane();
            pane.poll();
            pane.go_to_told(Some(root.join("claude")));
            pane.follow_title(&ctx);
            if pane.label() == title {
                return;
            }
            assert!(Instant::now() < until, "{} is not {title}", pane.label());
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let program = f.pane().label().to_owned();
    // Started by hand in a shell.
    opens(&f, first);
    named(&mut f, "Fix the parser");
    // The user picked another one in a menu.
    opens(&f, second);
    named(&mut f, "Write the docs");
    // A terminal kept from an earlier run of Ruca.
    let id = f.pane().id();
    *f.pane() = Terminal::attach(f.app.sessions.open(id)?)?;
    named(&mut f, "Write the docs");
    // It is what the agent says, and not the line typed, that leaves a conversation.
    f.pane().note_input(b"/clear\r");
    named(&mut f, "Write the docs");
    // An agent that Codex runs does not name Codex's pane.
    f.pane().started_with(&["codex".into()]);
    assert_eq!(f.pane().told_conversation(), None);
    f.pane().started_with(&["claude".into()]);
    f.pane().prompt = Some("A prompt of the second".into());
    opens(&f, codex);
    // One without a title yet has neither the last one's nor its prompt.
    named(&mut f, &program);
    f.pane().argv = None;
    opens(&f, first);
    named(&mut f, "Fix the parser");
    // The agent ended, and its shell goes on.
    f.pane().reported.on = false;
    named(&mut f, &program);
    Ok(())
}

#[test]
fn a_turn_that_ends_behind_another_program_s_window_is_told_and_stays_unread() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    let ctx = egui::Context::default();
    crate::configure_style(&ctx);
    let draw = |f: &mut Fixture, focused| {
        let input = egui::RawInput {
            focused,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| f.pane().show(ui));
        });
    };
    f.says("working");
    draw(&mut f, false);
    f.look();
    f.says("done");
    draw(&mut f, false);
    assert!(f.look(), "the pane is in front, but the user is elsewhere");
    draw(&mut f, false);
    assert!(f.pane().unseen, "nobody has looked yet");
    draw(&mut f, true);
    assert!(!f.pane().unseen);
    f.says("working");
    f.look();
    f.says("done");
    draw(&mut f, true);
    assert!(!f.look(), "seen as it ended");
    Ok(())
}

#[test]
fn a_bell_and_the_end_of_its_turn_are_one_notification() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    f.app.settings.notify_bell = true;
    let sent = || crate::notify::SENT.take();
    f.says("working");
    f.look();
    sent();
    f.prints("\x07");
    f.says("done");
    f.look();
    assert_eq!(sent().len(), 1);
    f.prints("\x07");
    f.look();
    assert_eq!(sent(), Vec::<String>::new(), "told a moment ago");
    // A question is told all the same.
    f.says("waiting");
    f.look();
    let said = sent();
    assert!(
        matches!(&said[..], [one] if one.ends_with("needs your input.")),
        "{said:?}"
    );
    Ok(())
}

#[test]
fn a_first_prompt_counts_only_where_an_agent_that_was_started_here_reads_it() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    let prompt = b"Fix the login page\r";
    let own = Some(("Fix the login page".to_owned(), true));
    let next = |f: &mut Fixture, state: &str| {
        // Two reports in one tick of the file system's clock would be one.
        std::thread::sleep(Duration::from_millis(20));
        f.says(state);
        f.pane().poll();
        f.pane().take_work()
    };
    let starts = |f: &mut Fixture, argv: &[&str]| {
        let argv: Vec<_> = argv.iter().map(Into::into).collect();
        f.pane().started_with(&argv);
        f.pane().title = "claude".into();
    };
    // A shell's line, and one kept from an earlier run of Ruca in the middle of a conversation.
    assert_eq!(next(&mut f, "idle"), None);
    f.pane().note_input(prompt);
    f.pane().title = "claude".into();
    f.pane().note_input(prompt);
    assert_eq!(next(&mut f, "working"), None);

    // What was typed first where the agent has not said a word can be a password.
    fs::remove_file(&f.report)?;
    f.pane().reported = Default::default();
    let setup = ["/bin/sh", "-c", "./setup\nexec \"$@\"", "sh", "claude"];
    starts(&mut f, &setup);
    f.pane().note_input(b"correct horse battery\r");
    assert_eq!(next(&mut f, "idle"), None);
    // Nor is it a prompt when the agent does not set to work.
    for other in [&b"claude opus\r"[..], b"/add-dir ~/my files\r", b"/init\r"] {
        f.pane().note_input(other);
        assert_eq!(next(&mut f, "idle"), None);
    }
    f.pane().note_input(b"/init\r");
    assert_eq!(next(&mut f, "working"), None);
    // An answer, whatever the pane made of the question once a key was pressed.
    assert_eq!(next(&mut f, "waiting"), None);
    f.pane().note_input(b"1\r");
    assert_eq!(next(&mut f, "done"), None);
    f.pane().note_input(prompt);
    // Too short a turn to be seen working.
    assert_eq!(next(&mut f, "done"), own);
    f.pane().note_input(b"And the other page\r");
    assert_eq!(next(&mut f, "working"), None);

    // The agent got something first that cannot be told.
    for missed in [&b"Fix the login\x1b[D page\r"[..], b"Use my password\r"] {
        assert_eq!(next(&mut f, "idle"), None);
        starts(&mut f, &["claude"]);
        if missed.starts_with(b"Use") {
            assert_eq!(next(&mut f, "waiting"), None);
        }
        f.pane().note_input(missed);
        assert_eq!(next(&mut f, "working"), None);
        assert_eq!(next(&mut f, "done"), None);
        f.pane().note_input(b"And the other page\r");
        assert_eq!(next(&mut f, "working"), None);
    }

    starts(&mut f, &["claude", "--", "Fix the login page"]);
    assert_eq!(f.pane().take_work(), own);
    // Behind a setup script the agent gets it later, whatever the script asks for.
    starts(
        &mut f,
        &[&setup[..], &["--", "Fix the login page"]].concat(),
    );
    f.pane().note_input(b"correct horse battery\r");
    assert_eq!(f.pane().take_work(), None);
    assert_eq!(next(&mut f, "idle"), None);
    assert_eq!(next(&mut f, "working"), own);

    starts(&mut f, &["claude"]);
    assert_eq!(next(&mut f, "idle"), None);
    let _ = f.pane().type_from_cli("Fix the login page", true, false);
    let theirs = own.clone().map(|(text, _)| (text, false));
    assert_eq!(next(&mut f, "working"), theirs);

    // Without the setting nothing is kept, not even for when it is turned on again.
    starts(&mut f, &["claude"]);
    assert_eq!(next(&mut f, "idle"), None);
    f.pane().note_input(prompt);
    let ctx = egui::Context::default();
    for on in [false, true] {
        f.app.settings.workspace_auto_name = on;
        f.app.name_workspaces(&ctx, &[]);
    }
    assert_eq!(next(&mut f, "working"), None);
    Ok(())
}

#[test]
fn an_answer_to_the_agent_s_question_is_not_its_title() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    let types = |f: &mut Fixture, line: &[u8]| {
        f.pane().poll();
        f.pane().note_input(line);
        f.pane().label().to_owned()
    };
    for (agent, answer, prompt) in [("gemini", "waiting", "idle"), ("claude", "working", "done")] {
        f.pane().started_with(&[agent.into()]);
        f.pane().title = agent.into();
        f.agent_says(agent, answer);
        assert_eq!(types(&mut f, b"correct horse battery\r"), agent);
        std::thread::sleep(Duration::from_millis(20));
        f.agent_says(agent, prompt);
        assert_eq!(types(&mut f, b"Fix the login page\r"), "Fix the login page");
    }
    // One that never says a word.
    fs::remove_file(&f.report)?;
    f.pane().reported = Default::default();
    f.pane().started_with(&["goose".into()]);
    assert_eq!(types(&mut f, b"Write the docs\r"), "Write the docs");
    Ok(())
}

/// Codex says its state to the terminal.
#[test]
fn a_first_prompt_typed_to_codex_counts_too() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    f.pane().started_with(&["codex".into()]);
    let mut turn = |state: &str| {
        f.pane().note_input("로그인 페이지를 고쳐줘\r".as_bytes());
        f.prints(&codex(state));
        f.pane().poll();
        f.pane().take_work()
    };
    // It was not ready, as while it asks to sign in.
    assert_eq!(turn("idle"), None);
    let own = ("로그인 페이지를 고쳐줘".to_owned(), true);
    assert_eq!(turn("working"), Some(own));
    Ok(())
}

#[test]
fn a_pick_in_a_menu_of_the_prompt_can_be_another_session() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut f = Fixture::new(&temp.path().canonicalize()?)?;
    let id = "11111111-1111-4111-8111-111111111111";
    let mut types = |keys: &[u8], state: &str| {
        f.pane()
            .started_with(&["codex", "resume", id].map(Into::into));
        f.prints(&codex(state));
        f.pane().poll();
        f.pane().note_input(keys);
        f.pane().agent_session().unwrap().is("codex", id)
    };
    assert!(types(b"Fix the build\r", "idle"));
    // What it offers for a command it wants to run.
    assert!(types(b"\x1b[B\r", "blocked"));
    // `/resume` from the lines before, or a session in its list of agents.
    assert!(!types(b"\x1b[A\r", "idle"));
    Ok(())
}
