//! Run the real detached worker against a private, synthetic CLI.
#![cfg(unix)]

use ruca_sessions::{
    Session, State, Store, TerminalChat, Uuid,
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
