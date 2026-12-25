//! A session whose record is damaged neither hides the others nor goes missing.
#[cfg(unix)]
use ruca_sessions::activity;
use ruca_sessions::{State, Store};
use std::io;
#[cfg(unix)]
use std::{fs::File, path::Path};

#[test]
fn one_unreadable_session_is_listed_with_the_others() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let store = Store::at(&profile)?;
    for _ in 0..3 {
        // Not a program: the session is recorded as failed.
        assert!(store.start(root.path(), &[], root.path()).is_err());
    }
    let bad = store.list()?[1].id;
    let folder = profile.join("sessions").join(bad.to_string());
    let file = folder.join("session.sqlite3");
    let damaged = b"not a database, and long enough to say so".repeat(100);
    std::fs::write(&file, &damaged)?;
    let rows = store.list()?;
    assert_eq!(rows.len(), 3);
    assert_eq!(store.list_for_desktop(|_| true)?.len(), 3);
    let row = rows.iter().find(|row| row.id == bad).unwrap();
    assert_eq!(row.state, State::Failed);
    assert!(!row.unplaced());
    assert!(row.error.as_ref().unwrap().contains("not a database"));
    assert_eq!(rows.iter().filter(|row| row.cwd.is_absolute()).count(), 2);
    assert_eq!(std::fs::read(&file)?, damaged);
    // Its program can still run.
    let owner = std::fs::File::open(folder.join("owner.lock"))?;
    // Not `try_lock`: a program another test starts right now holds a copy of the worker's for a moment.
    owner.lock()?;
    let rows = store.list()?;
    let row = rows.iter().find(|row| row.id == bad).unwrap();
    assert_eq!(row.state, State::Running);
    assert!(row.unplaced());
    assert_eq!(store.capacity(None)?.running, 1);
    assert!(store.placed().is_err());

    // So another one cannot be certified as the last that ran here.
    #[cfg(unix)]
    {
        let live = running(&store, root.path())?;
        let (cwd, directory) = (live.info()?.cwd, std::fs::File::open(root.path())?);
        let error = store.stop_exact(&cwd, &directory, live.id(), false).err();
        assert_eq!(error.unwrap().to_string(), "terminal_liveness_unavailable");
        let stop = store.stop_exact(&cwd, &directory, live.id(), true)?;
        assert!(stop.post_stop_verified);
    }
    Ok(())
}

#[cfg(unix)]
fn running(store: &Store, path: &Path) -> io::Result<ruca_sessions::Session> {
    let program = ["/bin/sh".into(), "-c".into(), "read -r _".into()];
    let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
    let live = store.start(path, &program, worker)?;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while live.info()?.state != State::Running {
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(live)
}

#[cfg(unix)]
fn unsure(profile: &Path, path: &Path) -> io::Result<usize> {
    let rows = activity::workspaces(profile, &[(path, &File::open(path)?)])?;
    Ok(rows[0].unverifiable_terminals)
}

#[cfg(unix)]
#[test]
fn a_session_that_can_never_be_read_holds_only_the_checkout_it_may_run_in() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path().canonicalize()?;
    let profile = root.join("profile");
    let (own, other) = (root.join("own"), root.join("other"));
    std::fs::create_dir(&own)?;
    std::fs::create_dir(&other)?;
    let store = Store::at(&profile)?;
    assert!(store.start(&own, &[], &own).is_err());
    let id = store.list()?[0].id;
    let folder = profile.join("sessions").join(id.to_string());
    let file = folder.join("session.sqlite3");
    let owner = File::open(folder.join("owner.lock"))?;

    // Only a part of the record is lost: it still says where.
    let db = rusqlite::Connection::open(&file).unwrap();
    db.execute_batch(
        "ALTER TABLE session RENAME COLUMN state TO lost;
         DROP TABLE IF EXISTS control_workspace;
         CREATE TABLE control_workspace(lost BLOB)",
    )
    .unwrap();
    drop(db);
    assert!(!activity::checkout_busy(&profile, &own)?);
    // Not `try_lock`: a program another test starts right now holds a copy of the worker's for a moment.
    owner.lock()?;
    let row = &store.placed()?[0];
    assert_eq!((&row.cwd, row.state), (&own, State::Running));
    assert!(activity::checkout_busy(&profile, &own)?);
    assert!(!activity::checkout_busy(&profile, &other)?);
    // Another one there can still be stopped by its ID.
    let live = running(&store, &own)?;
    let directory = File::open(&own)?;
    let stop = store.stop_exact(&own, &directory, live.id(), true)?;
    assert!(stop.post_stop_verified);

    // All of it is lost: it may run anywhere until its program ends.
    std::fs::write(
        &file,
        b"not a database, and long enough to say so".repeat(100),
    )?;
    let why = activity::checkout_busy(&profile, &other).unwrap_err();
    let why = why.to_string();
    assert!(why.contains(&id.to_string()), "{why}");
    assert!(why.contains("Quit the program"), "{why}");
    assert_eq!(unsure(&profile, &other)?, 1);
    // Closing it would not be enough, for the same reason.
    owner.unlock()?;
    assert!(!activity::checkout_busy(&profile, &own)?);
    assert_eq!(unsure(&profile, &other)?, 0);
    Ok(())
}
