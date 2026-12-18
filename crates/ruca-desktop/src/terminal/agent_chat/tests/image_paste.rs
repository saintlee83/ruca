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
    let deadline = Instant::now() + Duration::from_secs(8);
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
