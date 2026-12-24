#![cfg(unix)]
//! A program can end while the user types.
use ruca_sessions::{State, Store};
use std::{
    io,
    path::Path,
    thread,
    time::{Duration, Instant},
};

#[test]
fn input_that_arrives_as_the_program_ends_does_not_hide_its_exit_code() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let argv = ["/bin/sh", "-c", "read -r _; exit 7"].map(std::ffi::OsString::from);
    let deadline = Instant::now() + Duration::from_secs(80);
    // The input has to arrive between the exit and the worker's next look, so try a few times.
    for pause in 1..=6 {
        let mut session = store.start(
            root.path(),
            &argv,
            Path::new(env!("CARGO_BIN_EXE_ruca-session")),
        )?;
        while matches!(session.info()?.state, State::Starting | State::Running) {
            assert!(Instant::now() < deadline, "the session did not end");
            // An ended session takes no input.
            let _ = session.send(b"x\r");
            thread::sleep(Duration::from_millis(pause));
        }
        let info = session.info()?;
        assert_eq!((info.state, info.exit_code), (State::Exited, Some(7)));
    }
    Ok(())
}
