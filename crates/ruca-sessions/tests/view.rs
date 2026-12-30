//! What the programs of a detached terminal hear of the window that shows it.
#![cfg(unix)]
use ruca_sessions::{Session, State, Store};
use ruca_terminal::{CursorStyle, Parser, View, ViewColors, fixed_color};
use std::{
    ffi::OsString,
    io,
    num::NonZeroU16,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

const DARK: ViewColors = {
    let mut colors = [0x10_20_30; 19];
    (colors[0], colors[1], colors[2]) = (0xeeeeee, 0x1e1e2e, 0xff8000);
    colors
};

/// The guard must drop before the temporary profile, including on a test panic.
struct Probe(Session);

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = self.0.stop();
        let _ = self.0.wait_stopped(Instant::now() + Duration::from_secs(5));
    }
}

impl Probe {
    fn start(store: &Store, root: &Path, script: &str, argument: &str) -> io::Result<Self> {
        let argv = ["/bin/sh", "-c", script, "probe", argument].map(OsString::from);
        let exe = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
        store.start(root, &argv, exe).map(Self)
    }

    fn wait(&self, what: &str, ready: impl Fn(&Session) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(90);
        while !ready(&self.0) {
            assert!(Instant::now() < deadline, "no {what}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn shows(&self, text: &str) {
        self.wait(text, |session| screen(session).0.contains(text));
    }

    fn exits(&self) {
        self.wait("exit", |session| {
            session.info().unwrap().state == State::Exited
        });
    }
}

/// The text and the shape of the cursor, as the owner has them.
fn screen(session: &Session) -> (String, CursorStyle) {
    let snapshot = session.screen().unwrap();
    let n = |size| NonZeroU16::new(size).unwrap();
    let mut parser = Parser::new(n(snapshot.rows), n(snapshot.cols), 0);
    parser.process(&snapshot.bytes);
    let screen = parser.screen();
    (screen.contents(), screen.cursor_style())
}

fn view(focused: bool, colors: ViewColors) -> View {
    View {
        focused: Some(focused),
        colors: Some(colors),
        cell: None,
    }
}

/// What a new session hears before a window shows it.
fn before(colors: ViewColors, cell: Option<[f32; 2]>) -> View {
    View {
        focused: None,
        cell,
        ..view(false, colors)
    }
}

#[test]
fn a_program_learns_the_colors_at_once_and_follows_the_view() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store::at(&tmp.path().join("state"))?;
    store.set_view(before(DARK, None));
    // Every color in one go, and then the answer that ends the list, as programs ask.
    let mut asked = "\x1b]11;?\x07".to_owned();
    let mut expected = "\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\".to_owned();
    for number in 0..=255 {
        let color = if number < 16 {
            DARK[3]
        } else {
            fixed_color(number)
        };
        let [_, r, g, b] = color.to_be_bytes();
        asked += &format!("\x1b]4;{number};?\x1b\\");
        expected +=
            &format!("\x1b]4;{number};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\x1b\\");
    }
    asked += "\x1b[?996n\x1b[?2031$p\x1b[c";
    expected += "\x1b[?997;1n\x1b[?2031;2$y\x1b[?1;2c";
    let script = format!(
        r#"stty raw -echo min 1 time 0
printf '%s' "$1"
dd bs=1 count={} of=colors 2>/dev/null
printf '\033[?1004h\033[?2031hREADY'
dd bs=1 count=12 of=told 2>/dev/null
printf '\033[?1004l\033[?2031lDEAF'
dd bs=1 count=1 of=typed 2>/dev/null"#,
        expected.len()
    );
    let mut probe = Probe::start(&store, tmp.path(), &script, &asked)?;
    probe.shows("READY");
    assert_eq!(
        String::from_utf8_lossy(&std::fs::read(tmp.path().join("colors"))?),
        expected
    );
    let mut light = DARK;
    light.swap(0, 1);
    probe.0.set_view(&view(true, light))?;
    probe.shows("DEAF");
    assert_eq!(
        std::fs::read(tmp.path().join("told"))?,
        b"\x1b[I\x1b[?997;2n"
    );
    probe.0.set_view(&view(false, DARK))?;
    // Longer than the owner takes to look.
    thread::sleep(Duration::from_millis(300));
    probe.0.send(b"k")?;
    probe.exits();
    assert_eq!(std::fs::read(tmp.path().join("typed"))?, b"k");
    // The program printed the questions. The answers are not output.
    assert!(probe.0.transcript()?.starts_with(asked.as_bytes()));
    Ok(())
}

#[test]
fn a_shown_file_asks_for_nothing() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store::at(&tmp.path().join("state"))?;
    store.set_view(before(DARK, Some([8.0, 17.0])));
    let file = "\x1b]11;?\x1b\\\x1b]4;1;?\x07\x1b[?996n\x1b[?1004$p\x1b[?1004h\x1b[?2031h\
        \x1b[14t\x1b[?1;1S\x1b]1337;ReportCellSize\x07\x1b_Ga=T,i=1;AAAA\x1b\\SHOWN";
    // A shell reads a line at first and its prompt key by key later.
    let script = r#"stty -echo
printf '%s' "$1"
IFS= read -r line
printf '%s' "$line" >line
stty raw
printf READY
dd bs=1 count=1 of=key 2>/dev/null"#;
    let mut probe = Probe::start(&store, tmp.path(), script, file)?;
    probe.shows("SHOWN");
    probe.0.set_view(&view(true, DARK))?;
    probe.0.send(b"typed\n")?;
    probe.shows("READY");
    probe.0.set_view(&view(false, [0; 19]))?;
    thread::sleep(Duration::from_millis(300));
    probe.0.send(b"k")?;
    probe.exits();
    assert_eq!(std::fs::read(tmp.path().join("line"))?, b"typed");
    assert_eq!(std::fs::read(tmp.path().join("key"))?, b"k");
    Ok(())
}

#[test]
fn a_shell_at_its_prompt_gets_no_answers_that_others_asked_for() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let profile = tmp.path().join("profile");
    let store = Store::at(&profile)?;
    std::fs::write(tmp.path().join(".bash_profile"), "PS1='READY> '\n")?;
    let asked = "\x1b]11;?\x1b\\\x1b[?996n\x1b[?1004h\x1b[?2031h";
    std::fs::write(tmp.path().join("asked"), asked)?;
    let started = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
        .env("HOME", tmp.path())
        .env("RUCA_HOME", &profile)
        .env("SHELL", "/bin/bash")
        .args(["start", "--cwd"])
        .arg(tmp.path())
        .output()?;
    let id = String::from_utf8_lossy(&started.stdout).trim().parse();
    let mut probe = Probe(store.open(id.expect("a session"))?);
    probe.shows("READY> ");
    probe.0.set_view(&view(true, DARK))?;
    // The first is over when its output is read, or nearly. The other prints below the prompt.
    let command = "cat asked; (sleep 0.5; cat asked; echo LA''TER) &\r";
    probe.0.send(command.as_bytes())?;
    probe.shows("LATER");
    probe.0.set_view(&view(false, [0; 19]))?;
    thread::sleep(Duration::from_millis(300));
    probe.0.send(b"echo own >typed\r")?;
    let typed = || std::fs::read(tmp.path().join("typed")).unwrap_or_default();
    probe.wait("command", |_| typed() == b"own\n");
    Ok(())
}

#[test]
fn a_killed_program_takes_its_cursor_and_its_reports_along() -> io::Result<()> {
    for (after, shape) in [
        ("", CursorStyle::Default),
        // A shell that has a shape of its own.
        (r"\033[4 q", CursorStyle::SteadyUnderline),
    ] {
        let tmp = tempfile::tempdir()?;
        let store = Store::at(&tmp.path().join("state"))?;
        let script = r#"set -m
stty raw -echo min 1 time 0
/bin/sh -c 'printf "\033[?1004h\033[?2031h\033[6 qEDITOR"; dd bs=1 count=1 of=key 2>/dev/null; kill -9 $$'
stty raw -echo
printf "$1"SHELL
dd bs=1 count=1 of=typed 2>/dev/null"#;
        let mut probe = Probe::start(&store, tmp.path(), script, after)?;
        probe.shows("EDITOR");
        assert_eq!(screen(&probe.0).1, CursorStyle::SteadyVerticalBar);
        probe.0.send(b"x")?;
        probe.shows("SHELL");
        assert_eq!(screen(&probe.0).1, shape);
        probe.0.set_view(&view(true, DARK))?;
        thread::sleep(Duration::from_millis(300));
        probe.0.send(b"k")?;
        probe.exits();
        assert_eq!(std::fs::read(tmp.path().join("typed"))?, b"k");
        // A window that reads the output instead of the screen comes to the same end.
        let n = |size| NonZeroU16::new(size).unwrap();
        let mut window = Parser::new(n(24), n(80), 0);
        window.process(&probe.0.transcript()?);
        assert_eq!(window.screen().cursor_style(), shape);
    }
    Ok(())
}

#[test]
fn a_program_learns_that_it_can_print_pictures_and_how_large_a_cell_is() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store::at(&tmp.path().join("state"))?;
    let cell = Some([8.4, 17.0]);
    store.set_view(before(DARK, cell));
    let asked = "\x1b[c\x1b[16t\x1b_Gi=7,a=q,s=1,v=1,f=24;AAAA\x1b\\";
    let expected = "\x1b[?1;2;4c\x1b[6;17;8t\x1b_Gi=7;OK\x1b\\";
    // The second time without pictures: a file that calls itself one leaves no trace either.
    let script = format!(
        r#"stty raw -echo min 1 time 0
printf '%s|%s' "$CLAUDE_CODE_FORCE_TERMINAL_IMAGES" "$KITTY_WINDOW_ID" >hints
printf '%s' "$1"
dd bs=1 count={} of=answers 2>/dev/null
printf '\033P0;1q"1;1;17;34~\033\\READY'
dd bs=1 count=1 of=key 2>/dev/null
printf 'a\033Pq~\033\\%sb' "$1"
dd bs=1 count=7 of=later 2>/dev/null"#,
        expected.len()
    );
    let mut probe = Probe::start(&store, tmp.path(), &script, asked)?;
    // The picture took three cells of two rows, and the text goes on in the second.
    probe.shows("\nREADY");
    let read = |name: &str| std::fs::read_to_string(tmp.path().join(name));
    assert_eq!(read("answers")?, expected);
    // A parent terminal can already supply either hint. Ruca preserves explicit values.
    let claude = std::env::var("CLAUDE_CODE_FORCE_TERMINAL_IMAGES").unwrap_or_else(|_| "1".into());
    let kitty = std::env::var("KITTY_WINDOW_ID").unwrap_or_default();
    assert_eq!(read("hints")?, format!("{claude}|{kitty}"));
    // A window gives a picture the same cells.
    assert_eq!(probe.0.screen()?.cell, cell);
    probe.0.set_view(&view(true, DARK))?;
    // Longer than the owner takes to look.
    thread::sleep(Duration::from_millis(300));
    probe.0.send(b"k")?;
    probe.exits();
    assert_eq!(read("later")?, "\x1b[?1;2c");
    assert_eq!(probe.0.screen()?.cell, None);
    assert!(screen(&probe.0).0.ends_with("READYab"));
    // What an old picture leaves at the start of the journal is no text.
    let folder = tmp.path().join(format!("state/sessions/{}", probe.0.id()));
    rusqlite::Connection::open(folder.join("session.sqlite3"))
        .and_then(|db| {
            db.execute_batch(
                "DELETE FROM output;
                 INSERT INTO output VALUES(109,CAST('QUJD' || char(7) || 'text' AS BLOB))",
            )
        })
        .map_err(io::Error::other)?;
    let (first, text, _) = probe.0.transcript_with_cursor()?;
    assert_eq!((first, text), (105, b"text".to_vec()));
    Ok(())
}
