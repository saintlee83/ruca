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
    // Lines of several rows count as one, also when the program has cleared what was before. No
    // letter turns the others around.
    let script = format!(
        "echo old; i=0; while [ $i -lt 60 ]; do echo; i=$((i+1)); done; printf '\\033[3J'; \
         i=0; while [ $i -lt 60 ]; do echo {long}; i=$((i+1)); done; \
         printf 'a\\342\\200\\256b\\n'"
    );
    let it = start(root.path(), &script)?;
    it.0.wait_for(None, LONG)?;
    let (lines, more) = it.0.last_lines(50)?;
    assert_eq!((lines.len(), more), (50, true));
    assert!(lines[..49].iter().all(|line| *line == long));
    assert_eq!(lines[49], "ab");
    assert!(it.0.last_lines(5000)?.0.len() >= 61);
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
            store.open(id)?.wait_for(Some("ready and serving"), LONG)
        });
        thread::sleep(Duration::from_millis(600));
        fs::write(&go, "")?;
        let line = found(waiting.join().unwrap()?);
        assert_eq!(line, "ready and serving");
        io::Result::Ok(())
    })?;
    let Waited::Ended(info) = it.0.wait_for(Some("never"), LONG)? else {
        panic!("it has ended");
    };
    assert_eq!((info.state, info.exit_code), (State::Exited, Some(7)));
    Ok(())
}

#[test]
fn what_stands_in_two_places_is_no_text_in_one_line() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let it = start(
        root.path(),
        "printf '\\033[?1049hmenu'; while [ ! -e go ]; do sleep 0.1; done; \
         printf '\\033[5;1Hrea\\033[9;1Hdy'; sleep 0.5; printf '\\033[3;1H\\355\\225\\234'; \
         sleep 0.5; printf '\\033[1m\\352\\270\\200'; sleep 60",
    )?;
    found(it.0.wait_for(Some("menu"), LONG)?);
    let id = it.0.id();
    thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            let store = Store::at(&root.path().join("profile"))?;
            store
                .open(id)?
                .wait_for(Some("ready"), Duration::from_secs(4))
        });
        thread::sleep(Duration::from_millis(600));
        fs::write(root.path().join("go"), "")?;
        assert_eq!(found(it.0.wait_for(Some("한글"), LONG)?), "한글");
        assert!(matches!(waiting.join().unwrap()?, Waited::TimeUp));
        io::Result::Ok(())
    })
}

#[test]
fn a_byte_cursor_reads_new_lines_without_repeating_a_page() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let it = start(root.path(), "printf 'one\\n\\033[32m둘\\033[0m\\nthree\\n'")?;
    it.0.wait_for(None, LONG)?;
    let (_, _, end, _) = it.0.read_lines(None, 1)?;
    let (page, gap, next, more) = it.0.read_lines(Some(0), 2)?;
    assert_eq!(page, ["one", "둘"]);
    assert!(!gap && more && next < end);
    let (page, gap, next, more) = it.0.read_lines(Some(next), 2)?;
    assert_eq!(page, ["three"]);
    assert!(!gap && !more && next == end);
    assert!(it.0.read_lines(Some(end), 2)?.0.is_empty());
    assert!(it.0.read_lines(Some(end + 1), 2).is_err());
    Ok(())
}

#[test]
fn a_live_cursor_can_end_inside_a_korean_character() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    // "A한글" with the first byte of 한 in one PTY write and the rest in another.
    let it = start(
        root.path(),
        "printf 'A\\355'; while [ ! -e go ]; do sleep 0.1; done; printf '\\225\\234\\352\\270\\200'",
    )?;
    let until = Instant::now() + LONG;
    loop {
        let (lines, gap, next, more) = it.0.read_lines(Some(0), 1)?;
        if next >= 2 {
            assert_eq!(next, 2);
            assert_eq!(lines, ["A"]);
            assert!(!gap && !more);
            break;
        }
        assert!(Instant::now() < until, "waiting for the first two bytes");
        thread::sleep(Duration::from_millis(10));
    }
    fs::write(root.path().join("go"), "")?;
    assert!(matches!(it.0.wait_for(None, LONG)?, Waited::Ended(_)));
    let (lines, gap, next, more) = it.0.read_lines(Some(2), 1)?;
    assert_eq!(lines, ["한글"]);
    assert_eq!(next, 7);
    assert!(!gap && !more);
    Ok(())
}
