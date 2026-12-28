//! A running program and the list of terminals outlive trouble with one session's files.
#![cfg(unix)]
use ruca_sessions::{Session, State, Store};
use rusqlite::Connection;
use std::{
    ffi::OsString,
    fs, io,
    path::Path,
    time::{Duration, Instant},
};

fn shell(store: &Store, cwd: &Path, script: &str) -> io::Result<Session> {
    let argv = ["/bin/sh", "-c", script].map(OsString::from);
    store.start(cwd, &argv, Path::new(env!("CARGO_BIN_EXE_ruca-session")))
}

#[test]
fn a_program_goes_on_after_another_process_held_its_journal_for_long() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().join("profile");
    let store = Store::at(&profile)?;
    let script = "i=0; while [ $i -lt 30 ]; do i=$((i+1)); echo line-$i; sleep 0.1; done; exit 7";
    let session = shell(&store, temp.path(), script)?;
    let directory = profile.join("sessions").join(session.id().to_string());
    let other = Connection::open(directory.join("session.sqlite3")).unwrap();
    other.busy_timeout(Duration::from_secs(10)).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    std::thread::sleep(Duration::from_secs(5));
    other.execute_batch("ROLLBACK").unwrap();
    session.wait_stopped(Instant::now() + Duration::from_secs(60))?;
    let info = session.info()?;
    assert_eq!((info.state, info.exit_code), (State::Exited, Some(7)));
    let text = ruca_sessions::plain_transcript(&session.transcript()?);
    // What came while nobody could write is counted, and the rest is there. A slow machine
    // may stretch the wait for the journal over all of it: then nothing is missing.
    let whole = (1..=30).all(|at| text.lines().any(|line| line.trim() == format!("line-{at}")));
    assert!(whole || text.contains("Ruca could not save"), "{text}");
    assert!(text.contains("line-30"), "{text}");
    Ok(())
}

#[test]
fn a_damaged_session_does_not_hide_the_others() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().join("profile");
    let store = Store::at(&profile)?;
    let mut ids = Vec::new();
    for _ in 0..4 {
        let session = shell(&store, temp.path(), "exit 0")?;
        session.wait_stopped(Instant::now() + Duration::from_secs(60))?;
        ids.push(session.id());
    }
    let place = |at: usize| profile.join("sessions").join(ids[at].to_string());
    for at in 0..3 {
        for name in ["session.sqlite3-wal", "session.sqlite3-shm"] {
            let _ = fs::remove_file(place(at).join(name));
        }
    }
    fs::write(place(0).join("session.sqlite3"), [b'?'; 4096])?;
    fs::write(place(1).join("session.sqlite3"), "")?;
    fs::remove_file(place(2).join("session.sqlite3"))?;
    let state = |at: usize| -> io::Result<State> {
        let rows = store.list_for_desktop(|_| true)?;
        assert_eq!(rows.len(), 4);
        Ok(rows.iter().find(|row| row.0.id == ids[at]).unwrap().0.state)
    };
    for at in 0..3 {
        assert_eq!(state(at)?, State::Failed);
    }
    assert_eq!(state(3)?, State::Exited);
    // While its worker lives, what it runs must not be taken for ended.
    let owner = fs::File::open(place(0).join("owner.lock"))?;
    owner.lock()?;
    assert_eq!(state(0)?, State::Running);
    Ok(())
}

/// Lets a session look as if it was made long ago.
fn age(path: &Path) -> io::Result<()> {
    let long_ago = std::time::SystemTime::now() - Duration::from_secs(2 * 60 * 60);
    fs::File::open(path)?.set_modified(long_ago)
}

#[test]
fn an_ended_session_is_not_read_again_and_one_nobody_asks_for_not_at_all() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().join("profile");
    let store = Store::at(&profile)?;
    let session = shell(&store, temp.path(), "exit 0")?;
    session.wait_stopped(Instant::now() + Duration::from_secs(60))?;
    let id = session.id();
    drop(session);
    let place = profile.join("sessions").join(id.to_string());
    assert_eq!(store.list()?.len(), 1);
    // From here on a look into its database finds a record that cannot be read.
    let db = Connection::open(place.join("session.sqlite3")).unwrap();
    db.execute("UPDATE session SET state='unread'", []).unwrap();
    assert_eq!(store.list()?[0].state, State::Exited);
    assert_eq!(store.clone().list_for_desktop(|_| true)?.len(), 1);
    assert!(store.list_for_desktop(|_| false)?.is_empty());

    let fresh = Store::at(&profile)?;
    let unread = |asked: bool| -> io::Result<Vec<State>> {
        let rows = fresh.list_for_desktop(|other| asked && other == id)?;
        Ok(rows.into_iter().map(|row| row.0.state).collect())
    };
    // Its worker could still be about to take a young one.
    assert_eq!(unread(false)?, [State::Failed]);
    age(&place.join("owner.lock"))?;
    assert!(unread(false)?.is_empty());
    assert_eq!(unread(true)?, [State::Failed]);
    let owner = fs::File::open(place.join("owner.lock"))?;
    owner.lock()?;
    assert_eq!(unread(false)?, [State::Running]);
    Ok(())
}

#[test]
fn a_start_clears_away_only_old_folders_of_killed_starts_and_deletions() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::at(&temp.path().join("profile"))?;
    let sessions = temp.path().join("profile/sessions");
    let id = ruca_sessions::Uuid::new_v4();
    let young = ruca_sessions::Uuid::new_v4();
    let names = [
        format!(".gone-{id}"),
        format!(".new-{id}"),
        format!(".new-{young}"),
        format!(".new-{}", id.simple()),
        ".new-notes".to_owned(),
        ruca_sessions::Uuid::new_v4().to_string(),
    ];
    for name in &names {
        let folder = sessions.join(name);
        fs::create_dir(&folder)?;
        fs::write(folder.join("session.sqlite3"), "half")?;
        if !name.contains(&young.to_string()) {
            age(&folder)?;
        }
    }
    shell(&store, temp.path(), "exit 0")?;
    let left = names.map(|name| sessions.join(name).exists());
    assert_eq!(left, [false, false, true, true, true, true]);
    Ok(())
}
