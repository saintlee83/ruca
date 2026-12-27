use ruca_sessions::{Store, Uuid, chat::Provider};
use rusqlite::{Connection, params};
use std::path::Path;

#[cfg(unix)]
#[path = "fixtures/program.rs"]
mod program;

fn native(
    home: &Path,
    root: &Path,
) -> Result<(Store, Uuid, Connection), Box<dyn std::error::Error>> {
    let store = Store::at(home)?;
    let id = store.chats()?.create(root, Provider::Codex)?;
    let db = Connection::open(home.join("sessions/chats.sqlite3"))?;
    db.execute(
        "UPDATE chats SET thread=? WHERE id=?",
        params![Uuid::new_v4().to_string(), id.to_string()],
    )?;
    db.execute("INSERT INTO turns(chat,session,state,prompt,answer,created) VALUES(?,?,'completed','first','old answer',1)",params![id.to_string(),Uuid::new_v4().to_string()])?;
    Ok((store, id, db))
}

#[test]
fn context_changes_are_reviewed_and_retries_do_not_drop_a_later_provider_thread()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let (store, id, db) = native(&tmp.path().join("profile"), tmp.path())?;
    let chats = store.chats()?;
    let original = chats.thread(id)?.unwrap();
    let first = chats.chat_context(id)?;
    assert!(!serde_json::to_string(&first)?.contains(&original));
    let version = first.version.unwrap();
    let item = chats.queue_add(id, "wait".into())?;
    assert!(!chats.chat_context(id)?.can_clear);
    let request = Uuid::new_v4();
    assert!(chats.clear_chat_context(id, &version, request).is_err());
    assert_eq!(chats.thread(id)?, Some(original));
    chats.queue_edit(id, item.id, item.revision, None)?;
    let gate = std::sync::Barrier::new(3);
    std::thread::scope(|scope| {
        let workers = (0..3)
            .map(|_| {
                scope.spawn(|| {
                    let db = store.chats().unwrap();
                    gate.wait();
                    db.clear_chat_context(id, &version, request).unwrap()
                })
            })
            .collect::<Vec<_>>();
        let results = workers
            .into_iter()
            .map(|j| j.join().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(results.iter().filter(|v| !v.replayed).count(), 1);
    });
    assert!(chats.thread(id)?.is_none());
    assert_eq!(chats.chat_context(id)?.last_clear, first.last_turn);
    assert!(!chats.chat_context(id)?.can_clear);
    let kept = &chats.history(id, None, 1)?[0];
    assert_eq!(
        (kept.answer.as_str(), kept.context_cleared),
        ("old answer", true)
    );
    assert!(
        chats
            .clear_chat_context(id, &version, Uuid::new_v4())
            .is_err()
    );
    let next = Uuid::new_v4().to_string();
    db.execute(
        "UPDATE chats SET thread=? WHERE id=?",
        params![next, id.to_string()],
    )?;
    db.execute(
        "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'completed','later',2)",
        params![id.to_string(), Uuid::new_v4().to_string()],
    )?;
    assert!(
        store
            .chats()?
            .clear_chat_context(id, &version, request)?
            .replayed
    );
    assert_eq!(chats.thread(id)?, Some(next));
    assert!(
        chats
            .clear_chat_context(id, &version, Uuid::new_v4())
            .is_err()
    );
    assert!(chats.close_chat_turn(id, first.last_turn.unwrap()).is_err());
    let later = chats.chat_context(id)?;
    assert!(!chats.close_chat_turn(id, later.last_turn.unwrap())?);
    assert!(
        chats
            .clear_chat_context(id, later.version.as_deref().unwrap(), request)
            .is_err()
    );
    assert_eq!(chats.history(id, None, 10)?.len(), 2);
    Ok(())
}

#[cfg(unix)]
#[test]
fn live_continue_in_cli_keeps_its_thread_until_the_worker_exits()
-> Result<(), Box<dyn std::error::Error>> {
    use std::{
        fs,
        os::unix::fs::symlink,
        time::{Duration, Instant},
    };
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let (store, id, _) = native(&root.join("data"), root)?;
    let chats = store.chats()?;
    let start = chats.chat_context(id)?.version.unwrap();
    let thread = chats.thread(id)?.unwrap();
    let source = ruca_sessions::TerminalChat::new(id, Provider::Codex, &thread).unwrap();
    symlink(env!("CARGO_BIN_EXE_ruca-session"), root.join("worker"))?;
    fs::create_dir(root.join("bin"))?;
    for (name, body) in [
        (
            "launch",
            r#"export PATH=./bin HOME="$PWD"
exec ./worker "$@""#,
        ),
        ("bin/codex", "exec /bin/sleep 20"),
    ] {
        fs::write(root.join(name), format!("#!/bin/sh\n{body}\n"))?;
        program::executable(root.join(name))?;
    }
    let pty = store.start_chat_terminal(root, source, &root.join("launch"))?;
    let blocked = chats.clear_chat_context(id, &start, Uuid::new_v4());
    let state = chats.chat_context(id);
    pty.stop()?;
    pty.wait_stopped(Instant::now() + Duration::from_secs(5))?;
    assert!(blocked.is_err());
    assert!(!state?.can_clear);
    assert_eq!(chats.thread(id)?, Some(thread));
    chats.clear_chat_context(id, &start, Uuid::new_v4())?;
    assert!(chats.thread(id)?.is_none());
    Ok(())
}
