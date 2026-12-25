//! Run the real detached worker against a private, synthetic CLI.
#![cfg(unix)]

use ruca_sessions::{
    Session, State, Store, TerminalChat, TypedLine, Uuid,
    agent_report::{self, Reports, State as Agent},
    chat::Provider,
    control::{Control, open_directory},
};
use std::{
    fs, io,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    thread,
    time::{Duration, Instant},
};

struct Worker(Session);
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.stop();
        let _ = self.0.wait_stopped(Instant::now() + Duration::from_secs(5));
    }
}

fn script(path: &Path, body: &str) -> io::Result<()> {
    fs::write(path, format!("#!/bin/sh -f\n{body}\n"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

fn wait(session: &Session, marker: &str) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let text = ruca_sessions::plain_transcript(&session.transcript()?);
        if text.contains(marker) {
            return Ok(());
        }
        assert!(
            Instant::now() < deadline && session.info()?.state == State::Running,
            "missing {marker:?} in {text:?}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn terminal_chat_worker_separates_enter_before_later_typing_and_cancels_it_on_stop()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let profile = root.join("state");
    let store = Store::at(&profile)?;
    let chat = store.chats()?.create(root, Provider::Codex)?;
    let thread = Uuid::new_v4().to_string();
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
    db.execute("UPDATE chats SET thread=?", [&thread]).unwrap();
    let source = TerminalChat::new(chat, Provider::Codex, &thread).unwrap();

    // The worker cannot resolve the user's provider executable. The only
    // directory in its PATH is this fixture in the private working directory.
    fs::create_dir(root.join("fixture"))?;
    symlink(env!("CARGO_BIN_EXE_ruca-session"), root.join("worker"))?;
    let launch = root.join("launch");
    script(
        &launch,
        r#"export PATH=./fixture HOME="$PWD"
exec ./worker "$@""#,
    )?;
    script(
        &root.join("fixture/codex"),
        r#"
printf 'ready %s %s\n' "$1" "$2"
while IFS= read -r line; do printf 'received <%s>\n' "$line"; done"#,
    )?;
    let ready = format!("ready resume {thread}");
    let mut worker = Worker(store.start_chat_terminal(root, source, &launch)?);
    wait(&worker.0, &ready)?;
    assert_eq!(worker.0.terminal_chat()?, Some(source));
    let start = Instant::now();
    worker.0.submit_terminal_chat(source, b"first")?;
    let mut reattached = store.open(worker.0.id())?;
    reattached.send(b"second")?;
    // The line is protected even while awaiting a previous delayed Enter.
    assert!(worker.0.terminal_chat_input_pending()?);
    assert_eq!(
        worker
            .0
            .submit_terminal_chat(source, b"intruder")
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    wait(&worker.0, "received <first>")?;
    assert!(start.elapsed() >= Duration::from_millis(500));
    reattached.send(b"\r")?;
    wait(&worker.0, "received <second>")?;

    // Acknowledgement means the worker dequeued the text. A different
    // client must still see the line after reopening its attachment.
    let directory = open_directory(root)?;
    reattached.control(&directory, "edit", Control::Input("partial"))?;
    let mut other = store.open(worker.0.id())?;
    assert!(other.terminal_chat_input_pending()?);
    other.control(
        &directory,
        "fit",
        Control::Fit {
            client: "other",
            rows: 24,
            cols: 80,
        },
    )?;
    assert_eq!(
        other
            .submit_terminal_chat(source, b"intruder")
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    reattached.control(&directory, "accept", Control::Input("\r"))?;
    wait(&worker.0, "received <partial>")?;
    // Receipt replay must not restore the earlier line.
    reattached.control(&directory, "edit", Control::Input("partial"))?;
    assert!(!other.terminal_chat_input_pending()?);
    other.send(b"direct")?;
    wait(&worker.0, "direct")?;
    assert!(reattached.terminal_chat_input_pending()?);
    assert!(
        reattached
            .submit_terminal_chat(source, b"intruder")
            .is_err()
    );
    other.control(&directory, "done", Control::Input("\r"))?;
    wait(&worker.0, "received <direct>")?;
    assert!(!ruca_sessions::plain_transcript(&worker.0.transcript()?).contains("intruder"));
    reattached.submit_terminal_chat(source, b"never-submit")?;
    wait(&worker.0, "never-submit")?;
    worker.0.stop()?;
    worker
        .0
        .wait_stopped(Instant::now() + Duration::from_secs(5))?;
    assert!(
        !ruca_sessions::plain_transcript(&worker.0.transcript()?)
            .contains("received <never-submit>")
    );

    let mut replacement = Worker(store.start_chat_terminal(root, source, &launch)?);
    wait(&replacement.0, &ready)?;
    assert_ne!(replacement.0.id(), worker.0.id());
    assert!(reattached.submit_terminal_chat(source, b"stale").is_err());
    replacement.0.submit_terminal_chat(source, b"replacement")?;
    wait(&replacement.0, "received <replacement>")?;
    let text = ruca_sessions::plain_transcript(&replacement.0.transcript()?);
    assert!(
        !text.contains("received <>") && !text.contains("never-submit") && !text.contains("stale")
    );
    Ok(())
}

/// A shell with job control in which the user starts a synthetic agent, whose hooks report as
/// Claude Code's do.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn a_message_reaches_only_the_agent_that_was_started_by_hand() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = &temp.path().canonicalize()?;
    let profile = root.join("state");
    let store = Store::at(&profile)?;
    agent_report::set_script(&profile, true)?;
    let id = Uuid::new_v4();
    fs::create_dir(root.join("fixture"))?;
    symlink(env!("CARGO_BIN_EXE_ruca-session"), root.join("worker"))?;
    let launch = root.join("launch");
    script(
        &launch,
        r#"unset ENV
export PATH=./fixture HOME="$PWD" PS1='$ '
exec ./worker "$@""#,
    )?;
    script(
        &root.join("fixture/claude"),
        &format!(
            r#"
report() {{
  printf '{{"session_id":"{id}"}}' | /bin/sh "$RUCA_HOME/agent-hooks/status.sh" claude "$1" $$
}}
report idle
printf 'agent %s\n' ready
while IFS= read -r line; do
  printf 'agent got <%s>\n' "$line"
  case $line in
    ask) report waiting ;;
    bye) exit ;;
    *) report done ;;
  esac
done"#
        ),
    )?;
    // macOS checks a new script before its first run.
    let until = Instant::now() + Duration::from_secs(120);
    let mut worker = Worker(store.start(root, &["/bin/sh".into(), "-i".into()], &launch)?);
    let shell = &mut worker.0;
    let mut reports = Reports::default();
    let text = |shell: &Session| -> io::Result<String> {
        Ok(ruca_sessions::plain_transcript(&shell.transcript()?))
    };
    let sees = |shell: &Session, what: &str| -> io::Result<()> {
        while !text(shell)?.contains(what) {
            assert!(Instant::now() < until, "no {what:?} in {:?}", text(shell)?);
            thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    };
    let line_is = |shell: &Session, wanted: TypedLine| -> io::Result<()> {
        while shell.typed_line()? != Some(wanted) {
            assert!(Instant::now() < until, "{:?}", shell.typed_line()?);
            thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    };
    // Again while the worker still takes in what was typed before.
    let tell = |shell: &mut Session, agent: &agent_report::Report, body: &[u8]| loop {
        match shell.submit_to_agent(agent, body) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => {
                thread::sleep(Duration::from_millis(20));
            }
            result => return result,
        }
    };
    let mut says = |shell: &Session, wanted: Agent| {
        loop {
            reports.poll(shell);
            if let Some(report) = reports.current().filter(|r| r.state == wanted) {
                return report;
            }
            assert!(Instant::now() < until, "{:?}", reports.current());
            thread::sleep(Duration::from_millis(20));
        }
    };
    assert_eq!(shell.terminal_chat()?, None);
    shell.send(b"claude\r")?;
    sees(shell, "agent ready")?;
    let agent = says(shell, Agent::Idle);
    assert_eq!(agent.conversation, Some(id.to_string()));
    line_is(shell, TypedLine::Empty)?;

    tell(shell, &agent, b"first")?;
    assert_eq!(shell.typed_line()?, Some(TypedLine::Sending));
    sees(shell, "agent got <first>")?;
    says(shell, Agent::Done);
    // What the user types meanwhile is not sent with a message.
    store.open(shell.id())?.send(b"partial")?;
    line_is(shell, TypedLine::Typed)?;
    let refused = shell.submit_to_agent(&agent, b"intruder").unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::WouldBlock);
    shell.send(b"\r")?;
    sees(shell, "agent got <partial>")?;
    line_is(shell, TypedLine::Empty)?;

    // It asks something: a message would answer it.
    tell(shell, &agent, b"ask")?;
    says(shell, Agent::Waiting);
    line_is(shell, TypedLine::Empty)?;
    tell(shell, &agent, b"yes")?;
    line_is(shell, TypedLine::Refused)?;
    shell.send(b"no\r")?;
    sees(shell, "agent got <no>")?;
    says(shell, Agent::Done);

    // Stopped, it still runs, but a shell reads the terminal and would run the message.
    shell.send(b"\x1a")?;
    sees(shell, "topped")?;
    let agent = says(shell, Agent::Done);
    tell(shell, &agent, b"echo in''truder")?;
    line_is(shell, TypedLine::Refused)?;
    shell.send(b"fg\r")?;
    sees(shell, "fg")?;
    // Until the shell gave the terminal back.
    loop {
        tell(shell, &agent, b"again")?;
        while shell.typed_line()? == Some(TypedLine::Sending) {
            thread::sleep(Duration::from_millis(20));
        }
        if shell.typed_line()? == Some(TypedLine::Empty) {
            break;
        }
        assert!(Instant::now() < until);
    }
    sees(shell, "agent got <again>")?;
    says(shell, Agent::Done);

    // On a full disk no input can be removed from the queue. A trigger stands in for that.
    let db = rusqlite::Connection::open(
        profile
            .join("sessions")
            .join(shell.id().to_string())
            .join("session.sqlite3"),
    )
    .map_err(io::Error::other)?;
    db.busy_timeout(Duration::from_secs(20))
        .map_err(io::Error::other)?;
    let change = |sql: &str| db.execute_batch(sql).map_err(io::Error::other);
    let full = "CREATE TRIGGER full BEFORE DELETE ON input
        BEGIN SELECT RAISE(ABORT,'database or disk is full'); END";
    line_is(shell, TypedLine::Empty)?;
    change(full)?;
    tell(shell, &agent, b"once")?;
    sees(shell, "agent got <once>")?;
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(shell.typed_line()?, Some(TypedLine::Sending));
    change("DROP TRIGGER full")?;
    line_is(shell, TypedLine::Empty)?;
    // A message that was held back stays so when the agent reads the terminal again.
    let agent = says(shell, Agent::Done);
    let stops = text(shell)?.matches("topped").count();
    shell.send(b"\x1a")?;
    while text(shell)?.matches("topped").count() == stops {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(20));
    }
    line_is(shell, TypedLine::Empty)?;
    change(full)?;
    tell(shell, &agent, b"too late")?;
    thread::sleep(Duration::from_millis(1500));
    shell.send(b"fg\r")?;
    while !text(shell)?.contains("agent got <after>") {
        assert!(Instant::now() < until, "{:?}", text(shell)?);
        // The shell gets it until it gave the terminal back.
        shell.send(b"after\r")?;
        thread::sleep(Duration::from_millis(500));
    }
    assert_eq!(shell.typed_line()?, Some(TypedLine::Sending));
    change("DROP TRIGGER full")?;
    line_is(shell, TypedLine::Refused)?;
    let all = text(shell)?;
    assert_eq!(all.matches("agent got <once>").count(), 1, "{all}");
    assert!(
        !all.contains("too late") && !all.contains("got <>"),
        "{all}"
    );

    // It is gone.
    tell(shell, &agent, b"bye")?;
    sees(shell, "agent got <bye>")?;
    while Reports::default().poll(shell).is_some() {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(20));
    }
    line_is(shell, TypedLine::Empty)?;
    tell(shell, &agent, b"echo in''truder")?;
    line_is(shell, TypedLine::Refused)?;
    let all = text(shell)?;
    assert!(!all.contains("in''truder") && !all.contains("intruder") && !all.contains("<yes>"));

    // The terminal ends before the Enter: the chat gets the message back.
    shell.send(b"claude\r")?;
    let agent = says(shell, Agent::Idle);
    tell(shell, &agent, b"unsent")?;
    shell.stop()?;
    shell.wait_stopped(Instant::now() + Duration::from_secs(10))?;
    assert_eq!(shell.typed_line()?, Some(TypedLine::Refused));
    Ok(())
}
