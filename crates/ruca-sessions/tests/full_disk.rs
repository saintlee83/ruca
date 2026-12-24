#![cfg(unix)]
//! What a session does when its record cannot be written. The faults are triggers in a
//! temporary profile, so that no test needs a disk that is really full.
use ruca_sessions::{State, Store};
use ruca_terminal::Parser;
use std::{
    fs, io,
    num::NonZeroU16,
    path::Path,
    thread,
    time::{Duration, Instant},
};

fn wait(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !ready() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_program_outlives_a_full_disk_and_the_missing_output_is_named() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let script = r#"stty -echo; echo ready
while read -r line; do
  echo "$line" >>got
  [ "$line" = quit ] && { echo bye; exit 7; }
  echo "print $line"
done"#;
    let mut session = Store::at(&profile)?.start(
        root.path(),
        &["/bin/sh".into(), "-c".into(), script.into()],
        Path::new(env!("CARGO_BIN_EXE_ruca-session")),
    )?;
    let log = |session: &ruca_sessions::Session| {
        String::from_utf8_lossy(&session.transcript().unwrap()).into_owned()
    };
    let got = || fs::read_to_string(root.path().join("got")).unwrap_or_default();
    wait("start", || log(&session).contains("ready"));
    let folder = profile.join("sessions").join(session.id().to_string());
    let db =
        rusqlite::Connection::open(folder.join("session.sqlite3")).map_err(io::Error::other)?;
    db.busy_timeout(Duration::from_secs(20))
        .map_err(io::Error::other)?;
    let change = |sql: &str| db.execute_batch(sql).map_err(io::Error::other);
    let refuse = |name: &str, what: &str| {
        change(&format!(
            "CREATE TRIGGER {name} BEFORE {what}
             BEGIN SELECT RAISE(ABORT,'database or disk is full'); END"
        ))
    };

    // Only the output has no room: the screen goes on, and says so.
    refuse("no_output", "INSERT ON output")?;
    session.send(b"one\n")?;
    wait("screen", || {
        let screen = session.screen().unwrap().bytes;
        String::from_utf8_lossy(&screen).contains("print one")
    });
    let info = session.info()?;
    assert_eq!(info.state, State::Running);
    let error = info.error.unwrap();
    assert!(
        error.contains("could not save 11 bytes") && error.contains("disk is full"),
        "{error}"
    );
    assert!(!log(&session).contains("print one"));

    // Nothing can be written: what was typed still arrives, and once.
    refuse("no_screen", "UPDATE OF revision ON session")?;
    refuse("no_removal", "DELETE ON input")?;
    session.send(b"two\n")?;
    session.send(b"three\n")?;
    wait("input", || got().contains("three"));
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(got(), "one\ntwo\nthree\n");
    assert_eq!(session.info()?.state, State::Running);

    // There is room again, with nothing new to print.
    change("DROP TRIGGER no_output; DROP TRIGGER no_screen; DROP TRIGGER no_removal")?;
    wait("recovery", || session.info().unwrap().error.is_none());
    session.send(b"four\n")?;
    wait("output", || log(&session).contains("print four"));
    let text = log(&session);
    let notice = text.find("Ruca could not save").expect("a notice");
    assert!(text.find("ready").unwrap() < notice && notice < text.find("print four").unwrap());
    wait("queue", || {
        db.query_row("SELECT count(*)=0 FROM input", [], |row| row.get(0))
            .unwrap()
    });
    assert_eq!(got(), "one\ntwo\nthree\nfour\n");
    wait("position", || {
        session.screen().unwrap().position == session.transcript().unwrap().len() as u64
    });

    // Whoever follows the journal has the same screen, and the notice above it.
    let screen = session.screen()?;
    let size = |n| NonZeroU16::new(n).unwrap();
    let mut reader = Parser::new(size(screen.rows), size(screen.cols), 1000);
    reader.process(&session.transcript()?);
    let mut owner = Parser::new(size(screen.rows), size(screen.cols), 1000);
    owner.process(&screen.bytes);
    assert_eq!(reader.screen().contents(), owner.screen().contents());
    assert!(reader.screen().contents().contains("print three"));
    reader.screen_mut().set_scrollback(1000);
    let above = reader.screen().contents();
    assert!(
        above.contains("ready") && !above.contains("print three"),
        "{above}"
    );

    // Input modes that were reset meanwhile are told afterwards, where it was.
    let at = session.screen()?.position;
    refuse("no_screen", "UPDATE OF revision ON session")?;
    assert!(session.request_input_mode_reset()?);
    wait("reset", || {
        db.query_row("SELECT reset_pending=0 FROM session", [], |row| row.get(0))
            .unwrap()
    });
    session.send(b"five\n")?;
    wait("output", || log(&session).contains("print five"));
    change("DROP TRIGGER no_screen")?;
    wait("told", || session.screen().unwrap().reset_at.is_some());
    let told = session.screen()?;
    assert_eq!(told.reset_at, Some(at));
    assert!(told.position > at);

    // The program can also end before there is room.
    refuse("no_output", "INSERT ON output")?;
    session.send(b"quit\n")?;
    wait("end", || session.info().unwrap().state != State::Running);
    let info = session.info()?;
    assert_eq!((info.state, info.exit_code), (State::Exited, Some(7)));
    assert!(info.error.unwrap().contains("could not save"));
    Ok(())
}
