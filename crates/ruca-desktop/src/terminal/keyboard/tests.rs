use super::*;

const NONE: Modifiers = Modifiers::NONE;
const CTRL: Modifiers = Modifiers::CTRL;
const ALT: Modifiers = Modifiers::ALT;
const SHIFT: Modifiers = Modifiers::SHIFT;

fn mode(flags: u8) -> Mode {
    Mode {
        flags,
        application_cursor: false,
        option_as_alt: true,
    }
}

fn stroke(key: Key, modifiers: Modifiers, event_type: u8) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        modifiers,
        pressed: event_type != 3,
        repeat: event_type == 2,
    }
}

fn press(key: Key, modifiers: Modifiers, flags: u8) -> Vec<u8> {
    Keyboard::default().key(
        stroke(key, modifiers, 1),
        &mut std::iter::empty().peekable(),
        mode(flags),
    )
}

#[test]
fn disambiguation_uses_canonical_codes_for_modifiers_and_shell_recovery_keys() {
    for (key, mods, expected) in [
        (Key::Escape, NONE, "\x1b[27u"),
        (Key::Enter, NONE, "\r"),
        (Key::Tab, NONE, "\t"),
        (Key::Backspace, NONE, "\x7f"),
        (Key::Enter, SHIFT, "\x1b[13;2u"),
        (Key::Enter, ALT, "\x1b[13;3u"),
        (Key::Tab, SHIFT, "\x1b[9;2u"),
        (Key::Backspace, CTRL, "\x1b[127;5u"),
        (Key::I, CTRL, "\x1b[105;5u"),
        (Key::M, CTRL, "\x1b[109;5u"),
        (Key::Num0, CTRL, "\x1b[48;5u"),
        (Key::Space, CTRL, "\x1b[32;5u"),
        (Key::Slash, CTRL, "\x1b[47;5u"),
        (Key::Minus, ALT, "\x1b[45;3u"),
        (Key::Quote, CTRL, "\x1b[39;5u"),
        (Key::Period, CTRL | SHIFT, "\x1b[46;6u"),
        (Key::B, ALT | SHIFT, "\x1b[98;4u"),
        (Key::Backslash, CTRL | ALT, "\x1b[92;7u"),
    ] {
        assert_eq!(
            press(key, mods, Flags::DISAMBIGUATE),
            expected.as_bytes(),
            "{key:?} {mods:?}"
        );
    }
    assert_eq!(press(Key::Enter, NONE, Flags::ALL_KEYS), b"\x1b[13u");
    assert_eq!(press(Key::Tab, NONE, Flags::ALL_KEYS), b"\x1b[9u");
    assert_eq!(press(Key::Backspace, NONE, Flags::ALL_KEYS), b"\x1b[127u");
}

#[test]
fn navigation_and_function_keys_use_letter_tilde_or_unicode_forms() {
    for (key, mods, expected) in [
        (Key::ArrowUp, NONE, "\x1b[A"),
        (Key::ArrowDown, SHIFT, "\x1b[1;2B"),
        (Key::ArrowRight, CTRL | ALT, "\x1b[1;7C"),
        (Key::ArrowLeft, CTRL | SHIFT, "\x1b[1;6D"),
        (Key::Home, NONE, "\x1b[H"),
        (Key::End, ALT, "\x1b[1;3F"),
        (Key::Insert, SHIFT, "\x1b[2;2~"),
        (Key::Delete, CTRL, "\x1b[3;5~"),
        (Key::PageUp, NONE, "\x1b[5~"),
        (Key::PageDown, ALT, "\x1b[6;3~"),
        (Key::F1, NONE, "\x1b[P"),
        (Key::F2, ALT, "\x1b[1;3Q"),
        (Key::F3, CTRL, "\x1b[13;5~"),
        (Key::F4, NONE, "\x1b[S"),
        (Key::F7, ALT | CTRL | SHIFT, "\x1b[18;8~"),
        (Key::F12, CTRL, "\x1b[24;5~"),
        (Key::F13, NONE, "\x1b[57376u"),
        (Key::F35, SHIFT, "\x1b[57398;2u"),
    ] {
        assert_eq!(
            press(key, mods, Flags::DISAMBIGUATE),
            expected.as_bytes(),
            "{key:?}"
        );
    }
}

#[test]
fn editing_keys_keep_their_modifiers_without_the_kitty_protocol() {
    let mac = Modifiers::MAC_CMD;
    for (key, modifiers, expected) in [
        (Key::Backspace, NONE, "\x7f"),
        (Key::Backspace, SHIFT, "\x7f"),
        (Key::Backspace, ALT, "\x1b\x7f"),
        (Key::Backspace, CTRL, "\x17"),
        (Key::Enter, ALT, "\x1b\r"),
        (Key::Enter, NONE, "\r"),
        (Key::Escape, ALT, "\x1b\x1b"),
        (Key::Delete, NONE, "\x1b[3~"),
        (Key::Delete, CTRL, "\x1b[3;5~"),
        (Key::PageUp, CTRL, "\x1b[5;5~"),
        (Key::PageUp, SHIFT, "\x1b[5~"),
        (Key::Tab, SHIFT, "\x1b[Z"),
        (Key::F1, NONE, "\x1bOP"),
        (Key::F3, SHIFT, "\x1b[1;2R"),
        (Key::F5, CTRL | SHIFT, "\x1b[15;6~"),
        (Key::ArrowLeft, SHIFT, "\x1b[1;2D"),
        (Key::ArrowUp, ALT, "\x1b[1;3A"),
        (Key::Backspace, mac, "\x15"),
        (Key::Delete, mac, "\x0b"),
        (Key::ArrowLeft, mac, "\x01"),
        (Key::ArrowRight, mac, "\x05"),
        (Key::ArrowLeft, mac | ALT, ""),
        (Key::K, mac, ""),
    ] {
        assert_eq!(
            press(key, modifiers, 0),
            expected.as_bytes(),
            "{key:?} {modifiers:?}"
        );
    }
    let word = |key, modifiers| press(key, modifiers, 0);
    if cfg!(windows) {
        assert_eq!(word(Key::ArrowLeft, ALT), b"\x1b[1;3D");
    } else {
        assert_eq!(word(Key::ArrowLeft, ALT), b"\x1bb");
        assert_eq!(word(Key::ArrowRight, ALT), b"\x1bf");
    }
    let expected: &[u8] = if cfg!(target_os = "linux") {
        b"\x1bb"
    } else {
        b"\x1b[1;5D"
    };
    assert_eq!(word(Key::ArrowLeft, CTRL), expected);
    assert_eq!(press(Key::ArrowLeft, mac, Flags::DISAMBIGUATE), b"\x1b[H");
}

#[test]
fn event_types_alone_distinguish_modified_presses_repeats_and_releases() {
    let mut keyboard = Keyboard::default();
    let no_text = &mut std::iter::empty().peekable();
    let events = mode(Flags::EVENT_TYPES);
    for (key, mods, prefix) in [
        (Key::A, CTRL, "97;5"),
        (Key::B, ALT, "98;3"),
        (Key::I, CTRL | SHIFT, "105;6"),
        (Key::Slash, CTRL | ALT, "47;7"),
    ] {
        for (kind, suffix) in [(1, "u"), (2, ":2u"), (3, ":3u")] {
            assert_eq!(
                keyboard.key(stroke(key, mods, kind), no_text, events),
                format!("\x1b[{prefix}{suffix}").as_bytes(),
                "{key:?} event {kind}"
            );
        }
    }
    // Text-producing keys still deliver only their UTF-8 text.
    for kind in [1, 2] {
        let mut following = std::iter::once(Event::Text("A".into())).peekable();
        assert_eq!(
            keyboard.key(stroke(Key::A, SHIFT, kind), &mut following, events),
            b"A"
        );
        assert!(following.next().is_none());
    }
    assert!(
        keyboard
            .key(stroke(Key::A, SHIFT, 3), no_text, events)
            .is_empty()
    );
    // Alternate reporting alone affects only keys that already use escape codes.
    assert_eq!(press(Key::A, CTRL, Flags::ALTERNATE_KEYS), [1]);
    assert_eq!(
        press(
            Key::A,
            CTRL | SHIFT,
            Flags::ALTERNATE_KEYS | Flags::EVENT_TYPES
        ),
        b"\x1b[97:65;6u"
    );
}

#[test]
fn event_types_are_sent_only_for_presses_this_pane_reported() {
    let mut keyboard = Keyboard::default();
    let no_text = &mut std::iter::empty().peekable();
    let mode = mode(Flags::DISAMBIGUATE | Flags::EVENT_TYPES);
    assert!(
        keyboard
            .key(stroke(Key::W, CTRL, 3), no_text, mode)
            .is_empty()
    );
    assert_eq!(
        keyboard.key(stroke(Key::ArrowLeft, NONE, 1), no_text, mode),
        b"\x1b[D"
    );
    assert_eq!(
        keyboard.key(stroke(Key::ArrowLeft, NONE, 2), no_text, mode),
        b"\x1b[1;1:2D"
    );
    assert_eq!(
        keyboard.key(stroke(Key::ArrowLeft, NONE, 3), no_text, mode),
        b"\x1b[1;1:3D"
    );
    assert_eq!(
        keyboard.key(stroke(Key::A, CTRL, 1), no_text, mode),
        b"\x1b[97;5u"
    );
    keyboard.clear();
    assert!(
        keyboard
            .key(stroke(Key::A, CTRL, 3), no_text, mode)
            .is_empty()
    );
    assert_eq!(
        keyboard.key(stroke(Key::Enter, NONE, 1), no_text, mode),
        b"\r"
    );
    assert!(
        keyboard
            .key(stroke(Key::Enter, NONE, 3), no_text, mode)
            .is_empty()
    );
    assert!(
        keyboard
            .key(stroke(Key::C, Modifiers::MAC_CMD, 1), no_text, mode)
            .is_empty()
    );
    assert!(
        keyboard
            .key(stroke(Key::C, NONE, 3), no_text, mode)
            .is_empty()
    );
}

#[test]
fn paired_text_is_sent_exactly_once_and_both_alternate_fields_use_available_keys() {
    let mut keyboard = Keyboard::default();
    let mut following = vec![Event::Text("A".into()), Event::Text("한글".into())]
        .into_iter()
        .peekable();
    assert_eq!(
        keyboard.key(stroke(Key::A, SHIFT, 1), &mut following, mode(1)),
        b"A"
    );
    assert_eq!(following.next(), Some(Event::Text("한글".into())));
    let mut following = vec![Event::Text("Z".into())].into_iter().peekable();
    let mut event = stroke(Key::Z, SHIFT, 1);
    if let Event::Key { physical_key, .. } = &mut event {
        *physical_key = Some(Key::Y);
    }
    assert_eq!(
        keyboard.key(event, &mut following, mode(31)),
        b"\x1b[122:90:121;2;90u"
    );
    assert!(following.next().is_none());
    let mut following = vec![Event::Text("!".into())].into_iter().peekable();
    let mut event = stroke(Key::Exclamationmark, SHIFT, 1);
    if let Event::Key { physical_key, .. } = &mut event {
        *physical_key = Some(Key::Num1);
    }
    assert_eq!(
        keyboard.key(event, &mut following, mode(31)),
        b"\x1b[49:33;2;33u"
    );
    assert_eq!(
        keyboard.key(stroke(Key::Num1, NONE, 3), &mut following, mode(31)),
        b"\x1b[49;1:3u"
    );
}

#[test]
fn ime_commits_and_option_text_are_preserved() {
    let mut keyboard = Keyboard::default();
    let mut following = vec![Event::Ime(eframe::egui::ImeEvent::Preedit("ㅎ".into()))]
        .into_iter()
        .peekable();
    assert!(
        keyboard
            .key(stroke(Key::G, NONE, 1), &mut following, mode(31))
            .is_empty()
    );
    assert!(matches!(following.next(), Some(Event::Ime(_))));
    assert_eq!(mode(1).text("한글"), "한글".as_bytes());
    assert_eq!(mode(31).text("한글"), b"\x1b[0;;54620:44544u");
    assert_eq!(mode(31).text("a\u{301}\r\u{8f}"), b"\x1b[0;;97:769u");
    let mut following = vec![Event::Text("∫".into()), Event::Text("next".into())]
        .into_iter()
        .peekable();
    assert_eq!(
        keyboard.key(stroke(Key::B, ALT, 1), &mut following, mode(1)),
        b"\x1b[98;3u"
    );
    assert_eq!(following.next(), Some(Event::Text("next".into())));
    #[cfg(target_os = "macos")]
    {
        let mut following = vec![Event::Text("∫".into())].into_iter().peekable();
        let native = Mode {
            option_as_alt: false,
            ..mode(1)
        };
        assert_eq!(
            keyboard.key(stroke(Key::B, ALT, 1), &mut following, native),
            "∫".as_bytes()
        );
    }
}

#[test]
fn clipboard_shortcuts_keep_modifier_order_within_one_frame() {
    use eframe::egui;
    use egui_winit::clipboard::{copy_cut_event, retain_copy_cut_keys, take_copy_cut_key};
    let ctx = egui::Context::default();
    let input = egui::Id::new("terminal-input");
    let focus = |ctx: &egui::Context| ctx.memory_mut(|m| m.request_focus(input));
    let _ = ctx.run(Default::default(), |ctx| {
        focus(ctx);
        retain_copy_cut_keys(ctx, input);
    });
    let copy =
        copy_cut_event(&ctx, Key::C, Some(Key::C), CTRL | Modifiers::COMMAND, false).unwrap();
    let cut = copy_cut_event(
        &ctx,
        Key::X,
        Some(Key::Q),
        CTRL | SHIFT | Modifiers::COMMAND,
        false,
    )
    .unwrap();
    assert_eq!(copy, Event::Copy);
    assert_eq!(cut, Event::Cut);
    let mut keyboard = Keyboard::default();
    let _ = ctx.run(
        egui::RawInput {
            // Shift changed after Ctrl+C. The frame's final state belongs to neither shortcut.
            modifiers: SHIFT | ALT,
            events: vec![copy, cut],
            ..Default::default()
        },
        |ctx| {
            let events = ctx.input(|i| i.events.clone());
            for (action, expected) in events.into_iter().zip(["\x1b[99;5u", "\x1b[120:88:113;6u"]) {
                let source = take_copy_cut_key(ctx, input).unwrap();
                assert_eq!(
                    keyboard.control(&action, source, mode(7)),
                    expected.as_bytes()
                );
            }
            assert!(take_copy_cut_key(ctx, input).is_none());
        },
    );
}

#[test]
fn clipboard_press_is_scoped_to_the_focused_recipient_and_frame() {
    use eframe::egui;
    use egui_winit::clipboard::{copy_cut_event, retain_copy_cut_keys, take_copy_cut_key};
    let ctx = egui::Context::default();
    let terminal = egui::Id::new("terminal");
    let editor = egui::Id::new("editor");
    let copy = || copy_cut_event(&ctx, Key::C, Some(Key::J), CTRL | Modifiers::COMMAND, false);
    let _ = ctx.run(Default::default(), |ctx| {
        ctx.memory_mut(|m| m.request_focus(terminal));
        retain_copy_cut_keys(ctx, terminal);
    });
    // An editor still sees ordinary clipboard actions even after a terminal frame.
    ctx.memory_mut(|m| m.request_focus(editor));
    assert_eq!(copy(), Some(Event::Copy));
    assert!(take_copy_cut_key(&ctx, terminal).is_none());
    ctx.memory_mut(|m| m.request_focus(terminal));
    assert_eq!(copy(), Some(Event::Copy));
    assert!(take_copy_cut_key(&ctx, editor).is_none());
    // The pane was hidden while the matching event was dispatched.
    let _ = ctx.run(Default::default(), |_| {});
    assert!(take_copy_cut_key(&ctx, terminal).is_none());

    let mut keyboard = Keyboard::default();
    for (action, key, mods) in [
        (Event::Copy, Key::Insert, CTRL),
        (Event::Cut, Key::Delete, SHIFT),
        (Event::Copy, Key::C, Modifiers::MAC_CMD),
        (Event::Cut, Key::C, CTRL),
    ] {
        assert!(
            keyboard
                .control(&action, stroke(key, mods, 1), mode(2))
                .is_empty()
        );
    }
}

fn translated_control(
    keyboard: &mut Keyboard,
    key: Key,
    modifiers: Modifiers,
    mode: Mode,
) -> Vec<u8> {
    let action = if key == Key::C {
        Event::Copy
    } else {
        Event::Cut
    };
    let mut source = stroke(key, modifiers, 1);
    if let Event::Key { physical_key, .. } = &mut source {
        *physical_key = None;
    }
    keyboard.control(&action, source, mode)
}

#[test]
fn clipboard_controls_repeat_until_their_matching_release() {
    let mut keyboard = Keyboard::default();
    let events = mode(Flags::EVENT_TYPES);
    for (logical, physical, code, legacy) in [
        (Key::C, Key::C, 99, 3),
        // If the platform omitted the physical key on the press, the release
        // may still report a different position on a non-US layout.
        (Key::X, Key::Q, 120, 24),
    ] {
        for _ in 0..2 {
            for suffix in ["u", ":2u", ":2u"] {
                assert_eq!(
                    translated_control(&mut keyboard, logical, CTRL, events),
                    format!("\x1b[{code};5{suffix}").as_bytes()
                );
            }
            let mut release = stroke(logical, CTRL, 3);
            if let Event::Key { physical_key, .. } = &mut release {
                *physical_key = Some(physical);
            }
            assert_eq!(
                keyboard.key(release, &mut std::iter::empty().peekable(), events),
                format!("\x1b[{code};5:3u").as_bytes()
            );
        }
        // Legacy mode repeats the original control byte.
        for _ in 0..2 {
            assert_eq!(
                translated_control(&mut keyboard, logical, CTRL, mode(0)),
                [legacy]
            );
        }
    }
    // A focus or mode change starts a new press.
    assert_eq!(
        translated_control(&mut keyboard, Key::C, CTRL, events),
        b"\x1b[99;5u"
    );
    keyboard.clear();
    assert_eq!(
        translated_control(&mut keyboard, Key::C, CTRL, events),
        b"\x1b[99;5u"
    );
    assert_eq!(
        translated_control(&mut keyboard, Key::C, CTRL, mode(3)),
        b"\x1b[99;5u"
    );
}

#[test]
fn legacy_and_non_text_clipboard_commands_keep_their_own_paths() {
    assert_eq!(press(Key::Enter, SHIFT, 0), b"\x1b\r");
    assert_eq!(press(Key::Tab, SHIFT, 0), b"\x1b[Z");
    assert_eq!(press(Key::I, CTRL, 0), b"\t");
    assert_eq!(press(Key::F1, NONE, 0), b"\x1bOP");
    assert_eq!(press(Key::Escape, NONE, 0), b"\x1b");
    assert_eq!(press(Key::B, ALT, 0), b"\x1bb");
    let mut keyboard = Keyboard::default();
    let mut following = vec![Event::Paste("paste".into())].into_iter().peekable();
    let app = Mode {
        application_cursor: true,
        ..mode(0)
    };
    assert_eq!(
        keyboard.key(stroke(Key::ArrowUp, NONE, 1), &mut following, app),
        b"\x1bOA"
    );
    assert_eq!(
        keyboard.key(
            stroke(Key::ArrowUp, NONE, 1),
            &mut following,
            Mode { flags: 1, ..app }
        ),
        b"\x1b[A"
    );
    assert_eq!(following.next(), Some(Event::Paste("paste".into())));
    assert_eq!(
        translated_control(&mut keyboard, Key::C, CTRL, mode(0)),
        [3]
    );
    assert_eq!(
        translated_control(&mut keyboard, Key::X, CTRL, mode(1)),
        b"\x1b[120;5u"
    );
}

// The image-paste fixture already provides the test worker on macOS.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn __orca_session_worker_v1() {
    if std::env::var_os("RUCA_TERMINAL_HANDLE").is_some() {
        ruca_sessions::run_pty_worker_if_requested();
    }
}

#[cfg(unix)]
#[test]
fn only_the_focused_grid_encodes_keys_and_reattach_never_replies_to_old_queries()
-> std::io::Result<()> {
    use crate::terminal::Terminal;
    use eframe::egui;
    use ruca_sessions::State;
    use std::time::{Duration, Instant};
    let root = tempfile::tempdir()?;
    let store = ruca_sessions::Store::at(&root.path().join("profile"))?;
    let expected = concat!(
        "\x1b[99;5u\x1b[99;5:2u\x1b[99;5:3u\x1b[120;6u\x1b[120;6:3u",
        "\x1b[105;5u\x1b[105;5:2u\x1b[105;5:3u\x1b[13;2uA한글\x1b[200~paste\x1b[201~!"
    )
    .as_bytes();
    // The first read consumes the owner's keyboard and DA replies. The second
    // detects stale probe answers, unfocused input and duplicated text.
    let script = r#"stty raw -echo min 0 time 80
printf '\033[>2u\033[?2004h\033[?u\033[c'
dd bs=1 count=12 of=/dev/null 2>/dev/null
printf ready
dd bs=1 count="$1" of=captured 2>/dev/null"#;
    let argv = [
        "/bin/sh",
        "-f",
        "-c",
        script,
        "sh",
        &expected.len().to_string(),
    ]
    .map(std::ffi::OsString::from);
    let session = store.start(root.path(), &argv, &std::env::current_exe()?)?;
    struct Stop(ruca_sessions::Session);
    impl Drop for Stop {
        fn drop(&mut self) {
            let _ = self.0.stop();
        }
    }
    let monitor = Stop(store.open(session.id())?);
    let deadline = Instant::now() + Duration::from_secs(12);
    while !session.screen()?.bytes.windows(5).any(|s| s == b"ready") {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let terminal = Terminal::attach(session)?;
    let size = |terminal: &Terminal| terminal.session.with_screen(|s| s.size());
    let attached = size(&terminal);
    let id = terminal.input_id();
    let mut h = egui_kittest::Harness::builder()
        .with_size(egui::vec2(820., 420.))
        .build_ui_state(
            |ui, terminal: &mut Terminal| {
                let _ = terminal.show(ui);
            },
            terminal,
        );
    h.run_steps(3);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(id));
    h.ctx.memory_mut(|m| m.surrender_focus(id));
    h.input_mut().events.push(Event::Text("elsewhere".into()));
    h.step();
    assert!(!h.state().focused);
    h.state_mut().grab_focus();
    h.step();
    // The pane's own size comes with a later read, and ends a selection made before.
    while size(h.state()) == attached {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
        h.step();
    }
    // Copy with a selection produces a single clipboard command. Neither its
    // press nor its matching key release should reach the waiting PTY.
    h.state_mut().select_all();
    let clipboard = |ctx: &egui::Context, key, physical, mods, repeat| {
        egui_winit::clipboard::copy_cut_event(
            ctx,
            key,
            Some(physical),
            mods | Modifiers::COMMAND,
            repeat,
        )
        .unwrap()
    };
    let selected = clipboard(&h.ctx, Key::C, Key::C, CTRL, false);
    h.input_mut()
        .events
        .extend([selected, stroke(Key::C, CTRL, 3)]);
    h.step();
    assert_eq!(
        h.output().platform_output.commands.iter().filter(|command|
            matches!(command, egui::OutputCommand::CopyText(text) if text.contains("ready"))
        ).count(),
        1
    );
    h.state_mut().selection = None;
    // The release only needs the same physical key. Modifier changes before
    // the repaint must not leak into either press.
    let copy = clipboard(&h.ctx, Key::C, Key::J, CTRL, false);
    let repeat = clipboard(&h.ctx, Key::C, Key::J, CTRL, true);
    let cut = clipboard(&h.ctx, Key::X, Key::Q, CTRL | SHIFT, false);
    h.input_mut().modifiers = ALT | SHIFT;
    h.input_mut().events.extend([
        copy,
        repeat,
        stroke(Key::J, CTRL, 3),
        cut,
        stroke(Key::Q, CTRL | SHIFT, 3),
        stroke(Key::I, CTRL, 1),
        stroke(Key::I, CTRL, 2),
        stroke(Key::I, CTRL, 3),
        stroke(Key::Enter, SHIFT, 1),
        stroke(Key::Enter, SHIFT, 3),
        stroke(Key::A, SHIFT, 1),
        Event::Text("A".into()),
        stroke(Key::A, SHIFT, 3),
        Event::Ime(egui::ImeEvent::Preedit("한".into())),
        stroke(Key::Enter, NONE, 1),
        Event::Ime(egui::ImeEvent::Commit("한글".into())),
        Event::Ime(egui::ImeEvent::Disabled),
        Event::Paste("paste".into()),
        Event::Text("!".into()),
    ]);
    h.step();
    while monitor.0.info()?.state == State::Running {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(std::fs::read(root.path().join("captured"))?, expected);
    Ok(())
}

mod ime;
