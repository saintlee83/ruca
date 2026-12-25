//! A scripted Claude leaves a long chat idle, which is compacted through the real worker.
#![cfg(unix)]
use ruca_sessions::{Store, chat::Provider};
use std::{
    collections::{BTreeSet, HashSet},
    env, fs, io,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    sync::{Barrier, atomic::Ordering},
    thread,
    time::{Duration, Instant, SystemTime},
};

#[test]
fn an_idle_chat_is_compacted_once_before_its_cache_expires() -> io::Result<()> {
    if env::var_os("RUCA_COMPACTION_FIXTURE").is_some() {
        return exercise();
    }
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    let claude = dir.join("claude");
    fs::write(
        &claude,
        r#"#!/bin/sh -f
prompt=$(/bin/cat)
printf '%s\n' "$prompt" >> prompts
s='"session_id":"11111111-1111-4111-8111-111111111111"'
if [ "$prompt" != /compact ]; then
  echo '{"type":"stream_event",'$s',"event":{"type":"message_start","message":{"usage":{"cache_creation":{"ephemeral_1h_input_tokens":9}}}}}'
  echo '{"type":"assistant",'$s',"message":{"model":"claude-opus-5-5","content":[],"usage":{"input_tokens":1,"cache_read_input_tokens":250000}}}'
fi
echo '{"type":"result","subtype":"success","is_error":false,'$s',"result":"ok","modelUsage":{"claude-opus-5-5":{"contextWindow":1000000}}}'
"#,
    )?;
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700))?;
    let output = Command::new(env::current_exe()?)
        .env_clear()
        .env("RUCA_COMPACTION_FIXTURE", "1")
        .env("HOME", &dir)
        .env("RUCA_HOME", dir.join("profile"))
        .env("PATH", &dir)
        .current_dir(&dir)
        .args([
            "--exact",
            "an_idle_chat_is_compacted_once_before_its_cache_expires",
            "--nocapture",
        ])
        .output()?;
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

fn exercise() -> io::Result<()> {
    let dir = env::current_dir()?;
    let store = Store::at(&dir.join("profile"))?;
    let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
    let chats = store.chats()?;
    let id = chats.create(&dir, Provider::Claude)?;
    let settled = |turns: usize| -> io::Result<()> {
        let until = Instant::now() + Duration::from_secs(90);
        loop {
            let all = store.chats()?.history(id, None, 10)?;
            if all.len() == turns && all.last().unwrap().state == "completed" {
                return Ok(());
            }
            assert!(Instant::now() < until, "{all:?}");
            thread::sleep(Duration::from_millis(20));
        }
    };
    chats.send(id, "start", worker)?;
    settled(1)?;
    let db = rusqlite::Connection::open(dir.join("profile/sessions/chats.sqlite3")).unwrap();
    let asked = |minutes: u64| {
        let now = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_millis() as u64;
        let changed = db.execute(
            "UPDATE chat_prompt_cache SET requested=?",
            [now - minutes * 60_000],
        );
        assert_eq!(changed.unwrap(), 1);
    };
    let (none, open) = (BTreeSet::new(), HashSet::from([id]));
    let archived = BTreeSet::from([chats.info(id)?.cwd]);
    let stays = |why: &str, archived: &BTreeSet<_>, open: &HashSet<_>| -> io::Result<()> {
        chats.compact_idle(worker, archived, open)?;
        assert_eq!(chats.history(id, None, 5)?.len(), 1, "{why}");
        Ok(())
    };
    stays("just used", &none, &open)?;
    asked(50);
    stays("not due yet", &none, &open)?;
    asked(59);
    stays("too late", &none, &open)?;
    asked(55);
    stays("closed", &none, &HashSet::new())?;
    stays("archived", &archived, &open)?;
    store.closing().store(true, Ordering::Relaxed);
    stays("Ruca closes", &none, &open)?;
    store.closing().store(false, Ordering::Relaxed);
    let queued = chats.queue_add(id, "newer".into())?;
    stays("a message waits", &none, &open)?;
    chats.queue_edit(id, queued.id, queued.revision, None)?;
    for (why, change, back) in [
        (
            "too small",
            "UPDATE chat_context_usage SET used=199999",
            "UPDATE chat_context_usage SET used=250000",
        ),
        (
            "stopped",
            "UPDATE turns SET state='interrupted'",
            "UPDATE turns SET state='completed'",
        ),
        (
            "its last turn compacted",
            "UPDATE turns SET prompt='/compact keep the API'",
            "UPDATE turns SET prompt='start'",
        ),
        (
            "a fork of it has no message yet",
            "INSERT INTO chat_rewinds SELECT 'fork',thread,'reply' FROM chats",
            "DELETE FROM chat_rewinds",
        ),
    ] {
        db.execute_batch(change).unwrap();
        stays(why, &none, &open)?;
        db.execute_batch(back).unwrap();
    }

    let before = chats.activity_snapshot(id, &dir)?;
    let gate = Barrier::new(2);
    let sweep = || {
        let chats = store.chats()?;
        gate.wait();
        chats.compact_idle(worker, &none, &open)
    };
    thread::scope(|scope| {
        let other = scope.spawn(sweep);
        sweep().and(other.join().unwrap())
    })?;
    settled(2)?;
    assert_eq!(
        fs::read_to_string(dir.join("prompts"))?,
        "start\n/compact\n"
    );
    // Nothing new to read, and not again until it is used.
    assert_eq!(chats.activity_snapshot(id, &dir)?, before);
    chats.compact_idle(worker, &none, &open)?;
    asked(55);
    chats.compact_idle(worker, &none, &open)?;
    assert_eq!(chats.history(id, None, 5)?.len(), 2);
    chats.send(id, "more", worker)?;
    settled(3)?;
    asked(55);
    chats.compact_idle(worker, &none, &open)?;
    settled(4)
}
