//! A scripted Claude runs into its usage limit and is continued through the real worker.
#![cfg(unix)]
use ruca_sessions::{Store, chat::Provider};
use std::{
    collections::BTreeSet,
    env, fs, io,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    sync::Barrier,
    thread,
    time::{Duration, Instant},
};

const THREAD: &str = "11111111-1111-4111-8111-111111111111";

#[test]
fn a_limited_chat_continues_its_own_thread_once_after_a_restart() -> io::Result<()> {
    run(
        "a_limited_chat_continues_its_own_thread_once_after_a_restart",
        false,
    )
}

#[test]
fn every_limited_chat_continues_once_with_the_setting() -> io::Result<()> {
    run("every_limited_chat_continues_once_with_the_setting", true)
}

fn run(test: &str, every: bool) -> io::Result<()> {
    if env::var_os("RUCA_LIMIT_FIXTURE").is_some() {
        return exercise(every);
    }
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    let claude = dir.join("claude");
    fs::write(
        &claude,
        r#"#!/bin/sh -f
printf '%s\n' "$*" >> launches
prompt=$(/bin/cat)
s='"session_id":"11111111-1111-4111-8111-111111111111"'
if [ "$prompt" = start ]; then
  read -r reset < reset
  echo '{"type":"rate_limit_event",'$s',"rate_limit_info":{"status":"rejected","rateLimitType":"five_hour","resetsAt":'$reset'}}'
  echo '{"type":"assistant",'$s',"error":"rate_limit","message":{"content":[{"type":"text","text":"limit"}]}}'
  echo '{"type":"result","subtype":"success","is_error":true,"api_error_status":429,'$s',"result":"You have no usage left"}'
  exit 1
fi
printf '%s' "$prompt" > continued
echo '{"type":"result","subtype":"success","is_error":false,'$s',"result":"You'"'"'ve hit your session limit · resets 3pm"}'
"#,
    )?;
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700))?;
    let output = Command::new(env::current_exe()?)
        .env_clear()
        .env("RUCA_LIMIT_FIXTURE", "1")
        .env("HOME", &dir)
        .env("RUCA_HOME", dir.join("profile"))
        .env("PATH", &dir)
        .current_dir(&dir)
        .args(["--exact", test, "--nocapture"])
        .output()?;
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

fn exercise(every: bool) -> io::Result<()> {
    let dir = env::current_dir()?;
    let store = Store::at(&dir.join("profile"))?;
    let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
    let now = || {
        let since = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap();
        since.as_secs()
    };
    let chats = store.chats()?;
    let id = chats.create(&dir, Provider::Claude)?;
    let settled = |turns: usize| -> io::Result<String> {
        let until = Instant::now() + Duration::from_secs(90);
        loop {
            let all = store.chats()?.history(id, None, 10)?;
            let state = &all.last().unwrap().state;
            if all.len() == turns && !matches!(state.as_str(), "queued" | "running") {
                return Ok(state.clone());
            }
            assert!(Instant::now() < until, "{all:?}");
            thread::sleep(Duration::from_millis(20));
        }
    };
    let reset = now() + 60 * 60;
    fs::write(dir.join("reset"), format!("{reset}\n"))?;
    chats.send(id, "start", worker)?;
    assert_eq!(settled(1)?, "failed");
    let limit = chats.usage_limit(id)?.unwrap();
    assert_eq!(limit.resets_ms, Some(reset * 1000));
    // The first turn failed, and its thread is still there to continue.
    assert!(limit.resumable && !limit.scheduled && !limit.failed);
    if !every {
        chats.schedule_after_limit(&limit, true)?;
    }
    drop(chats);

    let none = BTreeSet::new();
    let chats = store.chats()?;
    assert_eq!(chats.usage_limit(id)?.unwrap().scheduled, !every);
    chats.continue_due_limits(worker, &none, every)?;
    assert_eq!(chats.history(id, None, 5)?.len(), 1);
    let db = rusqlite::Connection::open(dir.join("profile/sessions/chats.sqlite3")).unwrap();
    db.execute(
        "UPDATE chat_usage_limits SET resets=?",
        [(now() - 60) * 1000],
    )
    .unwrap();
    let gate = Barrier::new(2);
    let sweep = || {
        let chats = store.chats()?;
        gate.wait();
        chats.continue_due_limits(worker, &none, every)
    };
    thread::scope(|scope| {
        let other = scope.spawn(sweep);
        sweep().and(other.join().unwrap())
    })?;
    assert_eq!(settled(2)?, "completed");
    chats.continue_due_limits(worker, &none, every)?;
    assert_eq!(chats.history(id, None, 5)?.len(), 2);
    let launches = fs::read_to_string(dir.join("launches"))?;
    let launches: Vec<_> = launches.lines().collect();
    assert_eq!(launches.len(), 2, "{launches:?}");
    assert!(launches[1].contains(&format!("--resume {THREAD}")));
    assert_eq!(
        fs::read_to_string(dir.join("continued"))?,
        "Continue where you left off. Retry with the same models you were using, including for subagents."
    );
    // The answer that only talks about a limit is not one.
    assert_eq!(chats.usage_limit(id)?, None);
    Ok(())
}
