//! A renderer reset changes terminal state across clients without generating input or output.
#[test]
fn older_profiles_and_noninteractive_workers_can_still_be_read()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().join("profile");
    let store = ruca_sessions::Store::at(&profile)?;
    let id = ruca_sessions::Uuid::new_v4();
    let directory = ruca_sessions::owner_directory(&profile.join("sessions").join(id.to_string()))?;
    let db = rusqlite::Connection::open(directory.join("session.sqlite3"))?;
    db.execute_batch(
        "CREATE TABLE session(revision INTEGER,rows INTEGER,cols INTEGER,screen BLOB,position INTEGER,state TEXT,stop INTEGER);
         INSERT INTO session VALUES(1,24,80,X'6162',2,'running',0);"
    )?;
    for modern in [false, true] {
        if modern {
            db.execute_batch(
                "ALTER TABLE session ADD COLUMN reset_pending INTEGER;
                              ALTER TABLE session ADD COLUMN reset_at INTEGER;",
            )?;
        }
        let client = store.open(id)?;
        assert!(!client.request_input_mode_reset()?);
        let snapshot = client.screen()?;
        assert_eq!(snapshot.reset_at, None);
        assert_eq!(snapshot.bytes, b"ab");
        assert!(client.screen_since(snapshot.revision)?.is_none());
    }
    Ok(())
}

#[cfg(unix)]
mod unix {
    use ruca_sessions::{State, Store};
    use ruca_terminal::{MouseProtocolMode, Parser};
    use std::{
        io,
        num::NonZeroU16,
        path::Path,
        thread,
        time::{Duration, Instant},
    };

    fn wait(mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready() {
            assert!(Instant::now() < deadline, "session timed out");
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn reset_keeps_the_same_shell_normal_buffer_and_journal() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::at(&root.path().join("profile"))?;
        let exe = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
        let mut owner = store.start(
            root.path(),
            &[
                "/bin/sh".into(),
                "-c".into(),
                r#"stty -echo
printf 'normal\n\033[?1049h\033[?25l\033[?1h\033[?2004h\033[?1003h\033[?1006hTUI'
IFS= read -r answer
printf 'answer=%s\033[?2004h' "$answer"
"#
                .into(),
            ],
            exe,
        )?;
        let view = store.open(owner.id())?;
        wait(|| view.screen().unwrap().bytes.windows(3).any(|x| x == b"TUI"));
        let before = view.screen()?;
        let raw = view.transcript()?;
        assert!(view.request_input_mode_reset()?);
        wait(|| view.screen().unwrap().reset_at.is_some());
        let after = store.open(owner.id())?.screen()?;
        assert!(after.revision > before.revision);
        assert_eq!(after.reset_at, Some(before.position));
        assert_eq!(after.position, before.position);
        assert_eq!(view.transcript()?, raw);
        assert_eq!(view.info()?.state, State::Running);
        let mut parser = Parser::new(
            NonZeroU16::new(24).unwrap(),
            NonZeroU16::new(80).unwrap(),
            0,
        );
        parser.process(&after.bytes);
        let screen = parser.screen();
        assert_eq!(screen.contents().trim(), "normal");
        assert!(!screen.application_cursor() && !screen.hide_cursor() && !screen.bracketed_paste());
        assert_eq!(screen.mouse_protocol_mode(), MouseProtocolMode::None);

        view.resize(28, 90)?;
        wait(|| view.screen().unwrap().cols == 90);
        let resized = view.screen()?;
        assert_eq!(resized.reset_at, after.reset_at);
        assert_eq!(resized.position, before.position);
        assert_eq!(view.transcript()?, raw);
        owner.send(b"next\r")?;
        wait(|| view.info().unwrap().state == State::Exited);
        let last = view.screen()?;
        parser.process(&last.bytes);
        assert_eq!(last.reset_at, after.reset_at);
        assert!(parser.screen().contents().contains("answer=next"));
        assert!(parser.screen().bracketed_paste());
        assert!(!view.request_input_mode_reset()?);
        Ok(())
    }
}
