//! A session whose record is damaged neither hides the others nor goes missing.
use ruca_sessions::{State, Store};
use std::io;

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
    owner.try_lock().map_err(io::Error::other)?;
    let rows = store.list()?;
    let row = rows.iter().find(|row| row.id == bad).unwrap();
    assert_eq!(row.state, State::Running);
    assert!(row.unplaced());
    assert_eq!(store.capacity(None)?.running, 1);
    assert!(store.placed().is_err());

    // So another one cannot be certified as the last that ran here.
    #[cfg(unix)]
    {
        let program = ["/bin/sh".into(), "-c".into(), "read -r _".into()];
        let worker = std::path::Path::new(env!("CARGO_BIN_EXE_ruca-session"));
        let live = store.start(root.path(), &program, worker)?;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while live.info()?.state != State::Running {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let (cwd, directory) = (live.info()?.cwd, std::fs::File::open(root.path())?);
        let error = store.stop_exact(&cwd, &directory, live.id(), false).err();
        assert_eq!(error.unwrap().to_string(), "terminal_liveness_unavailable");
        let stop = store.stop_exact(&cwd, &directory, live.id(), true)?;
        assert!(stop.post_stop_verified);
    }
    Ok(())
}
