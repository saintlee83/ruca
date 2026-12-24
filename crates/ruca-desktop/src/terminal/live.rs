//! Real sessions, whose program goes on when the test types a line.
use super::*;
use ruca_sessions::{Session, Store};

struct Stop(Session);
impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.0.stop();
    }
}

fn wait(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !ready() {
        assert!(Instant::now() < deadline, "the session did not get there");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn start(root: &Path, script: &str) -> io::Result<(Store, Stop)> {
    let store = Store::at(&root.join("profile"))?;
    let argv = ["/bin/sh", "-c", script].map(std::ffi::OsString::from);
    let session = store.start(root, &argv, &std::env::current_exe()?)?;
    Ok((store, Stop(session)))
}

fn shows(session: &Session, text: &str) -> bool {
    let screen = session.screen().unwrap();
    String::from_utf8_lossy(&screen.bytes).contains(text)
}

#[test]
fn an_old_bell_and_copy_stay_in_the_past_when_a_window_attaches() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (store, mut session) = start(
        root.path(),
        r#"stty -echo
printf '\033]52;c;b2xk\007\007ready'
read -r _
printf '\033]52;c;bmV3\007\007again'
read -r _"#,
    )?;
    wait(|| shows(&session.0, "ready"));
    let mut view = Attachment::new(store.open(session.0.id())?, 100, root.path())?;
    assert_eq!(view.take_clipboard(), None);
    assert!(!view.take_bell());
    session.0.send(b"\r")?;
    wait(|| shows(&session.0, "again"));
    wait(|| {
        view.status().unwrap();
        view.with_screen(|s| s.contents().contains("again"))
    });
    assert_eq!(view.take_clipboard(), Some(Copied::Text("new".into())));
    assert!(view.take_bell());
    Ok(())
}

/// A pane whose program printed `line 0` to `line 39`, then prints `script` for every line typed.
fn pane(root: &Path, script: &str) -> io::Result<(Stop, Terminal)> {
    let lines = "i=0; while [ $i -lt 40 ]; do echo \"line $i\"; i=$((i+1)); done; printf first";
    let (store, session) = start(
        root,
        &format!("stty -echo; {lines}; read -r _; {script}; read -r _"),
    )?;
    wait(|| shows(&session.0, "first"));
    let pane = Terminal::attach(store.open(session.0.id())?)?;
    Ok((session, pane))
}

fn until(pane: &mut Terminal, text: &str) {
    wait(|| {
        pane.poll();
        let mut seen = false;
        pane.session
            .visit_lines(&mut |line| seen |= line.contains(text));
        seen
    });
}

fn row_of(pane: &Terminal, text: &str) -> u16 {
    pane.session
        .with_screen(|s| s.contents().lines().position(|line| line == text))
        .unwrap() as u16
}

#[test]
fn a_selection_moves_up_with_its_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut session, mut pane) = pane(root.path(), r"printf '\nsome\nmore\nsecond'")?;
    let row = row_of(&pane, "line 30");
    pane.selection = Some(((row, 0), (row, 6)));
    session.0.send(b"\r")?;
    until(&mut pane, "second");
    assert_eq!(row_of(&pane, "line 30"), row - 3);
    assert_eq!(pane.selected_text().as_deref(), Some("line 30"));
    Ok(())
}

#[test]
fn output_does_not_move_a_pane_that_is_scrolled_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let script = r#"i=0; while [ $i -lt 90 ]; do echo "late $i"; i=$((i+1)); done; printf second"#;
    let (mut session, mut pane) = pane(root.path(), script)?;
    pane.session.scroll(10);
    let view = pane.session.with_screen(Screen::contents);
    let row = row_of(&pane, "line 20");
    pane.selection = Some(((row, 0), (row, 6)));
    session.0.send(b"\r")?;
    until(&mut pane, "second");
    assert_eq!(pane.session.with_screen(Screen::contents), view);
    assert_eq!(pane.selected_text().as_deref(), Some("line 20"));
    Ok(())
}

#[test]
fn a_program_copies_only_while_its_pane_is_shown() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let script =
        r"printf '\033]52;c;c2Vlbg==\007second'; read -r _; printf '\033]52;c;aGlkZGVu\007third'";
    let (mut session, mut pane) = pane(root.path(), script)?;
    let ctx = egui::Context::default();
    let prefs = theme::TerminalPrefs {
        osc52: true,
        ..Default::default()
    };
    theme::set_terminal_prefs(&ctx, prefs);
    let frame = |mut pane: Option<&mut Terminal>| {
        let output = ctx.run(Default::default(), |ctx| {
            if let Some(pane) = &mut pane {
                pane.copy_for_program(ctx);
            }
        });
        let commands = output.platform_output.commands.into_iter();
        let copied = commands.filter_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text),
            _ => None,
        });
        copied.collect::<Vec<_>>()
    };
    assert!(frame(Some(&mut pane)).is_empty());
    session.0.send(b"\r")?;
    until(&mut pane, "second");
    assert_eq!(frame(Some(&mut pane)), ["seen"]);
    // Another tab is in front for a while.
    session.0.send(b"\r")?;
    until(&mut pane, "third");
    assert!(frame(None).is_empty());
    assert!(frame(Some(&mut pane)).is_empty());
    assert!(frame(Some(&mut pane)).is_empty());
    Ok(())
}

#[test]
fn a_selection_below_the_part_that_scrolls_stays_on_its_text() -> io::Result<()> {
    // The first four rows scroll by three, and what is below them stands still.
    let script = r"printf '\033[1;4r\033[4;1H\n\n\n\033[r\033[20;1Hsecond'";
    // The second selection is in both: its text is nowhere any more.
    for (top, kept) in [(None, Some("line 30")), (Some(0), None)] {
        let root = tempfile::tempdir()?;
        let (mut session, mut pane) = pane(root.path(), script)?;
        let row = row_of(&pane, "line 30");
        pane.selection = Some(((top.unwrap_or(row), 0), (row, 6)));
        session.0.send(b"\r")?;
        until(&mut pane, "second");
        assert_eq!(row_of(&pane, "line 30"), row);
        assert_eq!(pane.selected_text().as_deref(), kept);
    }
    Ok(())
}
