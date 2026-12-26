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

/// Selects from the start of a row on the screen to the seventh column of another.
fn select(pane: &mut Terminal, from: u16, to: u16) {
    let line = |row: u16| pane.view_top() + usize::from(row);
    pane.selection = Some(((line(from), 0), (line(to), 6)));
}

#[test]
fn a_selection_moves_up_with_its_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut session, mut pane) = pane(root.path(), r"printf '\nsome\nmore\nsecond'")?;
    let row = row_of(&pane, "line 30");
    select(&mut pane, row, row);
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
    select(&mut pane, row, row);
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
        select(&mut pane, top.unwrap_or(row), row);
        session.0.send(b"\r")?;
        until(&mut pane, "second");
        assert_eq!(row_of(&pane, "line 30"), row);
        assert_eq!(pane.selected_text().as_deref(), kept);
    }
    Ok(())
}

#[test]
fn a_long_copy_reaches_the_clipboard_whole_and_a_too_large_one_only_a_notice() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let copy = |size: usize, then: &str| {
        format!(r"printf '\033]52;cp;'; head -c {size} /dev/zero | tr '\0' Q; printf '\007{then}'")
    };
    let script = [copy(300_000, "second"), copy(1_200_000, "third")].join("; read -r _; ");
    let (mut session, mut pane) = pane(root.path(), &script)?;
    let ctx = egui::Context::default();
    let prefs = theme::TerminalPrefs {
        osc52: true,
        ..Default::default()
    };
    theme::set_terminal_prefs(&ctx, prefs);
    let frame = |pane: &mut Terminal| {
        let output = ctx.run(Default::default(), |ctx| pane.copy_for_program(ctx));
        output.platform_output.commands
    };
    assert!(frame(&mut pane).is_empty());
    session.0.send(b"\r")?;
    until(&mut pane, "second");
    // QQQQ is A and two control characters.
    let text = "A\u{4}\u{10}".repeat(75_000);
    assert!(frame(&mut pane) == [egui::OutputCommand::CopyText(text)]);
    assert!(!crate::toast::showing(&ctx, "osc52-too-large"));
    session.0.send(b"\r")?;
    until(&mut pane, "third");
    assert!(frame(&mut pane).is_empty());
    assert!(crate::toast::showing(&ctx, "osc52-too-large"));
    Ok(())
}

#[test]
fn a_selection_stays_when_its_text_scrolls_out_of_sight() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let script = r#"i=0; while [ $i -lt 90 ]; do echo "late $i"; i=$((i+1)); done; printf second"#;
    let (mut session, mut pane) = pane(root.path(), script)?;
    let (from, to) = (row_of(&pane, "line 25"), row_of(&pane, "line 27"));
    select(&mut pane, from, to);
    session.0.send(b"\r")?;
    until(&mut pane, "second");
    assert_eq!(pane.visible_selection(), None);
    assert_eq!(
        pane.selected_text().as_deref(),
        Some("line 25\nline 26\nline 27")
    );
    Ok(())
}

#[test]
fn a_drag_past_the_edge_scrolls_and_goes_on_selecting() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_session, pane) = pane(root.path(), "true")?;
    let id = pane.input_id();
    let mut h = egui_kittest::Harness::builder()
        .with_size(egui::vec2(820., 240.))
        .build_ui_state(
            |ui, pane: &mut Terminal| {
                let _ = pane.show(ui);
            },
            pane,
        );
    wait(|| {
        h.step();
        let (rows, _) = h.state().session.with_screen(Screen::size);
        rows.get() < 20
    });
    let area = h.ctx.read_response(id).unwrap().rect.shrink(4.0);
    let font = theme::terminal_font(&h.ctx);
    let line_height = theme::terminal_prefs(&h.ctx).line_height.max(0.8);
    let cell = h
        .ctx
        .fonts(|f| egui::vec2(f.glyph_width(&font, 'M'), f.row_height(&font) * line_height));
    let at = |pane: &Terminal, text: &str, col: f32| {
        area.min + egui::vec2(col + 0.5, f32::from(row_of(pane, text)) + 0.5) * cell
    };
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };

    let start = at(h.state(), "line 38", 6.);
    let above = egui::pos2(area.left() + 40., area.top() - 30.);
    h.input_mut().events.push(Event::PointerMoved(start));
    h.step();
    h.input_mut().events.push(button(start, true));
    h.step();
    h.input_mut().events.push(Event::PointerMoved(above));
    let top = |pane: &Terminal| {
        pane.session
            .with_screen(|s| s.scrollback() == s.scrollback_len())
    };
    for _ in 0..60 {
        h.step();
    }
    assert!(top(h.state()));
    let whole: Vec<_> = (0..=38).map(|n| format!("line {n}")).collect();
    assert_eq!(h.state().selected_text(), Some(whole.join("\n")));
    // Back over the text, the drag ends where the pointer is.
    let end = at(h.state(), "line 3", 0.);
    h.input_mut().events.push(Event::PointerMoved(end));
    h.step();
    h.input_mut().events.push(button(end, false));
    h.step();
    let selected = Some(whole[3..].join("\n"));
    assert_eq!(h.state().selected_text(), selected);
    // Scrolling to look at the rest keeps it.
    for (direction, seen) in [(-1., None), (1., Some((3, 0)))] {
        for _ in 0..20 {
            h.input_mut().events.push(Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., direction * 80.),
                modifiers: Modifiers::NONE,
            });
            h.step();
        }
        assert_eq!(h.state().selected_text(), selected);
        if let Some(seen) = seen {
            assert_eq!(h.state().visible_selection().unwrap().0, seen);
        }
    }
    h.state_mut().select_all();
    let all = h.state().selected_text().unwrap();
    assert!(all.starts_with("line 0\nline 1\n") && all.ends_with("line 39\nfirst"));
    Ok(())
}

#[test]
fn only_a_line_for_the_agent_s_prompt_becomes_the_title() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let agent = root.path().join("codex");
    #[cfg(not(target_os = "linux"))]
    std::os::unix::fs::symlink("/bin/sh", &agent)?;
    // Nobody can read this one, so Linux does not show what it has open, as with a hardened agent.
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::copy("/bin/sh", &agent)?;
        std::fs::set_permissions(&agent, PermissionsExt::from_mode(0o111))?;
    }
    let setup = "printf ' answer'; read -r _
        stty -echo; printf ' passphrase'; read -r _
        stty -icanon; printf ' menu'; read -r _
        stty sane";
    // Signs in, then runs a program that has the terminal for itself.
    let runs = "printf ' code'; read -r _
        stty -echo; printf ' password'; read -r _
        set -m
        /bin/sh -c 'stty -icanon; printf \" program\"; read -r _'
        stty -icanon -echo; printf ' prompt'; read -r _
        read -r _";
    let argv = [agent.as_os_str(), "-c".as_ref(), runs.as_ref()].map(Into::into);
    let argv = crate::after_setup(setup, argv.into());
    let session = Stop(store.start(root.path(), &argv, &std::env::current_exe()?)?);
    let mut pane = Terminal::attach(store.open(session.0.id())?)?;
    pane.started_with(&argv);
    pane.title = "codex".into();
    let kept = |pane: &Terminal| (pane.label().to_owned(), pane.typed.line.clone());
    let nothing = ("codex".to_owned(), String::new());
    for asked in [
        "answer",
        "passphrase",
        "menu",
        "code",
        "password",
        "program",
    ] {
        wait(|| shows(&session.0, asked));
        for key in "correct horse battery".bytes() {
            pane.send_input(&[key])?;
            assert_eq!(kept(&pane), nothing, "{asked}");
        }
        pane.send_input(b"\r")?;
        assert_eq!(kept(&pane), nothing, "{asked}");
    }
    wait(|| shows(&session.0, " prompt"));
    // Fewer keys than the 32 inputs that can wait for a session.
    for key in "Fix the login. Then test\r".bytes() {
        pane.send_input(&[key])?;
    }
    assert_eq!(kept(&pane), ("Fix the login".into(), String::new()));
    Ok(())
}
