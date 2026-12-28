use super::super::{Attachment, PART, all_lines, tests::own_session};
use super::*;
use rusqlite::Connection;
use std::sync::atomic::AtomicUsize;

/// A window with one terminal, and what stands in for the worker of its session. The looks of the
/// reader are taken here, one by one.
struct Stage {
    ctx: egui::Context,
    reader: Arc<Reader>,
    sessions: Store,
    round: Round,
    pane: Attachment,
    db: Connection,
    woken: Arc<AtomicUsize>,
    _owner: std::fs::File,
    _temp: tempfile::TempDir,
}

impl Stage {
    fn new() -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let cwd = temp.path().canonicalize()?;
        let (session, db, _owner) = own_session(&cwd)?;
        let ctx = egui::Context::default();
        let woken = Arc::new(AtomicUsize::new(0));
        let count = woken.clone();
        ctx.set_request_repaint_callback(move |_| _ = count.fetch_add(1, Ordering::Relaxed));
        let reader = Arc::new(Reader::default());
        let pane = Attachment::new(session, 50_000, &cwd)?;
        pane.follow(&reader);
        let mut stage = Self {
            ctx,
            reader,
            sessions: Store::at(&cwd.join("profile"))?,
            round: Round::default(),
            pane,
            db,
            woken,
            _owner,
            _temp: temp,
        };
        // How the session and the chats stand is news once.
        stage.look(false);
        stage.pane.status()?;
        assert!(stage.reader.take_came() && stage.reader.take_chats());
        Ok(stage)
    }

    fn print(&self, text: &str) {
        self.db
            .execute(
                "UPDATE session SET position=position+length(CAST(?1 AS BLOB)),revision=revision+1",
                [text],
            )
            .and(self.db.execute(
                "INSERT INTO output SELECT position,CAST(?1 AS BLOB) FROM session",
                [text],
            ))
            .unwrap();
    }

    fn run(&self, sql: &str) {
        self.db.execute_batch(sql).unwrap();
    }

    /// The look that comes every second, after a frame with the terminal in it or without.
    /// Returns how often it woke the window.
    fn look(&mut self, drawn: bool) -> usize {
        // What was asked for before is over with some empty frames.
        for _ in 0..3 {
            let _ = self.ctx.run(Default::default(), |_| {});
        }
        let _ = self.ctx.run(Default::default(), |ctx| {
            if drawn {
                self.pane.drawn(ctx, false);
            }
        });
        let before = self.woken.load(Ordering::Relaxed);
        self.round.second = None;
        self.reader.look(&self.ctx, &self.sessions, &mut self.round);
        self.woken.load(Ordering::Relaxed) - before
    }

    fn lines(&self) -> Vec<String> {
        self.pane.with_screen(all_lines)
    }
}

#[test]
fn the_window_wakes_for_what_is_new_and_reads_nothing_itself() -> io::Result<()> {
    let mut s = Stage::new()?;
    for drawn in [true, false] {
        for _ in 0..5 {
            assert_eq!(s.look(drawn), 0, "Nothing happened.");
        }
        assert!(!s.reader.take_came() && !s.reader.take_chats());
        s.print(&format!("in view: {drawn}\x07\r\n"));
        assert_eq!(s.look(drawn), 1);
        // Another terminal's tab shows the bell, so that one needs a look.
        assert_eq!(s.reader.take_came(), !drawn);
        let before = READS.get();
        assert_eq!(s.pane.status()?, None);
        assert_eq!(READS.get(), before);
        assert!(s.lines().contains(&format!("in view: {drawn}")));
        assert!(s.pane.take_bell() && !s.pane.take_bell());
        assert!(!s.pane.behind());
    }
    // The end comes with the last output, not before it.
    s.pane.time = Duration::ZERO;
    s.print(&"much\r\n".repeat(3 * PART / 6));
    s.print("the very last");
    s.run("UPDATE session SET state='exited',code=3");
    assert_eq!(s.look(true), 1);
    let mut frames = 0;
    while s.pane.status()?.is_none() {
        assert!(s.pane.behind());
        frames += 1;
    }
    assert_eq!(frames, 3);
    assert_eq!(s.pane.status()?.as_deref(), Some("exit 3"));
    assert!(s.lines().contains(&"the very last".to_owned()));
    for drawn in [true, false] {
        assert_eq!(s.look(drawn), 0, "It ended.");
    }
    Ok(())
}

#[test]
fn a_terminal_that_cannot_be_read_says_so_once() -> io::Result<()> {
    let mut s = Stage::new()?;
    s.print("before");
    s.run("ALTER TABLE output RENAME TO away");
    assert_eq!(s.look(false), 1);
    assert!(s.pane.status().is_err());
    for _ in 0..3 {
        assert_eq!(s.look(false), 0);
        assert!(s.pane.status().is_err());
    }
    s.run("ALTER TABLE away RENAME TO output");
    assert_eq!(s.look(false), 1);
    assert_eq!(s.pane.status()?, None);
    assert_eq!(s.lines()[0], "before");
    Ok(())
}

#[test]
fn a_flood_comes_in_parts_and_nothing_is_lost_doubled_or_moved() -> io::Result<()> {
    let mut s = Stage::new()?;
    let mut whole = Attachment::new(s.sessions.open(s.pane.id())?, 50_000, s._temp.path())?;
    s.pane.time = Duration::ZERO;
    let (mut bells, mut parts) = (0, 0);
    for round in 0..12 {
        let line = |i| format!("{round}/{i} \x1b[3{}m한글\x1b[0m\r\n", i % 8);
        s.print(&(0..1_000).map(line).collect::<String>());
        s.print(&format!("\x07\x1b]2;title {round}\x07"));
        match round {
            // A full-screen program, which is interrupted.
            3 => s.print("\x1b[?1049h\x1b[2J\x1b[5;5Hpage"),
            4 => {
                s.run("UPDATE session SET reset_at=position");
                s.print("\x1b[?1049l");
            }
            7 => s.run("UPDATE session SET rows=30,cols=100,revision=revision+1"),
            _ => {}
        }
        // More comes while the last read is still on its way to the screen.
        s.look(round % 2 == 0);
        for _ in 0..3 {
            let before = s.pane.coming.as_ref().map_or(0, |c| c.done);
            s.pane.status()?;
            let after = s.pane.coming.as_ref().map_or(before, |c| c.done);
            assert!(after - before <= PART);
            parts += 1;
        }
        bells += std::mem::take(&mut s.pane.parser.callbacks_mut().1);
        if round == 8 {
            // Something is decided by it: all of it is taken in at once.
            s.pane.catch_up()?;
            assert!(!s.pane.behind());
            whole.status()?;
            assert_eq!(s.lines(), whole.with_screen(all_lines));
        }
    }
    while s.pane.behind() || s.look(true) > 0 {
        s.pane.status()?;
        bells += std::mem::take(&mut s.pane.parser.callbacks_mut().1);
        parts += 1;
    }
    assert!(parts > 40, "{parts}");
    whole.status()?;
    assert_eq!(bells, 12);
    assert_eq!(s.pane.window_title(), "title 11");
    assert_eq!(s.lines(), whole.with_screen(all_lines));
    let same = |pane: &Attachment| pane.with_screen(|s| (s.size(), s.state_formatted()));
    assert!(same(&s.pane) == same(&whole));
    Ok(())
}

#[test]
fn a_question_in_a_part_is_answered_by_the_owner_or_else_once() -> io::Result<()> {
    let mut s = Stage::new()?;
    s.pane.time = Duration::ZERO;
    for (flags, answers) in [("NULL", 1), ("0", 0)] {
        s.run(&format!("UPDATE session SET keyboard_flags={flags}"));
        s.print(&format!("\x1b[?u{}", "much\r\n".repeat(3 * PART / 6)));
        s.look(true);
        let (mut frames, mut said) = (0, vec![]);
        while frames == 0 || s.pane.behind() {
            s.pane.status()?;
            said.extend(s.pane.take_kitty_query());
            frames += 1;
        }
        assert!(frames > 2);
        assert_eq!(said, vec![b"\x1b[?0u".to_vec(); answers]);
    }
    Ok(())
}

#[test]
fn a_terminal_opens_while_another_one_is_slow_to_read() -> io::Result<()> {
    let s = Stage::new()?;
    let (reader, ctx, sessions) = (s.reader.clone(), s.ctx.clone(), s.sessions.clone());
    let pane = s.pane.session.clone();
    let slow = lock(&pane.source);
    let look = thread::spawn(move || reader.look(&ctx, &sessions, &mut Round::default()));
    let until = Instant::now() + Duration::from_secs(20);
    while lock(&pane.mail).cursor.is_some() && Instant::now() < until {
        thread::yield_now();
    }
    let reads = lock(&pane.mail).cursor.is_none();
    let free = s.reader.panes.try_lock().is_ok();
    drop(slow);
    look.join().unwrap();
    assert!(reads && free);
    Ok(())
}

#[test]
fn what_is_read_late_is_not_shown_twice() -> io::Result<()> {
    let mut s = Stage::new()?;
    s.print("one ");
    // The reader began before the window read it all by itself.
    let late = s.pane.session.read(s.pane.cursor());
    s.pane.catch_up()?;
    s.print("two");
    lock(&s.pane.session.mail).read = Some(late);
    s.pane.status()?;
    assert_eq!(s.lines()[0].trim_end(), "one");
    s.look(true);
    s.pane.status()?;
    assert_eq!(s.lines()[0], "one two");
    // It ended before such a read, which the reader takes for told.
    s.print(" three");
    let from = s.pane.cursor();
    s.pane.catch_up()?;
    s.run("UPDATE session SET state='exited',code=3");
    lock(&s.pane.session.mail).cursor = Some(from);
    s.look(true);
    assert_eq!(s.pane.status()?, None);
    s.look(true);
    assert_eq!(s.pane.status()?.as_deref(), Some("exit 3"));
    assert_eq!(s.lines()[0], "one two three");
    Ok(())
}

#[test]
fn a_terminal_is_looked_at_as_soon_as_it_may_have_something() -> io::Result<()> {
    let mut s = Stage::new()?;
    let ctx = s.ctx.clone();
    let wait = |s: &mut Stage| {
        s.look(true);
        s.pane.status().unwrap();
        s.reader.look(&s.ctx, &s.sessions, &mut s.round)
    };
    assert!(wait(&mut s) > BUSY);
    s.pane.send(b"x")?;
    assert!(wait(&mut s) <= TYPED);
    s.print("x");
    // Nobody sees it: once a second is enough, also for one that prints.
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("window-occluded"), true));
    let input = egui::RawInput {
        focused: false,
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| s.pane.drawn(ctx, false));
    s.round.second = None;
    assert!(s.reader.look(&s.ctx, &s.sessions, &mut s.round) > QUIET);
    assert!(s.reader.take_came());
    Ok(())
}

#[test]
fn the_thread_of_a_window_ends_with_it() -> io::Result<()> {
    let s = Stage::new()?;
    s.reader.start(&s.ctx, &s.sessions);
    let reader = Arc::downgrade(&s.reader);
    drop(s);
    let until = Instant::now() + Duration::from_secs(20);
    while reader.strong_count() > 0 {
        assert!(Instant::now() < until);
        thread::yield_now();
    }
    Ok(())
}
