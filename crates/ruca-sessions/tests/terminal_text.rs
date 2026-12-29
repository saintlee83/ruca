//! What `ruca terminal read` and `wait` see of a terminal, with real programs.
#![cfg(unix)]
use ruca_sessions::{Session, State, Store, Waited};
use std::{
    fs, io,
    path::Path,
    thread,
    time::{Duration, Instant},
};

const LONG: Duration = Duration::from_secs(60);

struct Stop(Session);
impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.0.stop();
    }
}

fn start(root: &Path, script: &str) -> io::Result<Stop> {
    let argv = ["/bin/sh", "-c", script].map(Into::into);
    let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
    let session = Store::at(&root.join("profile"))?.start(root, &argv, worker)?;
    Ok(Stop(session))
}

fn found(waited: Waited) -> String {
    match waited {
        Waited::Found(line) => line,
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_last_lines_are_those_the_terminal_shows() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let long = "x".repeat(200);
    let script = format!(
        "i=0; while [ $i -lt 300 ]; do echo \"line $i\"; i=$((i+1)); done; \
         printf '10%%\\r\\033[32m99%%\\033[0m\\n{long}\\n\\n'"
    );
    let it = start(root.path(), &script)?;
    assert!(matches!(it.0.wait_for(None, LONG)?, Waited::Ended(info) if info.exit_code == Some(0)));
    let (lines, more) = it.0.last_lines(3)?;
    assert_eq!(lines, ["line 299", "99%", &long]);
    assert!(more);
    let (all, more) = it.0.last_lines(1000)?;
    assert_eq!((all.len(), more), (302, false));
    // The screen of a full-screen program, and not what it drew before.
    let it = start(
        root.path(),
        "echo before; printf '\\033[?1049hold\\033[H\\033[2Jmenu'; sleep 60",
    )?;
    found(it.0.wait_for(Some("menu"), LONG)?);
    assert_eq!(it.0.last_lines(100)?.0, ["menu"]);
    Ok(())
}

#[test]
fn a_text_counts_on_the_screen_and_in_what_comes_and_no_earlier() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let go = root.path().join("go");
    let flood = "i=0; while [ $i -lt 200 ]; do echo $i; i=$((i+1)); done";
    let it = start(
        root.path(),
        &format!(
            "echo gone early; {flood}; printf ready; while [ ! -e go ]; do sleep 0.1; done; \
             printf ' and \\033[1mser\\033[0mving\\n'; {flood}; echo over; exit 7"
        ),
    )?;
    assert_eq!(found(it.0.wait_for(Some("ready"), LONG)?), "ready");
    let before = Instant::now();
    let short = Duration::from_millis(500);
    assert!(matches!(
        it.0.wait_for(Some("gone early"), short)?,
        Waited::TimeUp
    ));
    assert!(before.elapsed() >= short);
    assert!(matches!(it.0.wait_for(None, short)?, Waited::TimeUp));
    // It is printed after the call began, in pieces and with colors, and scrolls away at once.
    let id = it.0.id();
    thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            let store = Store::at(&root.path().join("profile"))?;
            store.open(id)?.wait_for(Some("serving"), LONG)
        });
        thread::sleep(Duration::from_millis(600));
        fs::write(&go, "")?;
        let line = found(waiting.join().unwrap()?);
        assert!(line.ends_with("and serving"), "{line}");
        io::Result::Ok(())
    })?;
    let Waited::Ended(info) = it.0.wait_for(Some("never"), LONG)? else {
        panic!("it has ended");
    };
    assert_eq!((info.state, info.exit_code), (State::Exited, Some(7)));
    Ok(())
}
