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
         INSERT INTO session VALUES(1,24,80,X'6162',2,'running',0);
         CREATE TABLE output(end INTEGER PRIMARY KEY, data BLOB NOT NULL);
         INSERT INTO output VALUES(2,X'6162');"
    )?;
    for modern in [false, true] {
        if modern {
            db.execute_batch(
                "ALTER TABLE session ADD COLUMN reset_pending INTEGER;
                              ALTER TABLE session ADD COLUMN reset_at INTEGER;",
            )?;
        }
        let client = store.open(id)?;
        assert!(!client.request_input_mode_reset()? && !client.request_clear()?);
        assert_eq!(
            (client.screen()?.cleared_at, client.cleared_at()?),
            (None, 0)
        );
        assert_eq!(client.transcript()?, b"ab");
        let snapshot = client.screen()?;
        assert_eq!(snapshot.reset_at, None);
        assert_eq!(snapshot.bytes, b"ab");
        assert!(client.screen_since(snapshot.revision)?.is_none());
        let start = client.replay_since(u64::MAX, 0, None)?.unwrap();
        assert!(start.resets.is_empty());
        if modern {
            db.execute("UPDATE session SET reset_at=2,revision=2", [])?;
            let delta = client.replay_since(1, 2, None)?.unwrap();
            assert!(delta.bytes.is_empty());
            assert_eq!(delta.resets, [2]);
        }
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
        let deadline = Instant::now() + Duration::from_secs(60);
        while !ready() {
            assert!(Instant::now() < deadline, "session timed out");
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn multiple_resets_survive_detach_and_compact_with_the_journal()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let profile = root.path().join("profile");
        let store = Store::at(&profile)?;
        let exe = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
        let script = r#"stty -echo
printf 'normal\n\033[?1049hTUI1'
IFS= read -r _
i=0; while [ "$i" -lt 35 ]; do printf 'shell %d\n' "$i"; i=$((i+1)); done
printf '\033[?1049hTUI2'
IFS= read -r _
printf 'shell again\n\033[?1049hTUI3'
IFS= read -r _
"#;
        let mut owner = store.start(
            root.path(),
            &["/bin/sh".into(), "-c".into(), script.into()],
            exe,
        )?;
        let mut marks = vec![];
        let mut last_revision = u64::MAX;
        for name in ["TUI1", "TUI2", "TUI3"] {
            wait(|| {
                owner
                    .screen()
                    .unwrap()
                    .bytes
                    .windows(name.len())
                    .any(|s| s == name.as_bytes())
            });
            let before = owner.screen()?;
            assert!(owner.request_input_mode_reset()?);
            wait(|| owner.screen().unwrap().reset_at == Some(before.position));
            let current = owner.screen()?;
            let delta = owner
                .replay_since(before.revision, before.position, marks.last().copied())?
                .unwrap();
            assert!(delta.bytes.is_empty());
            assert_eq!(delta.resets, [before.position]);
            marks.push(before.position);
            last_revision = current.revision;
            owner.send(b"\r")?;
        }
        wait(|| owner.info().unwrap().state == State::Exited);
        let view = store.open(owner.id())?;
        let replay = view.replay_since(u64::MAX, 0, None)?.unwrap();
        assert_eq!(replay.bytes, view.transcript()?);
        assert_eq!(replay.resets, marks);
        assert!(replay.screen.revision > last_revision);
        let tail = view
            .replay_since(u64::MAX, marks[0], Some(marks[0]))?
            .unwrap();
        assert_eq!(tail.resets, marks[1..]);
        assert!(
            view.replay_since(
                replay.screen.revision,
                replay.screen.position,
                replay.screen.reset_at
            )?
            .is_none()
        );

        // Apply the owner's journal trim to this now-inactive test profile.
        let db = rusqlite::Connection::open(
            profile
                .join("sessions")
                .join(owner.id().to_string())
                .join("session.sqlite3"),
        )?;
        db.execute("DELETE FROM output WHERE end <= ?", [marks[1]])?;
        let trimmed = view.replay_since(u64::MAX, 0, None)?.unwrap();
        assert_eq!(trimmed.first, marks[1]);
        assert_eq!(trimmed.resets, marks[1..]);
        Ok(())
    }

    #[test]
    fn a_clear_drops_what_was_printed_but_waits_for_a_full_screen_program() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::at(&root.path().join("profile"))?;
        let exe = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
        let script = r#"stty -echo
printf 'old one\nold two\n$ kept'
IFS= read -r _
printf '\033[H\033[2Jtop\n$ \033[?1049hTUI'
IFS= read -r _
printf '\033[?1049lafter'
IFS= read -r _
"#;
        let argv = ["/bin/sh".into(), "-c".into(), script.into()];
        let mut owner = store.start(root.path(), &argv, exe)?;
        let id = owner.id();
        let shows = |text: &str| {
            let screen = store.open(id).unwrap().screen().unwrap();
            let mut parser = Parser::new(NonZeroU16::MIN, NonZeroU16::MIN, 0);
            parser.set_size(
                NonZeroU16::new(screen.rows).unwrap(),
                NonZeroU16::new(screen.cols).unwrap(),
            );
            parser.process(&screen.bytes);
            parser.screen().contents().trim() == text
        };
        wait(|| shows("old one\nold two\n$ kept"));
        let before = owner.screen()?;
        assert!(owner.request_clear()?);
        wait(|| shows("$ kept"));
        assert_eq!(owner.screen()?.cleared_at, Some(before.position));
        assert_eq!(owner.transcript()?, b"");
        // The bytes stay for what they set, such as the title of the window.
        let replay = owner.replay_since(u64::MAX, 0, None)?.unwrap();
        assert_eq!(replay.bytes.len() as u64, before.position);

        // The answer to a key that was sent after the request is not dropped.
        assert!(owner.request_clear()?);
        owner.send(b"\r")?;
        wait(|| shows("TUI"));
        let (missing, bytes, completed) = owner.transcript_with_cursor()?;
        assert_eq!((missing, completed), (0, Some(3)));
        let printed = ruca_sessions::plain_transcript(&bytes);
        assert!(printed.contains("top") && !printed.contains("old"));

        let cleared = owner.screen()?.cleared_at;
        assert!(owner.request_clear()?);
        owner.resize(28, 90)?;
        wait(|| owner.screen().unwrap().cols == 90);
        assert!(shows("TUI"));
        assert_eq!(owner.screen()?.cleared_at, cleared);
        owner.send(b"\r")?;
        wait(|| shows("$ after"));
        assert!(owner.screen()?.cleared_at > cleared);
        owner.send(b"\r")?;
        wait(|| owner.info().unwrap().state == State::Exited);
        assert!(!owner.request_clear()?);
        Ok(())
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
printf 'answer=%s\033[?2004l' "$answer"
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
        assert!(!screen.application_cursor() && !screen.hide_cursor());
        assert!(screen.bracketed_paste());
        assert_eq!(screen.mouse_protocol_mode(), MouseProtocolMode::None);

        view.resize(28, 90)?;
        wait(|| view.screen().unwrap().cols == 90);
        let resized = view.screen()?;
        assert_eq!(resized.reset_at, after.reset_at);
        assert_eq!(resized.position, before.position);
        parser.process(&resized.bytes);
        assert!(parser.screen().bracketed_paste());
        assert_eq!(view.transcript()?, raw);
        owner.send(b"next\r")?;
        wait(|| view.info().unwrap().state == State::Exited);
        let last = view.screen()?;
        parser.process(&last.bytes);
        assert_eq!(last.reset_at, after.reset_at);
        assert!(parser.screen().contents().contains("answer=next"));
        assert!(!parser.screen().bracketed_paste());
        assert!(!view.request_input_mode_reset()?);
        Ok(())
    }
}
