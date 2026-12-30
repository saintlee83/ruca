use super::*;
use crate::{Store, resources::birth};
use rusqlite::params;
use std::{
    os::unix::fs::PermissionsExt,
    process::{Child, Command, Stdio},
};

/// A session whose program is this test. A folder as the worker cannot start one.
fn session(profile: &Path) -> io::Result<Session> {
    let store = Store::at(profile)?;
    assert!(store.start(profile, &[], profile).is_err());
    let session = store.open(store.list()?[0].id)?;
    let pid = std::process::id();
    let db = &session.db;
    db.execute_batch(
        "CREATE TABLE resource_root(worker INTEGER,worker_born INTEGER,pid INTEGER,born INTEGER);
         UPDATE session SET state='running';",
    )
    .unwrap();
    db.execute(
        "INSERT INTO resource_root VALUES(0,0,?,?)",
        params![pid, birth(pid)],
    )
    .unwrap();
    Ok(session)
}

/// A program that runs the hook in each line it is given as an agent would, with the text after
/// a tab as its input, and says how it ended and what it printed.
struct Agent(Child, io::BufReader<std::process::ChildStdout>);

impl Agent {
    fn start(profile: &Path, session: &Session) -> io::Result<Self> {
        let mut child = Command::new("/bin/sh")
            .args([
                "-c",
                r#"while IFS="	" read -r hook input; do
                    printf '%s' "$input" >input
                    /bin/sh -c "$hook" <input >output 2>&1
                    echo "$? $(cat output)"
                done"#,
            ])
            .current_dir(profile)
            .env("RUCA_HOME", profile)
            .env("RUCA_TERMINAL_HANDLE", session.id().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let out = io::BufReader::new(child.stdout.take().unwrap());
        Ok(Self(child, out))
    }

    fn runs(&mut self, state: State, input: &str) -> String {
        self.runs_as("claude", state, input)
    }

    fn runs_as(&mut self, agent: &str, state: State, input: &str) -> String {
        use io::BufRead;
        let hook = command(agent, state);
        writeln!(self.0.stdin.as_mut().unwrap(), "{hook}\t{input}").unwrap();
        let mut line = String::new();
        self.1.read_line(&mut line).unwrap();
        line
    }

    fn says(&mut self, state: State) {
        assert_eq!(self.runs(state, "{}"), "0 \n");
    }

    fn kill(mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

fn state(reports: &Reports) -> Option<State> {
    reports.current().map(|report| report.state)
}

#[test]
fn a_hook_reports_its_own_terminal_and_ends_with_the_agent() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().canonicalize()?;
    let session = session(&profile)?;
    let mut agent = Agent::start(&profile, &session)?;
    let mut reports = Reports::default();
    // Without the script nothing is written, and the agent sees a success all the same.
    agent.says(State::Working);
    assert!(!session.directory.join(REPORT).exists());
    set_script(&profile, true)?;
    for said in [State::Idle, State::Working, State::Waiting, State::Done] {
        agent.says(said);
        assert_eq!(reports.poll(&session), Some(true));
        assert_eq!(state(&reports), Some(said));
        assert_eq!(reports.poll(&session), None, "one report is told once");
    }
    // Only the state is kept, and only for this user.
    let secret = r#"{"prompt":"a secret","tool_input":{"command":"cat key"}}"#;
    assert_eq!(agent.runs(State::Working, secret), "0 \n");
    let file = session.directory.join(REPORT);
    let line = format!("working {} claude\n", agent.0.id());
    assert_eq!(fs::read_to_string(&file)?, line);
    let line = format!("{} \n", agent.0.id());
    assert_eq!(
        fs::read_to_string(session.directory.join(CONVERSATION))?,
        line
    );
    assert_eq!(file.metadata()?.permissions().mode() & 0o777, 0o600);
    // A window opened later knows the state, but it is no news.
    let mut later = Reports::default();
    assert_eq!(later.poll(&session), Some(false));
    assert_eq!(state(&later), Some(State::Working));
    agent.kill();
    assert_eq!(reports.poll(&session), None);
    assert_eq!(state(&reports), None);
    set_script(&profile, false)?;
    set_script(&profile, false)
}

#[test]
fn a_subagent_only_says_that_it_needs_the_user() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().canonicalize()?;
    let session = session(&profile)?;
    set_script(&profile, true)?;
    let mut agent = Agent::start(&profile, &session)?;
    let mut reports = Reports::default();
    let child = r#"{"agent_id":"a1","tool_name":"Bash"}"#;
    agent.says(State::Done);
    agent.runs(State::Working, child);
    reports.poll(&session);
    assert_eq!(state(&reports), Some(State::Done));
    agent.runs(State::Waiting, child);
    reports.poll(&session);
    assert_eq!(state(&reports), Some(State::Waiting));
    agent.runs(State::Working, child);
    reports.poll(&session);
    assert_eq!(state(&reports), Some(State::Working));
    // The turn ended, and the end of the subagent will start the next one.
    let left = |status| {
        format!(r#"{{"background_tasks":[{{"id":"a1","type":"subagent","status":"{status}"}}]}}"#)
    };
    agent.runs(State::Done, &left("running"));
    reports.poll(&session);
    assert_eq!(state(&reports), Some(State::Working));
    agent.runs(State::Done, &left("completed"));
    reports.poll(&session);
    assert_eq!(state(&reports), Some(State::Done));
    // One that quotes the key in its input is the agent itself.
    agent.runs(State::Waiting, r#"{"command":"echo \"agent_id\":"}"#);
    agent.runs(State::Working, child);
    reports.poll(&session);
    assert_eq!(state(&reports), Some(State::Waiting));
    agent.kill();
    Ok(())
}

#[test]
fn copilot_waits_only_when_it_asks_the_user() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().canonicalize()?;
    let session = session(&profile)?;
    set_script(&profile, true)?;
    let mut agent = Agent::start(&profile, &session)?;
    let mut reports = Reports::default();
    let mut said = |state_said, input: &str| {
        // It takes what a hook prints for an answer, and a failure before a tool for a no.
        assert_eq!(agent.runs_as("copilot", state_said, input), "0 \n");
        reports.poll(&session);
        let report = reports.current().unwrap();
        assert_eq!(report.agent, "copilot");
        report.state
    };
    let notice = |kind: &str| {
        let id = Uuid::new_v4();
        format!(
            r#"{{"session_id":"{id}","hook_event_name":"Notification","notification_type":"{kind}"}}"#
        )
    };
    // A release that ignores the matcher runs the hook for these too.
    assert_eq!(said(State::Working, "{}"), State::Working);
    for other in [
        notice("shell_completed"),
        r#"{"toolName":"bash","toolArgs":"{\"toolName\":\"ask_user\"}"}"#.to_owned(),
    ] {
        assert_eq!(said(State::Waiting, &other), State::Working, "{other}");
    }
    for asks in [
        notice("permission_prompt"),
        notice("elicitation_dialog"),
        r#"{"toolName":"ask_user","toolArgs":{"question":"Which?"}}"#.to_owned(),
    ] {
        assert_eq!(said(State::Waiting, &asks), State::Waiting, "{asks}");
        assert_eq!(said(State::Working, "{}"), State::Working);
    }
    let error = |recoverable| format!(r#"{{"error":{{}},"recoverable":{recoverable}}}"#);
    assert_eq!(said(State::Done, &error(true)), State::Working);
    assert_eq!(said(State::Done, &error(false)), State::Done);
    assert!(reports.current().unwrap().failed);
    agent.kill();
    Ok(())
}

#[test]
fn a_hook_names_the_conversation_the_user_has_open() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().canonicalize()?;
    let session = session(&profile)?;
    set_script(&profile, true)?;
    let mut agent = Agent::start(&profile, &session)?;
    let mut reports = Reports::default();
    let [first, second, foreign] = [(); 3].map(|()| Uuid::new_v4());
    let open = |reports: &Reports| -> Option<Uuid> {
        let id = reports.current()?.conversation?;
        Some(id.parse().unwrap())
    };
    // As claude 2.1.358 writes them.
    let event = |id: Uuid, rest: &str| {
        format!(r#"{{"session_id":"{id}","transcript_path":"/p/{id}.jsonl","cwd":"/p",{rest}}}"#)
    };
    let start = r#""hook_event_name":"SessionStart","source":"startup""#;
    agent.runs(State::Idle, &event(first, start));
    reports.poll(&session);
    assert_eq!(
        (state(&reports), open(&reports)),
        (Some(State::Idle), Some(first))
    );
    // The end of a turn is still its end, and what a tool was given is not the agent's.
    let input = format!(r#""tool_input":{{"session_id":"{foreign}"}}"#);
    agent.runs(State::Working, &event(first, &input));
    agent.runs(State::Done, &event(first, r#""background_tasks":[]"#));
    reports.poll(&session);
    assert_eq!(
        (state(&reports), open(&reports)),
        (Some(State::Done), Some(first))
    );
    // A subagent's question comes with the user's conversation.
    agent.runs(State::Waiting, &event(first, r#""agent_id":"a1""#));
    reports.poll(&session);
    assert_eq!(
        (state(&reports), open(&reports)),
        (Some(State::Waiting), Some(first))
    );
    let clear = r#""hook_event_name":"SessionStart","source":"clear""#;
    agent.runs(State::Idle, &event(second, clear));
    reports.poll(&session);
    assert_eq!(open(&reports), Some(second));
    // One opened later hears of it too.
    let mut later = Reports::default();
    later.poll(&session);
    assert_eq!(open(&later), Some(second));
    // What names another process, or no ID, changes nothing.
    let file = session.directory.join(CONVERSATION);
    let pid = agent.0.id();
    for text in [
        format!("1 {foreign}\n"),
        format!("{pid} {foreign}"),
        format!("{pid} ../{foreign}\n"),
        String::new(),
    ] {
        fs::write(&file, text)?;
        fs::write(
            session.directory.join(REPORT),
            format!("done {pid} claude\n"),
        )?;
        assert_eq!(reports.poll(&session), Some(true));
        assert_eq!(open(&reports), Some(second));
        let mut later = Reports::default();
        later.poll(&session);
        assert_eq!(open(&later), None);
    }
    // Copilot writes it another way. A subagent's hook can name a session of its own.
    let event = |id: Uuid, rest: &str| format!(r#"{{"sessionId":"{id}","timestamp":1{rest}}}"#);
    for (id, rest) in [
        (first, ""),
        (first, r#","recoverable":true"#),
        (foreign, r#","agentId":"a1""#),
    ] {
        agent.runs_as("copilot", State::Working, &event(id, rest));
        let mut later = Reports::default();
        later.poll(&session);
        assert_eq!(open(&later), Some(first), "{rest}");
    }
    agent.kill();
    Ok(())
}

#[test]
fn opencode_names_its_conversation_apart_from_its_state() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let session = session(&temp.path().canonicalize()?)?;
    let own = std::process::id();
    let write = |name: &str, text: &str| {
        let file = session.directory.join(name);
        fs::write(&file, text).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    };
    write(CONVERSATION, &format!("{own} \n"));
    write(REPORT, &format!("done {own} opencode\n"));
    let mut reports = Reports::default();
    // On its first page, in a menu, or what no plugin would write.
    for (line, open) in [
        (format!("{own} ses_1aB\n"), Some("ses_1aB")),
        (format!("{own} \n"), None),
        (format!("{own} ses_2\n"), Some("ses_2")),
        ("1 ses_1aB\n".into(), None),
        (format!("{own} ses_../a\n"), None),
        (format!("{own} {}\n", Uuid::nil()), None),
    ] {
        write(CONVERSATION, &line);
        reports.poll(&session);
        let report = reports.current().unwrap();
        assert_eq!(report.conversation.as_deref(), open, "{line}");
        assert_eq!(
            takes_no_message(&session.directory),
            open.is_none(),
            "{line}"
        );
    }
    write(CONVERSATION, &format!("{own} ses_1aB\n"));
    write(REPORT, &format!("waiting {own} opencode\n"));
    assert!(takes_no_message(&session.directory));
    // The others are asked only for their state.
    write(REPORT, &format!("done {own} claude\n"));
    assert!(!takes_no_message(&session.directory));
    Ok(())
}

#[test]
fn an_agent_started_by_the_agent_does_not_speak_for_it() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().canonicalize()?;
    let session = session(&profile)?;
    let file = session.directory.join(REPORT);
    let report = |state: &str, pid: u32| -> io::Result<()> {
        fs::write(&file, format!("{state} {pid} claude\n"))?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600))
    };
    let mut outer = Command::new("/bin/sh")
        .args(["-c", "sleep 60 & echo $!; wait"])
        .stdout(Stdio::piped())
        .spawn()?;
    let mut inner = String::new();
    io::BufRead::read_line(
        &mut io::BufReader::new(outer.stdout.as_mut().unwrap()),
        &mut inner,
    )?;
    let inner: u32 = inner.trim().parse().unwrap();
    let mut reports = Reports::default();
    report("working", outer.id())?;
    reports.poll(&session);
    report("done", inner)?;
    assert_eq!(reports.poll(&session), None);
    assert_eq!(state(&reports), Some(State::Working));
    // Seen first, it gives way to the one that started it.
    let mut late = Reports::default();
    late.poll(&session);
    assert_eq!(state(&late), Some(State::Done));
    report("waiting", outer.id())?;
    late.poll(&session);
    assert_eq!(state(&late), Some(State::Waiting));
    outer.kill()?;
    outer.wait()?;
    // SAFETY: the `sleep` this test started, which nothing else has waited for.
    unsafe { libc::kill(inner as i32, libc::SIGKILL) };
    Ok(())
}

#[test]
fn what_no_hook_would_write_changes_nothing() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let session = session(&temp.path().canonicalize()?)?;
    let file = session.directory.join(REPORT);
    let own = std::process::id();
    let long = format!("working {own} claude{}\n", " x".repeat(500));
    for text in [
        "",
        &format!("working {own} claude"),
        &format!("resting {own} claude\n"),
        &format!("working {own} other\n"),
        "working 1 claude\n",
        "working -1 claude\n",
        &long,
    ] {
        fs::write(&file, text)?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
        let mut reports = Reports::default();
        assert_eq!(reports.poll(&session), None, "{text:.40}");
        assert_eq!(state(&reports), None);
    }
    // A link or a file others can write is not read either.
    let good = format!("working {own} claude\n");
    fs::write(&file, &good)?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o666))?;
    assert_eq!(Reports::default().poll(&session), None);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
    assert_eq!(Reports::default().poll(&session), Some(false));
    assert!(!takes_no_message(&session.directory));
    // Emptied by a hook that is about to write: that can be a question.
    fs::write(&file, "")?;
    assert!(takes_no_message(&session.directory));
    fs::write(&file, &good)?;
    let elsewhere = session.directory.join("elsewhere");
    fs::rename(&file, &elsewhere)?;
    std::os::unix::fs::symlink(&elsewhere, &file)?;
    assert_eq!(Reports::default().poll(&session), None);
    Ok(())
}

#[test]
fn a_report_from_before_the_session_runs_is_read_again() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let session = session(&temp.path().canonicalize()?)?;
    let file = session.directory.join(REPORT);
    for (pid, told) in [(std::process::id(), Some(true)), (1, None)] {
        session
            .db
            .execute("UPDATE session SET state='starting'", [])
            .unwrap();
        let mut reports = Reports {
            opened: SystemTime::UNIX_EPOCH,
            ..Default::default()
        };
        fs::write(&file, format!("done {pid} claude\n"))?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
        assert_eq!(reports.poll(&session), None);
        session
            .db
            .execute("UPDATE session SET state='running'", [])
            .unwrap();
        assert_eq!(reports.poll(&session), told, "{pid}");
        assert_eq!(state(&reports), told.map(|_| State::Done));
        // Another program's stays refused.
        assert_eq!(reports.poll(&session), None);
        assert!(reports.seen.is_some());
    }
    Ok(())
}

#[test]
fn only_ruca_s_own_command_is_its_own() {
    let own = command("claude", State::Waiting);
    assert!(is_command(&own));
    assert!(!is_command(&format!("{own}; say done")));
    assert!(!is_command(&own.replace(" waiting", " $(id)")));
    assert!(!is_command(&own.replace("RUCA", "ORCA")));
}

#[test]
fn opencode_is_told_of_the_plugin_unless_the_user_named_a_config() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().canonicalize()?;
    let config = profile.join("agent-hooks/opencode-tui.json");
    let offered = |named: Option<&Path>| {
        let mut command = Command::new("true");
        offer_plugin(&mut command, &profile, named.map(Into::into));
        let mut set = command.get_envs();
        set.next()
            .map(|(name, value)| (name.to_owned(), value.map(Into::into)))
    };
    let set = |value: Option<&Path>| Some((PLUGIN_VARIABLE.into(), value.map(Path::to_owned)));
    // Turned off. One that Ruca itself was started with is of another profile.
    let other = Path::new("/other/agent-hooks/opencode-tui.json");
    assert_eq!(offered(Some(other)), set(None));
    set_plugin(&profile, true)?;
    assert_eq!(offered(None), set(Some(&config)));
    assert_eq!(offered(Some(other)), set(Some(&config)));
    assert_eq!(offered(Some(Path::new("/mine/tui.json"))), None);
    let read: serde_json::Value = serde_json::from_slice(&fs::read(&config)?)?;
    let plugin = read["plugin"][0].as_str().unwrap();
    assert!(config.with_file_name(plugin).exists());
    set_plugin(&profile, false)?;
    assert_eq!(fs::read_dir(profile.join(SCRIPTS))?.count(), 0);
    Ok(())
}

#[test]
fn only_codex_speaks_for_itself_in_the_terminal() {
    let said = |body: &str| from_terminal(body.as_bytes());
    // As codex 0.180.0 writes them.
    assert_eq!(said("state=idle:app=codex"), Some(Some(State::Idle)));
    assert_eq!(said("state=working:app=codex"), Some(Some(State::Working)));
    for kind in ["permission", "question"] {
        let body = format!("state=blocked:app=codex:kind={kind}");
        assert_eq!(said(&body), Some(Some(State::Waiting)));
    }
    assert_eq!(said("state=done:app=codex"), Some(Some(State::Done)));
    assert_eq!(said("state=error:app=codex"), Some(Some(State::Done)));
    assert_eq!(said("state=clear"), Some(None));
    for other in [
        "",
        "?",
        "state",
        "app=codex",
        "state=blocked",
        "state=blocked:app=other",
        "state=resting:app=codex",
        "state=blocked:app=codex:id=child",
        "state=clear:id=child",
    ] {
        assert_eq!(said(other), None, "{other}");
    }
}

/// In Node, as OpenCode is not on every machine. Nor is Node, but the runners of the CI have it.
#[test]
fn an_error_of_no_session_ends_no_turn_of_opencode() -> io::Result<()> {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("skipped: no Node");
        return Ok(());
    }
    let temp = tempfile::tempdir()?;
    let home = temp.path();
    set_plugin(home, true)?;
    fs::copy(home.join(SCRIPTS).join(PLUGIN), home.join("plugin.mjs"))?;
    fs::create_dir_all(home.join("sessions/a1"))?;
    let steps = r#"
        import { readFileSync } from "node:fs"
        import plugin from "./plugin.mjs"
        const on = {}
        await plugin.tui({ event: { on: (type, heard) => (on[type] = heard) } })
        const read = () => readFileSync("sessions/a1/agent-report", "utf8").split(" ")[0]
        const said = [read()]
        const session = (type) => ({ sessionID: "one", status: { type } })
        for (const [type, properties] of [
            ["session.error", { error: { message: "Failed to parse skill" } }],
            ["session.status", session("busy")],
            ["session.error", {}],
            ["session.status", session("idle")],
            ["session.error", session()],
        ]) {
            on[type]({ properties })
            said.push(read())
        }
        console.log(said.join(" "))
    "#;
    let out = Command::new("node")
        .args(["--input-type=module", "-e", steps])
        .current_dir(home)
        .env("RUCA_HOME", home)
        .env("RUCA_TERMINAL_HANDLE", "a1")
        .output()?;
    let said = String::from_utf8_lossy(&out.stdout);
    let error = String::from_utf8_lossy(&out.stderr);
    assert_eq!(said, "idle idle working working done failed\n", "{error}");
    Ok(())
}
