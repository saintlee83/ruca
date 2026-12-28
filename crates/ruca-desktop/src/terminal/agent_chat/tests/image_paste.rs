//! Real session FIFO, fake clipboard and a held worker lock. No native
//! clipboard access or agent executable is needed.
use super::*;
use crate::terminal::{image_paste, shell_word};
use egui::{Event, Modifiers};
use std::{sync::mpsc, time::Instant};

fn png() -> io::Result<Vec<u8>> {
    Ok(include_bytes!("../../../../assets/ruca.png").to_vec())
}

fn keyboard(h: &Window, shift: bool) -> Event {
    let keys = Modifiers {
        command: true,
        ctrl: true,
        shift,
        ..Default::default()
    };
    assert!(egui_winit::is_paste_command(keys, Key::V));
    egui_winit::clipboard::paste_event(&h.ctx, None, false).expect("image paste marker")
}

fn terminal_window(app: Desktop) -> Window {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1350., 840.))
        .build_state(
            |ctx, app: &mut Desktop| {
                app.show(ctx);
                crate::terminal::finish_paste_frame(ctx);
            },
            app,
        );
    configure_style(&h.ctx);
    h.run_steps(4);
    h
}

fn wait_for_chip(h: &mut Window, owner: &Fixture) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        h.step();
        if !owner.pane(h).images.is_empty() {
            return;
        }
        assert!(Instant::now() < deadline, "{:?}", owner.pane(h).error);
        std::thread::yield_now();
    }
}

#[test]
fn control_v_and_shift_control_v_order_one_image_and_enter_on_a_legacy_pty() -> io::Result<()> {
    for shift in [false, true] {
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        let owner = Fixture::new(&app, &path)?;
        owner
            .db
            .execute("UPDATE terminal_chat SET ready=1", [])
            .unwrap();
        let mut pane = owner.terminal(&app, "old worker")?;
        pane.session.feed_find_fixture("\x1b[?2004h");
        assert!(pane.linked_chat.is_none());
        app.benches
            .insert(path, Tabs::new(vec![Tab::Terminal(Split::Leaf(pane))], 0));
        let mut h = terminal_window(app);
        image_paste::inject(&h.ctx, Box::new(png));
        let marker = keyboard(&h, shift);
        h.input_mut().events.extend([
            Event::Text("first ".into()),
            marker,
            Event::Text("last".into()),
            Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
        ]);
        wait_for_chip(&mut h, &owner);
        let quoted = shell_word(&owner.pane(&h).images[0].path).unwrap();
        assert_eq!(
            owner.input(),
            format!("first \x1b[200~{quoted}\x1b[201~ last\r").as_bytes()
        );
        assert!(owner.pane(&h).images[0].preview.is_some());
    }
    Ok(())
}

#[test]
fn menu_paste_holds_the_chat_switch_and_the_session_guards_the_unsubmitted_line() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let owner = Fixture::new(&app, &path)?;
    let pane = owner.terminal(&app, "agent")?;
    app.benches.insert(
        path.clone(),
        Tabs::new(vec![Tab::Terminal(Split::Leaf(pane))], 0),
    );
    let mut h = terminal_window(app);
    let (send, receive) = mpsc::channel();
    image_paste::inject(
        &h.ctx,
        Box::new(move || {
            receive
                .recv_timeout(Duration::from_secs(8))
                .map_err(io::Error::other)?;
            png()
        }),
    );
    h.get_by_role(Role::Terminal).click_secondary();
    h.run_steps(3);
    h.get_by_label_contains("Paste").click();
    h.run_steps(3);
    let pane = h
        .state_mut()
        .benches
        .get_mut(&path)
        .unwrap()
        .terminals_mut()
        .next()
        .unwrap()
        .focused_mut();
    assert!(pane.pasted.as_ref().unwrap().waiting());
    assert!(pane.show_chat(&path).is_err());
    assert!(!pane.chat_visible());
    send.send(()).unwrap();
    wait_for_chip(&mut h, &owner);
    let word = shell_word(&owner.pane(&h).images[0].path).unwrap();
    assert_eq!(owner.input(), format!("{word} ").as_bytes());
    let mut attached = h.state().sessions.open(owner.id)?;
    assert!(attached.terminal_chat_input_pending()?);
    assert!(
        attached
            .submit_terminal_chat(owner.source, b"other message")
            .is_err()
    );
    click(&mut h, "Continue in chat");
    assert!(owner.pane(&h).chat_visible());
    assert_eq!(owner.input(), format!("{word} ").as_bytes());
    Ok(())
}

#[test]
fn switching_tabs_before_the_marker_uses_neither_terminal_nor_another_clipboard_item()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let left = Fixture::new(&app, &path)?;
    let right = Fixture::new(&app, &path)?;
    let a = left.terminal(&app, "one")?;
    let mut b = right.terminal(&app, "two")?;
    b.defer_focus();
    app.benches.insert(
        path.clone(),
        Tabs::new(
            vec![Tab::Terminal(Split::Leaf(a)), Tab::Terminal(Split::Leaf(b))],
            0,
        ),
    );
    let mut h = terminal_window(app);
    let (notify, received) = mpsc::channel();
    image_paste::inject(
        &h.ctx,
        Box::new(move || {
            let _ = notify.send(());
            png()
        }),
    );
    let marker = keyboard(&h, false);
    h.state_mut().benches.get_mut(&path).unwrap().focus(1);
    h.input_mut().events.push(marker);
    h.run_steps(4);
    assert_eq!(received.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    assert!(left.input().is_empty() && right.input().is_empty());
    assert!(left.pane(&h).images.is_empty() && right.pane(&h).images.is_empty());
    Ok(())
}

#[test]
fn a_full_worker_fifo_refuses_the_combined_path_and_enter_without_adding_a_chip() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let owner = Fixture::new(&app, &path)?;
    let mut client = app.sessions.open(owner.id)?;
    for _ in 0..32 {
        client.send(b"x")?;
    }
    let pane = owner.terminal(&app, "full")?;
    app.benches
        .insert(path, Tabs::new(vec![Tab::Terminal(Split::Leaf(pane))], 0));
    let mut h = terminal_window(app);
    image_paste::inject(&h.ctx, Box::new(png));
    let marker = keyboard(&h, false);
    h.input_mut().events.extend([
        marker,
        Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        },
    ]);
    let until = Instant::now() + Duration::from_secs(8);
    loop {
        h.step();
        if owner
            .pane(&h)
            .pasted
            .as_ref()
            .is_some_and(|state| !state.waiting())
        {
            break;
        }
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    assert!(owner.pane(&h).images.is_empty());
    assert!(
        owner
            .pane(&h)
            .error
            .as_deref()
            .is_some_and(|s| s.contains("queue full"))
    );
    assert_eq!(owner.input(), [b'x'; 32]);
    Ok(())
}

#[test]
fn linked_chat_keeps_text_paste_without_arming_raw_terminal_or_native_chat_images() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let owner = Fixture::new(&app, &path)?;
    let pane = owner.terminal(&app, "linked")?;
    app.benches
        .insert(path, Tabs::new(vec![Tab::Terminal(Split::Leaf(pane))], 0));
    let mut h = terminal_window(app);
    click(&mut h, "Continue in chat");
    assert!(owner.pane(&h).chat_visible());
    image_paste::inject(
        &h.ctx,
        Box::new(|| panic!("linked terminal must not claim native image paste")),
    );
    assert!(egui_winit::clipboard::paste_event(&h.ctx, None, false).is_none());
    let text =
        egui_winit::clipboard::paste_event(&h.ctx, Some("linked draft".into()), false).unwrap();
    h.input_mut().events.push(text);
    h.run_steps(3);
    let terminal = owner.pane(&h);
    assert_eq!(terminal.linked_chat.as_ref().unwrap().draft, "linked draft");
    assert!(terminal.images.is_empty() && terminal.pasted.is_none());
    assert!(owner.input().is_empty());
    Ok(())
}

/// What the keys make of files that were copied in a file manager, which adds `text`.
fn files(h: &Window, files: &[PathBuf], text: &str) -> Event {
    image_paste::copy_files(&h.ctx, files);
    egui_winit::clipboard::paste_event(&h.ctx, Some(text.into()), false).expect("a paste")
}

fn words(files: &[PathBuf]) -> String {
    let words = files.iter().map(|file| shell_word(file).unwrap() + " ");
    words.collect()
}

#[test]
fn copied_files_are_typed_as_quoted_paths_and_no_name_presses_a_key() -> io::Result<()> {
    for bracketed in [false, true] {
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        let owner = Fixture::new(&app, &path)?;
        let mut pane = owner.terminal(&app, "agent")?;
        if bracketed {
            pane.session.feed_find_fixture("\x1b[?2004h");
        }
        app.benches
            .insert(path, Tabs::new(vec![Tab::Terminal(Split::Leaf(pane))], 0));
        let mut h = terminal_window(app);
        let shot = root.path().join("shot 1.png");
        fs::write(&shot, png()?)?;
        let good = [
            root.path().join("it's a note; rm -rf x.txt"),
            shot.clone(),
            root.path().join("\u{1112}\u{1161}\u{11ab}"),
        ];
        // The picture of a file's icon is not one that was copied.
        image_paste::inject(&h.ctx, Box::new(|| panic!("the files go before it")));
        let marker = files(&h, &good, "it's a note; rm -rf x.txt\nshot 1.png\n\u{d55c}");
        h.input_mut()
            .events
            .extend([Event::Text("ls ".into()), marker, Event::Text("-l".into())]);
        h.run_steps(3);
        let (start, end) = if bracketed {
            ("\x1b[200~", "\x1b[201~")
        } else {
            ("", "")
        };
        let mut typed = format!("ls {start}{}{end}-l", words(&good));
        assert_eq!(owner.input(), typed.as_bytes());
        wait_for_chip(&mut h, &owner);
        let chips = owner.pane(&h).images.iter().map(|chip| &chip.path);
        assert_eq!(chips.collect::<Vec<_>>(), [&shot]);

        // Enter, the end of a bracketed paste and other control keys are never typed.
        let bad =
            ["a\nrm -rf x", "b\r", "c\x1b[201~", "d\u{9b}201~"].map(|name| root.path().join(name));
        for name in &bad {
            let text = name.file_name().unwrap().to_str().unwrap().to_owned();
            let marker = files(&h, &[name.clone(), good[0].clone()], &text);
            h.input_mut().events.push(marker);
            h.run_steps(2);
            typed += &format!("{start}{}{end}", words(&good[..1]));
            assert_eq!(owner.input(), typed.as_bytes(), "{text:?}");
            let error = owner.pane(&h).error.as_deref().unwrap_or_default();
            assert!(error.contains("A path was not typed"), "{error}");
        }

        // Text that says more than the names is the user's.
        let paste = files(&h, &good, "it's a note");
        assert_eq!(paste, Event::Paste("it's a note".into()));
    }
    Ok(())
}

/// Nothing ever writes to the pipe, so that reading it for a preview would not end.
#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_read_does_not_hold_the_window() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let owner = Fixture::new(&app, &path)?;
    let pane = owner.terminal(&app, "agent")?;
    app.benches
        .insert(path, Tabs::new(vec![Tab::Terminal(Split::Leaf(pane))], 0));
    let mut h = terminal_window(app);
    let copied = ["a.png", "pipe.png"].map(|name| root.path().join(name));
    fs::write(&copied[0], png()?)?;
    let mut mkfifo = std::process::Command::new("mkfifo");
    assert!(mkfifo.arg(&copied[1]).status()?.success());
    let marker = files(&h, &copied, "a.png\npipe.png");
    h.input_mut().events.push(marker);
    h.step();
    assert_eq!(owner.input(), words(&copied).as_bytes());
    wait_for_chip(&mut h, &owner);
    let chips = owner.pane(&h).images.iter().map(|chip| &chip.path);
    assert_eq!(chips.collect::<Vec<_>>(), [&copied[0]]);
    Ok(())
}

#[test]
fn copied_files_go_to_the_pane_of_the_key_press_also_from_its_menu_and_beside_a_syllable()
-> io::Result<()> {
    use crate::text_menu::tests::asked_to_paste;
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let left = Fixture::new(&app, &path)?;
    let right = Fixture::new(&app, &path)?;
    let a = left.terminal(&app, "one")?;
    let mut b = right.terminal(&app, "two")?;
    b.defer_focus();
    app.benches.insert(
        path.clone(),
        Tabs::new(
            vec![Tab::Terminal(Split::Leaf(a)), Tab::Terminal(Split::Leaf(b))],
            0,
        ),
    );
    let mut h = terminal_window(app);
    let copied = [root.path().join("note.txt")];
    let typed = words(&copied);
    // The tab changes between the key and the frame that would type it.
    let marker = files(&h, &copied, "note.txt");
    h.state_mut().benches.get_mut(&path).unwrap().focus(1);
    h.input_mut().events.push(marker);
    h.run_steps(4);
    assert!(left.input().is_empty() && right.input().is_empty());

    h.input_mut()
        .events
        .push(Event::Ime(egui::ImeEvent::Preedit("ㅎ".into())));
    h.run_steps(2);
    let marker = files(&h, &copied, "note.txt");
    h.input_mut().events.push(marker);
    h.run_steps(2);
    h.input_mut()
        .events
        .push(Event::Ime(egui::ImeEvent::Commit("하".into())));
    h.run_steps(2);
    let mut all = typed.clone() + "하";
    assert_eq!(right.input(), all.as_bytes());

    // eframe reads the clipboard for a menu right after the frame of the click, which can be
    // the first in which this pane has the keyboard.
    h.ctx.memory_mut(|m| {
        if let Some(focused) = m.focused() {
            m.surrender_focus(focused);
        }
    });
    h.get_by_role(Role::Terminal).click_secondary();
    h.run_steps(3);
    h.get_by_label_contains("Paste").click();
    for _ in 0..5 {
        h.step();
        if asked_to_paste(&h) {
            break;
        }
    }
    assert!(asked_to_paste(&h));
    let marker = files(&h, &copied, "note.txt");
    assert_eq!(marker, Event::Paste(String::new()));
    h.input_mut().events.push(marker);
    h.run_steps(2);
    all += &typed;
    assert_eq!(right.input(), all.as_bytes());
    assert!(left.input().is_empty());
    Ok(())
}
