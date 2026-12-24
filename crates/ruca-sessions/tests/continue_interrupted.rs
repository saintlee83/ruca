//! Run only against a synthetic CLI on the child process's private PATH.
#![cfg(unix)]
use ruca_sessions::{
    Store, Uuid,
    chat::{InterruptedTurn, Provider},
};
use rusqlite::params;
use std::{
    env, fs, io,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    sync::Barrier,
    thread,
    time::{Duration, Instant},
};

#[test]
fn simultaneous_continue_clicks_resume_only_the_cut_thread_once() -> io::Result<()> {
    if env::var_os("RUCA_CONTINUE_FIXTURE").is_some() {
        return exercise();
    }
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    let executable = dir.join("codex");
    fs::write(
        &executable,
        r#"#!/bin/sh -f
set -eu
printf 'start\n' >> launches
printf '%s\n' "$@" > arguments
/bin/cat > received
echo '{"type":"thread.started","thread_id":"11111111-1111-4111-8111-111111111111"}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"Finished"}}'
echo '{"type":"turn.completed","usage":{}}'
"#,
    )?;
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
    let output = Command::new(env::current_exe()?)
        .env_clear()
        .env("RUCA_CONTINUE_FIXTURE", "1")
        .env("HOME", &dir)
        .env("RUCA_HOME", dir.join("profile"))
        .env("PATH", &dir)
        .current_dir(&dir)
        .args([
            "--exact",
            "simultaneous_continue_clicks_resume_only_the_cut_thread_once",
            "--nocapture",
        ])
        .output()?;
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read_to_string(dir.join("launches"))?, "start\n");
    Ok(())
}

fn exercise() -> io::Result<()> {
    let dir = env::current_dir()?;
    assert_eq!(env::var_os("PATH").as_deref(), Some(dir.as_os_str()));
    let profile = dir.join("profile");
    let store = Store::at(&profile)?;
    let chats = store.chats()?;
    let id = chats.create(&dir, Provider::Codex)?;
    chats.set_permission(id, Some("ask"))?;
    let thread_id = "11111111-1111-4111-8111-111111111111";
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
    db.execute(
        "UPDATE chats SET thread=? WHERE id=?",
        params![thread_id, id.to_string()],
    )
    .unwrap();
    db.execute("INSERT INTO turns(chat,session,state,prompt,answer,created) VALUES(?,?,'interrupted','never replay me','partial',1)",
        params![id.to_string(),Uuid::new_v4().to_string()]).unwrap();
    let source = chats.history(id, None, 1)?.pop().unwrap();
    let cut = InterruptedTurn::new(&chats.info(id)?, &source, thread_id).unwrap();
    // A plan nobody is there to approve is not left out either.
    let session = id.to_string();
    db.execute("INSERT INTO chat_plans(id) VALUES(?)", [&session])
        .unwrap();
    let refused = chats.continue_interrupted(&cut, Path::new("missing-worker"));
    assert!(refused.unwrap_err().to_string().contains("Plan mode"));
    db.execute("DELETE FROM chat_plans", []).unwrap();
    // A rejected attempt must leave the original turn eligible for Retry.
    assert!(
        chats
            .continue_interrupted(&cut, &dir.join("missing-worker"))
            .is_err()
    );
    assert_eq!(chats.history(id, None, 5)?.len(), 1);
    let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
    let barrier = Barrier::new(2);
    let attempt = || -> io::Result<Option<u64>> {
        let client = store.chats()?;
        barrier.wait();
        client.continue_interrupted(&cut, worker)
    };
    let (one, two) = thread::scope(|scope| {
        let a = scope.spawn(attempt);
        let b = scope.spawn(attempt);
        (a.join().unwrap(), b.join().unwrap())
    });
    let accepted: Vec<_> = [one?, two?].into_iter().flatten().collect();
    assert_eq!(accepted.len(), 1);
    let until = Instant::now() + Duration::from_secs(15);
    let last = loop {
        let turn = chats.history(id, None, 1)?.pop().unwrap();
        if !matches!(turn.state.as_str(), "running" | "queued") {
            break turn;
        }
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(last.number, accepted[0]);
    assert_eq!(last.state, "completed", "{:?}", last.error);
    assert_eq!(last.answer, "Finished");
    assert!(last.image_attachments.is_empty());
    assert!(
        last.prompt
            .contains("Check whether your last action completed")
    );
    assert!(!last.prompt.contains("never replay me"));
    assert_eq!(fs::read_to_string(dir.join("received"))?, last.prompt);
    let args = fs::read_to_string(dir.join("arguments"))?;
    // Codex refuses `--sandbox` after `resume`.
    let start = "exec\n--sandbox\nread-only\nresume\n";
    assert!(args.starts_with(start), "{args}");
    assert!(args.lines().any(|arg| arg == thread_id));
    assert_eq!(chats.continue_interrupted(&cut, worker)?, None);
    assert_eq!(chats.history(id, None, 10)?.len(), 2);
    Ok(())
}
