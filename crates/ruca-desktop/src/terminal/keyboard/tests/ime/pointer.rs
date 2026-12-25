//! The pointer, the wheel and the way back to the newest output, in a window whose sessions
//! record exactly what each program would get.
use super::*;
use crate::terminal::Feel;
use eframe::egui::{CursorIcon, MouseWheelUnit, PointerButton, Pos2, vec2};

fn set(h: &mut Window, change: impl FnOnce(&mut Feel)) {
    change(&mut h.state_mut().settings.terminal_feel);
    h.run_steps(2);
}

fn pane<'a>(h: &'a mut Window, grid: &Grid) -> &'a mut Terminal {
    let app = h.state_mut();
    let tabs = app.benches.get_mut(app.workspace.as_ref().unwrap());
    let mut panes = tabs.unwrap().terminals_mut().flat_map(Split::leaves_mut);
    panes.find(|pane| pane.input_id() == grid.input).unwrap()
}

fn feed(h: &mut Window, grid: &Grid, text: &str) {
    pane(h, grid).session.feed_find_fixture(text);
    h.step();
}

fn center(h: &Window, grid: &Grid) -> Pos2 {
    h.ctx.read_response(grid.input).unwrap().rect.center()
}

fn point(h: &mut Window, at: Pos2) {
    h.input_mut().events.push(Event::PointerMoved(at));
    h.step();
}

/// The pointer comes into the pane and goes on a little.
fn enter(h: &mut Window, grid: &Grid) {
    let at = center(h, grid);
    point(h, at);
    point(h, at + vec2(3., 0.));
    h.run_steps(2);
}

fn button(h: &mut Window, pos: Pos2, button: PointerButton, pressed: bool) {
    h.input_mut().events.push(Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: NONE,
    });
    h.step();
}

fn holder(h: &Window) -> Option<Id> {
    h.ctx.memory(|m| m.focused())
}

fn following(root: &Path) -> io::Result<(Window, Grid, Grid)> {
    let (mut h, left, right) = window(root, true)?;
    set(&mut h, |feel| feel.focus_follows_mouse = true);
    Ok((h, left, right))
}

#[test]
fn the_keyboard_follows_the_pointer_and_no_key_reaches_both_panes_or_neither() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), true)?;
    enter(&mut h, &right);
    left.focused(&h);
    set(&mut h, |feel| feel.focus_follows_mouse = true);
    enter(&mut h, &left);
    // A selection there is not the pointer's to clear.
    feed(&mut h, &right, "some output");
    pane(&mut h, &right).select_all();
    let at = center(&h, &right);
    point(&mut h, at);
    left.focused(&h);
    h.input_mut().events.extend([
        Event::PointerMoved(at + vec2(4., 0.)),
        Event::Text("a".into()),
    ]);
    h.step();
    type_line(&mut h, "b");
    right.focused(&h);
    assert_eq!(left.bytes(), b"a");
    assert_eq!(right.bytes(), b"b\r");
    // Back again, where the pane is drawn before the other rather than after it.
    let at = center(&h, &left);
    point(&mut h, at);
    h.input_mut().events.extend([
        Event::PointerMoved(at + vec2(4., 0.)),
        Event::Text("c".into()),
    ]);
    h.step();
    type_line(&mut h, "d");
    left.focused(&h);
    assert_eq!(left.bytes(), b"ad\r");
    assert_eq!(right.bytes(), b"b\rc");
    pane(&mut h, &right).select_all();
    enter(&mut h, &right);
    right.focused(&h);
    assert!(pane(&mut h, &right).selected_text().is_some());
    Ok(())
}

#[test]
fn the_keyboard_stays_where_the_pointer_only_rests_drags_or_passes_behind() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = following(root.path())?;
    // The right pane comes up under a pointer that rests.
    let there = center(&h, &right);
    pane(&mut h, &left).expanded = true;
    h.run_steps(2);
    point(&mut h, there);
    point(&mut h, there + vec2(3., 0.));
    pane(&mut h, &left).expanded = false;
    h.run_steps(4);
    left.focused(&h);
    // A selection that ends in another pane, and a nudge after it.
    let from = center(&h, &left);
    point(&mut h, from);
    button(&mut h, from, PointerButton::Primary, true);
    for step in 0..3 {
        point(&mut h, there + vec2(step as f32, 0.));
    }
    button(&mut h, there, PointerButton::Primary, false);
    point(&mut h, there + vec2(5., 0.));
    h.run_steps(2);
    left.focused(&h);
    // Another program is in front.
    enter(&mut h, &left);
    h.input_mut().focused = false;
    enter(&mut h, &right);
    left.focused(&h);
    h.input_mut().focused = true;
    enter(&mut h, &left);
    // A menu is open. The pane takes the keyboard once it is closed and the pointer moves on.
    let at = center(&h, &left);
    button(&mut h, at, PointerButton::Secondary, true);
    button(&mut h, at, PointerButton::Secondary, false);
    h.run_steps(2);
    h.get_by_label("Copy Context");
    enter(&mut h, &right);
    assert_ne!(holder(&h), Some(right.input));
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Copy Context").is_none());
    left.focused(&h);
    let link = crate::terminal::Link::Url("https://example.org".into());
    h.state_mut().link_actions = Some((link, at));
    enter(&mut h, &right);
    left.focused(&h);
    h.state_mut().link_actions = None;
    enter(&mut h, &left);
    enter(&mut h, &right);
    right.focused(&h);
    Ok(())
}

#[test]
fn a_held_key_stays_in_its_pane_and_a_nudge_takes_nothing_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = following(root.path())?;
    // The pointer comes in and rests, and the keys then take the keyboard to the other pane.
    let at = center(&h, &left);
    point(&mut h, at);
    h.ctx.memory_mut(|m| m.request_focus(right.input));
    h.run_steps(2);
    point(&mut h, at + vec2(1., 0.));
    h.run_steps(2);
    right.focused(&h);
    enter(&mut h, &right);
    enter(&mut h, &left);
    left.focused(&h);
    // An arrow is held while the pointer goes over, and let go there.
    let at = center(&h, &right);
    let mut hold = |event_type, x| {
        let moved = Event::PointerMoved(at + vec2(x, 0.));
        let key = stroke(Key::ArrowDown, NONE, event_type);
        h.input_mut().events.extend([moved, key]);
        h.step();
    };
    hold(1, 0.);
    for step in 1..5 {
        hold(2, step as f32);
    }
    left.focused(&h);
    h.input_mut().events.push(stroke(Key::ArrowDown, NONE, 3));
    h.step();
    right.focused(&h);
    assert_eq!(left.bytes(), b"\x1b[B".repeat(5));
    // What is pressed before the next frame arrives too.
    let copy = egui_winit::clipboard::copy_cut_event(
        &h.ctx,
        Key::C,
        Some(Key::C),
        CTRL | Modifiers::COMMAND,
        false,
    );
    h.input_mut().events.extend(copy);
    h.step();
    assert_eq!(right.bytes(), b"\x03");
    Ok(())
}

#[test]
fn a_text_field_and_an_unfinished_character_keep_the_keyboard() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = following(root.path())?;
    let find = pane(&mut h, &left);
    find.find = Some("notes".into());
    find.find_focus = true;
    h.run_steps(3);
    let field = holder(&h);
    assert_ne!(field, Some(left.input));
    enter(&mut h, &right);
    assert_eq!(holder(&h), field);
    pane(&mut h, &left).close_find();
    h.run_steps(3);
    enter(&mut h, &left);
    left.composing(&mut h);
    enter(&mut h, &right);
    left.focused(&h);
    assert!(candidate(&h));
    h.input_mut().events.extend(native_commit("한"));
    h.run_steps(2);
    assert_eq!(left.bytes(), "한".as_bytes());
    // The next one is cleared in the frame the pointer comes in, and arrives in the one after.
    enter(&mut h, &left);
    h.input_mut()
        .events
        .extend([Event::Ime(Enabled), Event::Ime(Preedit("글".into()))]);
    h.run_steps(2);
    let at = center(&h, &right);
    h.input_mut().events.extend([Event::PointerMoved(at)]);
    h.input_mut().events.push(Event::Ime(Disabled));
    h.step();
    point(&mut h, at + vec2(3., 0.));
    h.input_mut()
        .events
        .extend([Event::Ime(Commit("글".into())), Event::Ime(Disabled)]);
    h.run_steps(3);
    assert_eq!(left.bytes(), "한글".as_bytes());
    right.focused(&h);
    type_line(&mut h, "next");
    assert_eq!(right.bytes(), b"next\r");
    Ok(())
}

#[test]
fn a_terminal_of_the_other_group_makes_that_group_the_one_in_use() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, first, second) = window(root.path(), false)?;
    let path = h.state().workspace.clone().unwrap();
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.move_to_group(1, true, false, false);
    tabs.focus(0);
    set(&mut h, |feel| feel.focus_follows_mouse = true);
    h.run_steps(3);
    first.focused(&h);
    enter(&mut h, &second);
    second.focused(&h);
    assert_eq!(h.state().benches[&path].front, 1);
    enter(&mut h, &first);
    first.focused(&h);
    assert_eq!(h.state().benches[&path].front, 0);
    // On the way to a row of the list of tabs, the pointer may cross that group.
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.reveal_in_group(Tab::Chat, false);
    tabs.focus(0);
    h.run_steps(3);
    h.input_mut().modifiers = CTRL;
    for event_type in [1, 3] {
        h.input_mut()
            .events
            .push(stroke(Key::Tab, CTRL, event_type));
        h.step();
    }
    h.get_by_label("Switch Tab");
    enter(&mut h, &second);
    h.get_by_label("Switch Tab");
    first.focused(&h);
    Ok(())
}

#[test]
fn the_pointer_hides_while_typing_and_comes_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), true)?;
    let hidden = |h: &Window| h.output().platform_output.cursor_icon == CursorIcon::None;
    let at = center(&h, &left);
    point(&mut h, at);
    type_line(&mut h, "a");
    assert!(!hidden(&h));
    set(&mut h, |feel| feel.hide_mouse = true);
    type_line(&mut h, "b");
    assert!(hidden(&h));
    h.run_steps(3);
    assert!(hidden(&h));
    point(&mut h, at + vec2(1., 0.));
    assert!(!hidden(&h));
    h.step();
    assert!(!hidden(&h));
    // A key that types nothing does not hide it, and the first letter of a syllable does.
    h.input_mut()
        .events
        .push(stroke(Key::F35, Modifiers::SHIFT, 1));
    h.step();
    assert!(!hidden(&h));
    h.input_mut()
        .events
        .extend([Event::Ime(Enabled), Event::Ime(Preedit("하".into()))]);
    h.step();
    assert!(hidden(&h));
    h.input_mut().events.extend(native_commit("한"));
    h.step();
    assert!(hidden(&h));
    // The keyboard goes elsewhere.
    h.ctx.memory_mut(|m| m.request_focus(right.input));
    h.step();
    assert!(!hidden(&h));
    // Typing in one pane leaves a pointer over the other alone.
    type_line(&mut h, "c");
    assert!(!hidden(&h));
    let there = center(&h, &right);
    point(&mut h, there);
    type_line(&mut h, "d");
    assert!(hidden(&h));
    // Another program or a dialog comes to the front.
    h.input_mut().focused = false;
    h.step();
    assert!(!hidden(&h));
    h.input_mut().focused = true;
    h.step();
    type_line(&mut h, "d");
    assert!(hidden(&h));
    h.state_mut().link_asking = Some(crate::terminal::Link::Url("https://example.org".into()));
    h.run_steps(2);
    assert!(!hidden(&h));
    h.state_mut().link_asking = None;
    h.run_steps(2);
    right.click(&mut h);
    type_line(&mut h, "d");
    assert!(hidden(&h));
    // The pane closes, or the pointer is used for a menu.
    button(&mut h, there, PointerButton::Secondary, true);
    assert!(!hidden(&h));
    button(&mut h, there, PointerButton::Secondary, false);
    h.key_press(Key::Escape);
    h.run_steps(2);
    type_line(&mut h, "e");
    let path = h.state().workspace.clone().unwrap();
    h.state_mut().benches.remove(&path);
    h.step();
    assert!(!hidden(&h));
    Ok(())
}

fn turn(h: &mut Window, unit: MouseWheelUnit, by: egui::Vec2, modifiers: Modifiers) {
    h.input_mut().modifiers = modifiers;
    h.input_mut().events.push(Event::MouseWheel {
        unit,
        delta: by,
        modifiers,
    });
    h.step();
    h.input_mut().modifiers = NONE;
    h.step();
}

#[test]
fn each_program_gets_the_wheel_at_its_own_speed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, _right) = window(root.path(), true)?;
    let at = center(&h, &left);
    point(&mut h, at);
    let lines: String = (0..500).map(|i| format!("line {i}\r\n")).collect();
    feed(&mut h, &left, &lines);
    let scrolled = |h: &mut Window| {
        let session = &mut pane(h, &left).session;
        let rows = session.with_screen(|s| s.scrollback());
        session.scroll(isize::MIN);
        rows
    };
    let up = vec2(0., 1.);
    turn(&mut h, MouseWheelUnit::Line, up, NONE);
    let usual = scrolled(&mut h);
    assert_eq!(usual, 3);
    turn(&mut h, MouseWheelUnit::Line, up, Modifiers::ALT);
    let fast = scrolled(&mut h);
    assert!((4 * usual..=5 * usual).contains(&fast), "{fast}");
    set(&mut h, |feel| feel.scroll_speed = 3.);
    turn(&mut h, MouseWheelUnit::Line, up, NONE);
    let faster = scrolled(&mut h);
    assert!(faster > usual, "{faster}");
    // The small steps of a trackpad add up instead of moving a row each.
    set(&mut h, |feel| feel.scroll_speed = 1.);
    for _ in 0..40 {
        turn(&mut h, MouseWheelUnit::Point, vec2(0., 1.), NONE);
    }
    assert_eq!(scrolled(&mut h), 2);
    // A program that takes the mouse has a speed of its own, which Alt leaves alone.
    feed(&mut h, &left, "\x1b[?1000h\x1b[?1006h");
    let reports = |h: &mut Window, modifiers| {
        let before = left.bytes().len();
        turn(h, MouseWheelUnit::Line, up, modifiers);
        let sent = left.bytes().split_off(before);
        let text = String::from_utf8(sent).unwrap();
        assert_eq!(text.matches("\x1b[<64;").count(), text.matches('M').count());
        text.matches('M').count()
    };
    let once = reports(&mut h, NONE);
    assert_eq!(once, 3);
    assert_eq!(reports(&mut h, Modifiers::ALT), once);
    set(&mut h, |feel| feel.tui_scroll = 4.);
    assert!(reports(&mut h, NONE) > 2 * once);
    // Shift keeps the wheel for the pane, also where the system turns it sideways.
    assert_eq!(scrolled(&mut h), 0);
    for by in [up, vec2(1., 0.)] {
        let before = left.bytes().len();
        turn(&mut h, MouseWheelUnit::Line, by, Modifiers::SHIFT);
        assert_eq!(left.bytes().len(), before);
        assert!(scrolled(&mut h) > 0);
    }
    // A full-screen program that does not take the mouse gets arrow keys.
    feed(&mut h, &left, "\x1b[?1000l\x1b[?1049h");
    let arrows = |h: &mut Window, modifiers| {
        let before = left.bytes().len();
        turn(h, MouseWheelUnit::Line, -up, modifiers);
        let sent = left.bytes().split_off(before);
        assert_eq!(sent.len() % 3, 0);
        assert!(sent.chunks(3).all(|key| key == b"\x1b[B"), "{sent:?}");
        sent.len() / 3
    };
    assert_eq!(arrows(&mut h, NONE), 3);
    assert!(arrows(&mut h, Modifiers::ALT) > 9);
    Ok(())
}

#[test]
fn what_the_user_sends_returns_to_the_newest_output_unless_that_is_turned_off() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), true)?;
    let lines: String = (0..200).map(|i| format!("line {i}\r\n")).collect();
    feed(&mut h, &left, &lines);
    let scroll = |h: &mut Window| {
        pane(h, &left).session.scroll(10);
        h.step();
    };
    let at = |h: &mut Window| pane(h, &left).session.with_screen(|s| s.scrollback());
    type Act = fn(&mut Window, &Grid);
    let key: Act = |h, _| type_line(h, "x");
    let pasted: Act = |h, _| {
        h.input_mut().events.push(Event::Paste("two\nlines".into()));
        h.run_steps(2);
    };
    let quick: Act = |h, grid| {
        pane(h, grid).quick("inserted", false);
        h.step();
    };
    let run: Act = |h, grid| {
        pane(h, grid).quick("cargo test", true);
        h.step();
    };
    let dropped: Act = |h, grid| {
        pane(h, grid)
            .paste_paths(Path::new("/tmp"), &["a.rs".into()])
            .unwrap();
        h.step();
    };
    for act in [key, pasted, quick, run, dropped] {
        for on in [true, false] {
            set(&mut h, |feel| feel.scroll_on_input = on);
            scroll(&mut h);
            let before = left.bytes().len();
            act(&mut h, &left);
            assert!(left.bytes().len() > before);
            assert_eq!(at(&mut h), if on { 0 } else { 10 });
            pane(&mut h, &left).session.scroll(isize::MIN);
        }
    }
    // A syllable shows where it is written. The input method stays on further up as well, or it
    // would come in pieces.
    for on in [true, false] {
        set(&mut h, |feel| feel.scroll_on_input = on);
        scroll(&mut h);
        assert!(h.output().platform_output.ime.is_some());
        let before = left.bytes().len();
        h.input_mut()
            .events
            .extend([Event::Ime(Enabled), Event::Ime(Preedit("하".into()))]);
        h.step();
        assert_eq!(at(&mut h), if on { 0 } else { 10 });
        assert_eq!(candidate(&h), on);
        assert!(h.output().platform_output.ime.is_some());
        h.input_mut().events.extend(native_commit("한"));
        h.run_steps(2);
        assert_eq!(left.bytes()[before..], *"한".as_bytes());
        pane(&mut h, &left).session.scroll(isize::MIN);
    }
    set(&mut h, |feel| feel.scroll_on_input = true);
    // Reading on: Shift, a copy, what another program types, and keys for the pane beside.
    scroll(&mut h);
    let before = left.bytes().len();
    pane(&mut h, &left).select_all();
    h.input_mut().modifiers = Modifiers::SHIFT;
    h.input_mut().events.push(Event::Copy);
    h.step();
    h.input_mut().modifiers = NONE;
    h.run_steps(2);
    assert_eq!(left.bytes().len(), before);
    assert_eq!(at(&mut h), 10);
    pane(&mut h, &left).type_from_cli("ls", true, false)?;
    h.run_steps(2);
    assert!(left.bytes().len() > before);
    assert_eq!(at(&mut h), 10);
    right.click(&mut h);
    type_line(&mut h, "beside");
    assert_eq!(at(&mut h), 10);
    Ok(())
}

#[test]
fn a_copy_the_cursor_and_the_previews_follow_their_settings_at_once() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, _right) = window(root.path(), true)?;
    h.state_mut().settings.cursor_blink = false;
    feed(&mut h, &left, "    if a {\r\n      b\r\n    }");
    for (on, text) in [
        (true, "if a {\n  b\n}"),
        (false, "    if a {\n      b\n    }"),
    ] {
        set(&mut h, |feel| feel.trim_copy = on);
        pane(&mut h, &left).select_all();
        h.input_mut().events.push(Event::Copy);
        h.step();
        let commands = &h.output().platform_output.commands;
        let copied = commands.iter().find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text.trim_end()),
            _ => None,
        });
        assert_eq!(copied, Some(text));
    }
    let ctx = h.ctx.clone();
    let color = h.state().terminal_palette(&ctx).cursor;
    for opacity in [1.0, 0.4] {
        set(&mut h, |feel| feel.cursor_opacity = opacity);
        let fill = crate::terminal::rgb(color).gamma_multiply(0.5);
        let fill = fill.gamma_multiply(opacity);
        let drawn = h
            .output()
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape, egui::Shape::Rect(rect) if rect.fill == fill));
        assert!(drawn, "{opacity}");
    }
    pane(&mut h, &left).remember_image(crate::terminal::Chip {
        path: "/tmp/shot.png".into(),
        preview: None,
    });
    for on in [true, false] {
        set(&mut h, |feel| feel.image_previews = on);
        assert_eq!(h.query_by_label("Open shot.png").is_some(), on);
    }
    Ok(())
}
