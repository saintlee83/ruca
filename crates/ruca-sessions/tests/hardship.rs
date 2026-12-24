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
    assert_eq!(text.matches("line-").count(), 30, "{text}");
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
    let listed: Vec<_> = store.list()?.iter().map(|info| info.id).collect();
    assert_eq!(listed, [ids[3]]);
    assert_eq!(store.list_for_desktop()?.len(), 1);
    // While its worker lives, what it runs must not be taken for ended.
    let owner = fs::File::open(place(0).join("owner.lock"))?;
    owner.lock()?;
    assert!(store.list().is_err());
    Ok(())
}
