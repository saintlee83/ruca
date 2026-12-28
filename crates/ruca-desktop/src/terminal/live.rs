//! Real sessions, whose program goes on when the test types a line.
use super::*;
use ruca_sessions::{Session, Store};

struct Stop(Session);
impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.0.stop();
    }
}

#[track_caller]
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

/// A pane in a window, what was opened in it last, and whether its tab is in front.
struct Window {
    pane: Terminal,
    opened: Option<(Link, LinkClick)>,
    shown: bool,
}

/// Every step takes longer than two clicks of a double click are apart.
fn window(pane: Terminal) -> egui_kittest::Harness<'static, Window> {
    let mut h = egui_kittest::Harness::builder()
        .with_size(egui::vec2(820., 240.))
        .with_step_dt(0.5)
        .build_ui_state(
            |ui, window: &mut Window| {
                if window.shown {
                    let (opened, _) = window.pane.show(ui);
                    window.opened = opened.or(window.opened.take());
                }
                window.pane.follow_view(ui.ctx());
            },
            Window {
                pane,
                opened: None,
                shown: true,
            },
        );
    wait(|| {
        h.step();
        let (rows, _) = h.state().pane.session.with_screen(Screen::size);
        rows.get() < 20
    });
    h
}

/// Clicks a cell of the row that reads `text`.
fn click(
    h: &mut egui_kittest::Harness<'_, Window>,
    text: &str,
    col: f32,
    modifiers: Modifiers,
    times: usize,
) {
    let font = theme::terminal_font(&h.ctx);
    let line_height = theme::terminal_prefs(&h.ctx).line_height.max(0.8);
    let cell = h
        .ctx
        .fonts(|f| egui::vec2(f.glyph_width(&font, 'M'), f.row_height(&font) * line_height));
    let pane = &h.state().pane;
    let area = h
        .ctx
        .read_response(pane.input_id())
        .unwrap()
        .rect
        .shrink(4.0);
    let pos = area.min + egui::vec2(col + 0.5, f32::from(row_of(pane, text)) + 0.5) * cell;
    let input = h.input_mut();
    input.modifiers = modifiers;
    input.events.push(Event::PointerMoved(pos));
    for pressed in [true, false].repeat(times) {
        input.events.push(Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        });
    }
    h.step();
    h.input_mut().modifiers = Modifiers::NONE;
    h.step();
}

fn press_enter(h: &mut egui_kittest::Harness<'_, Window>, modifiers: Modifiers) {
    h.input_mut().modifiers = modifiers;
    h.input_mut().events.push(Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    });
    h.step();
    h.input_mut().modifiers = Modifiers::NONE;
}

#[test]
fn a_click_with_shift_selects_from_the_click_before() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_session, pane) = pane(root.path(), "true")?;
    let mut h = window(pane);
    let selected = |h: &egui_kittest::Harness<'_, Window>| h.state().pane.selected_text();
    click(&mut h, "line 36", 2., Modifiers::NONE, 1);
    assert_eq!(selected(&h), None);
    click(&mut h, "line 38", 3., Modifiers::SHIFT, 1);
    assert_eq!(selected(&h).as_deref(), Some("ne 36\nline 37\nline"));
    // The start stays where it is, also for an end before it.
    click(&mut h, "line 35", 5., Modifiers::SHIFT, 1);
    assert_eq!(selected(&h).as_deref(), Some("35\nlin"));
    // And moves up with its text.
    let session = &mut h.state_mut().pane.session;
    session.feed_find_fixture("\r\nmore\r\nmore");
    click(&mut h, "line 37", 3., Modifiers::SHIFT, 1);
    assert_eq!(selected(&h).as_deref(), Some("ne 36\nline"));
    // All of a word, on either side of it.
    click(&mut h, "line 37", 6., Modifiers::NONE, 2);
    assert_eq!(selected(&h).as_deref(), Some("37"));
    click(&mut h, "line 38", 3., Modifiers::SHIFT, 1);
    assert_eq!(selected(&h).as_deref(), Some("37\nline"));
    click(&mut h, "line 36", 5., Modifiers::SHIFT, 1);
    assert_eq!(selected(&h).as_deref(), Some("36\nline 37"));
    // Shift+Enter is no click, and leaves alone what was copied elsewhere since.
    let prefs = theme::TerminalPrefs {
        copy_on_select: true,
        ..Default::default()
    };
    theme::set_terminal_prefs(&h.ctx, prefs);
    press_enter(&mut h, Modifiers::SHIFT);
    let mut commands = h.output().platform_output.commands.iter();
    assert!(!commands.any(|command| matches!(command, egui::OutputCommand::CopyText(_))));

    // A program with the mouse gets the plain clicks, and Shift keeps the others here.
    let session = &mut h.state_mut().pane.session;
    session.feed_find_fixture("\x1b[?1000h\x1b[?1006h");
    click(&mut h, "line 36", 0., Modifiers::NONE, 1);
    for (text, col, expected) in [
        ("line 37", 0., None),
        ("line 38", 3., Some("line 37\nline")),
    ] {
        click(&mut h, text, col, Modifiers::SHIFT, 1);
        assert_eq!(selected(&h).as_deref(), expected);
    }
    click(&mut h, "line 36", 0., Modifiers::SHIFT, 2);
    assert_eq!(selected(&h).as_deref(), Some("line"));

    // What is typed ends the selection and its start.
    h.input_mut().events.push(Event::Text("x".into()));
    h.step();
    click(&mut h, "line 38", 3., Modifiers::SHIFT, 1);
    assert_eq!(selected(&h), None);
    // So does clearing the pane.
    h.state_mut().pane.clear();
    click(&mut h, "more", 2., Modifiers::SHIFT, 1);
    assert_eq!(selected(&h), None);
    Ok(())
}

#[test]
fn a_link_of_a_program_tells_its_target_and_opens_only_an_address() -> io::Result<()> {
    use egui_kittest::kittest::Queryable;
    let root = tempfile::tempdir()?;
    let (_session, pane) = pane(root.path(), "true")?;
    let mut h = window(pane);
    let link = |uri: &str, text: &str| format!("\r\n\x1b]8;;{uri}\x1b\\{text}\x1b]8;;\x1b\\");
    let printed = link("https://real.example/x", "https://bank.example")
        + &link("javascript:alert(1)", "https://good.example")
        + "\r\nhttps://plain.example";
    h.state_mut().pane.session.feed_find_fixture(&printed);
    for (choice, modifiers, click_with) in [
        ("open", Modifiers::NONE, LinkClick::Open),
        ("", Modifiers::COMMAND, LinkClick::Open),
        (
            "",
            Modifiers::COMMAND | Modifiers::SHIFT,
            LinkClick::Elsewhere,
        ),
    ] {
        let prefs = theme::TerminalPrefs {
            plain_click: choice.into(),
            ..Default::default()
        };
        theme::set_terminal_prefs(&h.ctx, prefs);
        for (text, target) in [
            ("https://bank.example", Some("https://real.example/x")),
            ("https://good.example", None),
            ("https://plain.example", Some("https://plain.example")),
        ] {
            click(&mut h, text, 3., modifiers, 1);
            let opened = h.state_mut().opened.take();
            let expected = target.map(|target| (Link::Url(target.into()), click_with));
            assert!(opened == expected, "{text} {choice}");
            let told = h.query_by_value("https://real.example/x").is_some();
            assert_eq!(told, text == "https://bank.example", "{text}");
        }
    }
    // Shift selects here, and does not open.
    let prefs = theme::TerminalPrefs {
        plain_click: "open".into(),
        ..Default::default()
    };
    theme::set_terminal_prefs(&h.ctx, prefs);
    click(&mut h, "https://bank.example", 3., Modifiers::SHIFT, 1);
    assert!(h.state().opened.is_none());
    // Nor does a key, while the pointer rests there.
    press_enter(&mut h, Modifiers::NONE);
    assert!(h.state().opened.is_none());
    Ok(())
}

#[test]
fn a_program_follows_the_focus_of_its_pane_and_the_theme() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let script = r"stty raw -echo min 1 time 0
printf '\033[?1004h\033[?2031hsecond'; dd bs=1 count=30 of=told 2>/dev/null";
    let (mut session, mut pane) = pane(root.path(), script)?;
    pane.grab_focus();
    let mut h = window(pane);
    let paint = |ctx: &egui::Context, light: bool| {
        let mut palette = crate::terminal_themes::BUILT_IN[0].palette();
        (palette.foreground, palette.background) = (0xeeeeee, 0x111111);
        if light {
            std::mem::swap(&mut palette.foreground, &mut palette.background);
        }
        let prefs = theme::TerminalPrefs {
            palette: Some(palette),
            ..Default::default()
        };
        theme::set_terminal_prefs(ctx, prefs);
    };
    paint(&h.ctx, false);
    h.step();
    h.step();
    session.0.send(b"\r")?;
    let mut expected = String::new();
    let mut hears = |h: Option<&mut egui_kittest::Harness<'_, Window>>, news: &str| {
        expected += news;
        let mut h = h;
        wait(|| {
            if let Some(h) = &mut h {
                h.step();
            }
            std::fs::read(root.path().join("told")).is_ok_and(|told| told == expected.as_bytes())
        });
    };
    hears(Some(&mut h), "\x1b[I");
    // Another window comes to the front, and goes.
    h.input_mut().focused = false;
    hears(Some(&mut h), "\x1b[O");
    h.input_mut().focused = true;
    hears(Some(&mut h), "\x1b[I");
    paint(&h.ctx, true);
    hears(Some(&mut h), "\x1b[?997;2n");
    // Another tab does.
    h.state_mut().shown = false;
    hears(Some(&mut h), "\x1b[O");
    h.state_mut().shown = true;
    h.state_mut().pane.grab_focus();
    hears(Some(&mut h), "\x1b[I");
    // Ruca quits, and the program goes on.
    drop(h);
    hears(None, "\x1b[O");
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
        // Not by this process: what another test starts meanwhile would hold the file open for
        // writing.
        let copied = std::process::Command::new("cp")
            .arg("/bin/sh")
            .arg(&agent)
            .status();
        assert!(copied?.success());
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

#[test]
fn comments_are_sent_once_and_chosen_again_when_the_setup_before_their_agent_fails()
-> io::Result<()> {
    use crate::pulls::{chosen, taken};
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let ctx = egui::Context::default();
    let start = |setup: &str, agent: &[&str]| -> io::Result<(Stop, Terminal)> {
        let argv = agent.iter().map(Into::into).collect();
        let setup = format!("printf waiting; read -r _; {setup}");
        let argv = crate::after_setup(&setup, argv);
        let session = Stop(store.start(root.path(), &argv, &std::env::current_exe()?)?);
        let mut pane = Terminal::attach(store.open(session.0.id())?)?;
        pane.started_with(&argv);
        pane.quotes(taken(&ctx));
        // Nobody can send them a second time while the script runs.
        assert_eq!(chosen(&ctx), 0);
        until(&mut pane, "waiting");
        assert_eq!(chosen(&ctx), 0);
        Ok((session, pane))
    };
    // An agent that says nothing of itself, and ends at once.
    let agent = ["/bin/sh", "-c", "read -r _"];
    let missing = root.path().join("missing");
    // The program in a script can frame its pastes, too.
    let broken = "printf '\\033[?2004hbroken'; exit 3";
    for (setup, agent, left) in [
        ("printf made", &agent[..], 0),
        (broken, &agent, 1),
        ("printf made", &[missing.to_str().unwrap()], 1),
    ] {
        let (_session, mut pane) = start(setup, agent)?;
        pane.send_input(b"\r")?;
        if left == 0 {
            wait(|| {
                pane.poll();
                pane.quoted.is_none()
            });
            pane.send_input(b"\r")?;
        }
        wait(|| {
            pane.poll();
            pane.ended
        });
        drop(pane);
        assert_eq!(chosen(&ctx), left, "{setup} {agent:?}");
    }
    // One that is closed while the script runs.
    let (_session, pane) = start("printf made", &agent)?;
    drop(pane);
    assert_eq!(chosen(&ctx), 1);
    Ok(())
}

#[test]
fn notes_go_to_an_agent_and_never_to_the_shell_that_is_left() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    // Framed pastes stay on, as an agent leaves them that was killed.
    let (store, session) = start(
        root.path(),
        r#"stty -echo; printf '\033[?2004hleft'; read -r a; printf " ran<$a>"
/bin/sh -c 'printf " agent"; read -r a; printf " took<${a#??????}>"; read -r _'
exec cat"#,
    )?;
    wait(|| shows(&session.0, "left"));
    let mut pane = Terminal::attach(store.open(session.0.id())?)?;
    pane.title = "Shell".into();
    until(&mut pane, "left");
    assert!(pane.paste_notes("one\ntwo\n", vec![]).is_err());
    pane.send_input(b"\r")?;
    until(&mut pane, "ran<> agent");
    pane.paste_notes("one\ntwo\n", vec![]).unwrap();
    until(&mut pane, "took<one>");
    // The shell can become another program, as with `exec tmux`, which starts nothing itself.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let own = || ruca_sessions::resources::own_program(&session.0);
        wait(|| own().is_some_and(|path| !super::is_shell(&path)));
        pane.paste_notes("three\n", vec![]).unwrap();
    }
    // Notes that did not get there are not taken for sent.
    session.0.stop()?;
    session
        .0
        .wait_stopped(Instant::now() + Duration::from_secs(60))?;
    let lost = pane.paste_notes("four\n", vec![]).unwrap_err();
    assert!(lost.contains("still here"), "{lost}");
    Ok(())
}

/// A pane of `width` by 300 in a window of its own, and what was opened from it.
fn drawn(
    pane: Terminal,
    here: &Path,
    others: Vec<std::path::PathBuf>,
    width: f32,
) -> egui_kittest::Harness<'static, (Terminal, Vec<(Link, LinkClick)>)> {
    let here = here.to_owned();
    let mut h = egui_kittest::Harness::builder()
        .with_size(egui::vec2(width, 300.))
        .build_ui_state(
            move |ui, (pane, opened): &mut (Terminal, Vec<_>)| {
                opened.extend(pane.show_in(ui, Some(&here), &others).0);
            },
            (pane, vec![]),
        );
    crate::configure_style(&h.ctx);
    h.run_steps(3);
    h
}

#[test]
fn a_path_opens_once_it_was_told_where_it_leads() -> io::Result<()> {
    use egui_kittest::kittest::Queryable;
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (here, there) = (root.join("here"), root.join("there"));
    let long = format!("{}/thing.rs", "한글-long-name-".repeat(6));
    for path in [here.join("sub").join(&long), there.join("docs/x")] {
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(path, "one\ntwo\n")?;
    }
    session_title::TEST_HOME.set(Some(root.clone()));
    let script = format!("printf 'at sub/{long}:2:3 now\\n~/there/docs first'; read -r _");
    let (store, session) = start(&here, &script)?;
    wait(|| shows(&session.0, "first"));
    let pane = Terminal::attach(store.open(session.0.id())?)?;
    let input = pane.input_id();
    let mut h = drawn(pane, &here, vec![there.clone()], 500.);
    let font = theme::terminal_font(&h.ctx);
    let tall = theme::terminal_prefs(&h.ctx).line_height.max(0.8);
    let cell = h
        .ctx
        .fonts(|f| egui::vec2(f.glyph_width(&font, 'M'), f.row_height(&font) * tall));
    // Where a text begins that is in one row, and in which row.
    let place = |h: &egui_kittest::Harness<'_, (Terminal, Vec<_>)>, text: &str| {
        let session = &h.state().0.session;
        let found = session.with_screen(|s| {
            let (rows, cols) = s.size();
            (0..rows.get()).find_map(|row| {
                let line = cells::Line::read(s, row, cols.get());
                Some((row, line.occurrences(text).first()?.start))
            })
        });
        let (row, column) = found.unwrap();
        let rect = h.ctx.read_response(input).unwrap().rect;
        let at = egui::vec2(column as f32 + 0.5, f32::from(row) + 0.5) * cell;
        (row, rect.min + egui::Vec2::splat(4.) + at)
    };
    let held = Modifiers::COMMAND;
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: held,
    };
    let opened = |h: &mut egui_kittest::Harness<'_, (Terminal, Vec<_>)>| {
        std::mem::take(&mut h.state_mut().1)
            .into_iter()
            .map(|(link, _)| link)
            .collect::<Vec<_>>()
    };

    // The end of the long path is in a row of its own.
    let (row, end) = place(&h, "thing.rs:2:3");
    assert!(row > place(&h, "at sub").0, "it was not broken into rows");
    let file = Link::File(Source {
        path: Path::new("sub").join(&long),
        position: SourcePosition::from_one_based(2, Some(3)),
    });
    let told = format!("sub/{long}:2");
    // A click as fast as can be, before anything was told, opens nothing.
    h.input_mut().modifiers = held;
    let quick = [
        Event::PointerMoved(end),
        button(end, true),
        button(end, false),
    ];
    h.input_mut().events.extend(quick);
    h.step();
    assert!(h.query_by_label(&told).is_none());
    assert!(opened(&mut h).is_empty());
    let lines = |h: &egui_kittest::Harness<'_, (Terminal, Vec<_>)>| {
        let shapes = h.output().shapes.iter();
        let lines = shapes.filter_map(|shape| match &shape.shape {
            egui::Shape::LineSegment { points, .. } if points[0].y == points[1].y => {
                Some(points[0].y)
            }
            _ => None,
        });
        lines.collect::<Vec<_>>()
    };
    let before = lines(&h).len();
    wait(|| {
        h.step();
        h.query_by_label(&told).is_some()
    });
    assert!(
        lines(&h).len() >= before + 2,
        "a line under each of its rows"
    );
    // A new tooltip covers the pane for the one frame that finds its size, and then holds still.
    h.run_steps(2);
    for _ in 0..5 {
        h.step();
        h.get_by_label(&told);
    }
    h.input_mut()
        .events
        .extend([button(end, true), button(end, false)]);
    h.step();
    assert_eq!(opened(&mut h), [file]);

    let (_, docs) = place(&h, "there/docs");
    h.input_mut().events.push(Event::PointerMoved(docs));
    wait(|| {
        h.step();
        h.query_by_label("Shows this folder in the workspace there")
            .is_some()
    });
    h.get_by_label(there.join("docs").to_str().unwrap());
    // Without the key it is text.
    h.input_mut().modifiers = Modifiers::NONE;
    h.run_steps(2);
    assert!(
        h.query_by_label("Shows this folder in the workspace there")
            .is_none()
    );
    h.input_mut().events.extend([
        Event::PointerButton {
            pos: docs,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        },
        Event::PointerButton {
            pos: docs,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        },
    ]);
    h.step();
    assert!(opened(&mut h).is_empty());
    session_title::TEST_HOME.set(None);
    Ok(())
}

#[test]
fn the_margin_beside_the_last_column_is_not_the_start_of_the_next_row() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let script = "printf 'https://example.org/%0200d\\nend' 0; read -r _";
    let (store, session) = start(temp.path(), script)?;
    wait(|| shows(&session.0, "end"));
    let pane = Terminal::attach(store.open(session.0.id())?)?;
    let input = pane.input_id();
    let mut h = drawn(pane, temp.path(), vec![], 500.);
    let font = theme::terminal_font(&h.ctx);
    let tall = theme::terminal_prefs(&h.ctx).line_height.max(0.8);
    let cell = h
        .ctx
        .fonts(|f| egui::vec2(f.glyph_width(&font, 'M'), f.row_height(&font) * tall));
    // Room for half a column more than there are.
    let around = 500. - h.ctx.read_response(input).unwrap().rect.width();
    h.set_size(egui::vec2(around + 8. + 40.5 * cell.x, 300.));
    wait(|| {
        h.step();
        let size = h.state().0.session.with_screen(|s| s.size().1.get());
        size == 40
    });
    h.input_mut().modifiers = Modifiers::COMMAND;
    for (column, links) in [(39.5, 1), (40.25, 0)] {
        let corner = h.ctx.read_response(input).unwrap().rect.min + egui::Vec2::splat(4.);
        let at = corner + egui::vec2(column, 0.5) * cell;
        h.input_mut().events.push(Event::PointerMoved(at));
        h.step();
        for pressed in [true, false] {
            h.input_mut().events.push(Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::COMMAND,
            });
        }
        h.step();
        let opened = std::mem::take(&mut h.state_mut().1);
        assert_eq!(opened.len(), links, "{column}");
    }
    Ok(())
}

#[test]
fn a_picture_shows_in_its_pane_and_is_left_out_of_what_is_copied() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let script = r##"printf '\nabove\n\033P0;1q"1;1;60;12#1;2;100;0;0#1!60~-!60~\033\\\nsecond'"##;
    let (mut session, pane) = pane(root.path(), script)?;
    let mut h = window(pane);
    // The program prints it only when its owner knows the size of a cell.
    let store = Store::at(&root.path().join("profile"))?;
    let id = session.0.id();
    wait(|| {
        h.step();
        let folder = root.path().join(format!("profile/sessions/{id}"));
        let db = rusqlite::Connection::open(folder.join("session.sqlite3")).unwrap();
        let read = |row: &rusqlite::Row| row.get::<_, Option<String>>(0);
        db.query_row("SELECT picture_cell FROM session", [], read)
            .is_ok_and(|cell| cell.is_some())
    });
    session.0.send(b"\r")?;
    let textured = |h: &egui_kittest::Harness<'_, Window>| {
        let shapes = h.output().shapes.iter();
        let drawn = shapes.filter_map(|shape| match &shape.shape {
            egui::Shape::Mesh(mesh) if mesh.texture_id != egui::TextureId::default() => {
                Some(mesh.calc_bounds())
            }
            _ => None,
        });
        drawn.collect::<Vec<_>>()
    };
    wait(|| {
        h.step();
        !textured(&h).is_empty()
    });
    let pane = &mut h.state_mut().pane;
    until(pane, "second");
    let above = row_of(pane, "above");
    select(pane, above, above + 3);
    let below = row_of(pane, "second") - above;
    assert!(pane.selected_text().unwrap().starts_with("above\n"));
    h.step();
    let area = h.ctx.read_response(h.state().pane.input_id()).unwrap().rect;
    let cell = pictures::cell(&h.ctx);
    let drawn = textured(&h);
    let top = area.top() + 4.0 + f32::from(above + 1) * cell.y;
    let expected = Rect::from_min_size(egui::pos2(area.left() + 4.0, top), egui::vec2(60., 12.));
    assert!(
        drawn[0].min.distance(expected.min) < 0.1,
        "{drawn:?} {expected:?}"
    );
    assert!(
        drawn[0].max.distance(expected.max) < 0.1,
        "{drawn:?} {expected:?}"
    );
    assert_eq!(f32::from(below), 1.0 + (12.0 / cell.y).ceil());

    // A window that attaches later shows it too.
    let attached = Terminal::attach(store.open(id)?)?;
    let strips = |pane: &Terminal| pane.session.with_screen(|s| s.pictures(false).count());
    assert_eq!(strips(&attached), strips(&h.state().pane));
    assert!(strips(&attached) > 0);
    Ok(())
}
