//! A real workbench with a synthetic session owner. Read exactly what
//! would reach each PTY without launching a shell or changing the IME.
use super::*;
use crate::{
    Desktop, Page, Store, configure_style,
    split::Split,
    tabs::{Tab, Tabs},
    terminal::Terminal,
};
use eframe::egui::{
    self, Id,
    ImeEvent::{Commit, Disabled, Enabled, Preedit},
};
use egui_kittest::{Harness, kittest::Queryable};
use rusqlite::Connection;
use std::{fs, io, path::Path};

type Window = Harness<'static, Desktop>;

struct Grid {
    input: Id,
    db: Connection,
    _owner: fs::File,
}

impl Grid {
    fn new(app: &Desktop, project: &Path, name: &str) -> io::Result<(Self, Terminal)> {
        let old = app.sessions.list()?;
        // A directory cannot be executed as a worker.
        assert!(app.sessions.start(project, &[], project).is_err());
        let id = app
            .sessions
            .list()?
            .into_iter()
            .find(|s| !old.iter().any(|prior| prior.id == s.id))
            .unwrap()
            .id;
        let dir = app
            .store
            .profile_dir()
            .join("sessions")
            .join(id.to_string());
        let owner = fs::File::options()
            .read(true)
            .write(true)
            .open(dir.join("owner.lock"))?;
        owner.lock()?;
        let db = Connection::open(dir.join("session.sqlite3")).unwrap();
        db.execute("UPDATE session SET state='running',error=NULL,stop=0", [])
            .unwrap();
        let mut terminal = Terminal::attach(app.sessions.open(id)?)?;
        terminal.name = Some(name.into());
        Ok((
            Self {
                input: terminal.input_id(),
                db,
                _owner: owner,
            },
            terminal,
        ))
    }

    fn bytes(&self) -> Vec<u8> {
        self.db
            .prepare("SELECT data FROM input ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get::<_, Vec<u8>>(0))
            .unwrap()
            .flat_map(Result::unwrap)
            .collect()
    }
    fn focused(&self, h: &Window) {
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(self.input));
    }
    fn click(&self, h: &mut Window) {
        let pos = h.ctx.read_response(self.input).unwrap().rect.center();
        for pressed in [true, false] {
            h.input_mut().events.extend([
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: NONE,
                },
            ]);
            h.step();
        }
        h.run_steps(2);
        self.focused(h);
    }
    fn composing(&self, h: &mut Window) {
        self.focused(h);
        h.input_mut()
            .events
            .extend([Event::Ime(Enabled), Event::Ime(Preedit("하".into()))]);
        h.run_steps(2);
        assert!(candidate(h));
        assert!(self.bytes().is_empty());
    }
}

fn window(root: &Path, split: bool) -> io::Result<(Window, Grid, Grid)> {
    let project = root.join("project");
    fs::create_dir(&project)?;
    let store = Store::new(root.join("profile"));
    store.add(&project)?;
    let mut app = Desktop::new(store)?;
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    let path = app.workspace.clone().unwrap();
    let (left, first) = Grid::new(&app, &path, "Left shell")?;
    let (right, mut second) = Grid::new(&app, &path, "Right shell")?;
    let tabs = if split {
        second.defer_focus();
        let (panes, unused) = Split::Leaf(first).insert(&|_| true, false, second);
        assert!(unused.is_none());
        vec![Tab::Terminal(panes)]
    } else {
        vec![
            Tab::Terminal(Split::Leaf(first)),
            Tab::Terminal(Split::Leaf(second)),
        ]
    };
    app.benches.insert(path, Tabs::new(tabs, 0));
    let mut h = Harness::builder()
        .with_size(egui::vec2(1340., 812.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    h.run_steps(4);
    left.focused(&h);
    Ok((h, left, right))
}

fn candidate(h: &Window) -> bool {
    h.output()
        .shapes
        .iter()
        .any(|shape| matches!(&shape.shape,egui::Shape::Text(text) if text.galley.text()=="하"))
}

fn type_line(h: &mut Window, s: &str) {
    h.input_mut().events.extend([
        Event::Text(s.into()),
        stroke(Key::Enter, NONE, 1),
        stroke(Key::Enter, NONE, 3),
    ]);
    h.run_steps(2);
}

#[test]
fn split_focus_cancels_the_old_candidate_and_restores_english_and_enter() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), true)?;
    left.composing(&mut h);
    right.click(&mut h);
    h.input_mut().events.push(Event::Ime(Disabled));
    h.run_steps(2);
    type_line(&mut h, "B");
    assert_eq!(right.bytes(), b"B\r");
    left.click(&mut h);
    type_line(&mut h, "a");
    assert_eq!(left.bytes(), b"a\r");
    assert!(!candidate(&h));
    Ok(())
}

#[test]
fn a_hidden_terminal_does_not_retain_candidates_or_submit_a_late_commit_to_the_next_tab()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), false)?;
    left.composing(&mut h);
    h.key_press_modifiers(CTRL, Key::PageDown);
    h.run_steps(3);
    right.focused(&h);
    h.input_mut().events.extend([
        Event::Ime(Preedit("".into())),
        Event::Ime(Commit("한".into())),
        Event::Ime(Disabled),
    ]);
    h.run_steps(2);
    assert!(right.bytes().is_empty());
    assert!(left.bytes().is_empty());
    h.key_press_modifiers(CTRL, Key::PageUp);
    h.run_steps(3);
    left.focused(&h);
    type_line(&mut h, "return");
    assert_eq!(left.bytes(), b"return\r");
    assert!(!candidate(&h));
    Ok(())
}

#[test]
fn settings_round_trip_cancels_an_uncommitted_terminal_preedit() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, _) = window(root.path(), false)?;
    left.composing(&mut h);
    if cfg!(target_os = "macos") {
        h.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
    } else {
        let ctx = h.ctx.clone();
        h.state_mut()
            .run_command(&ctx, crate::shortcuts::Command::Settings);
    }
    h.run_steps(3);
    assert_eq!(h.state().page, Page::Settings);
    h.input_mut().events.push(Event::Ime(Disabled));
    h.run_steps(2);
    h.get_by_label("Back to app").click();
    h.run_steps(4);
    left.focused(&h);
    type_line(&mut h, "settings");
    assert_eq!(left.bytes(), b"settings\r");
    assert!(!candidate(&h));
    Ok(())
}

#[test]
fn window_blur_cancels_a_preedit_without_waiting_for_disabled() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, _) = window(root.path(), false)?;
    left.composing(&mut h);
    h.input_mut().focused = false;
    h.input_mut().events.push(Event::WindowFocused(false));
    h.run_steps(2);
    h.input_mut().focused = true;
    h.input_mut().events.push(Event::WindowFocused(true));
    h.run_steps(2);
    left.focused(&h);
    type_line(&mut h, "awake");
    assert_eq!(left.bytes(), b"awake\r");
    assert!(!candidate(&h));
    Ok(())
}

#[test]
fn the_same_pane_keeps_consecutive_compositions_through_a_blank_candidate() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), true)?;
    left.composing(&mut h);
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert!(left.bytes().is_empty());
    // The old candidate is removed just before the IME confirms it.
    h.input_mut()
        .events
        .push(Event::Ime(Preedit(String::new())));
    h.run_steps(2);
    h.input_mut().events.extend([
        Event::Ime(Commit("한".into())),
        Event::Ime(Disabled),
        Event::Ime(Enabled),
        Event::Ime(Preedit("그".into())),
        stroke(Key::Enter, NONE, 1),
        stroke(Key::Enter, NONE, 3),
        Event::Ime(Preedit("글".into())),
        Event::Ime(Commit("글".into())),
        Event::Ime(Disabled),
    ]);
    h.run_steps(3);
    type_line(&mut h, "!");
    assert_eq!(left.bytes(), "한글!\r".as_bytes());
    assert!(right.bytes().is_empty());
    Ok(())
}

#[test]
fn a_cancelled_candidate_and_its_confirm_key_do_not_leak_into_the_new_shell() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), true)?;
    left.composing(&mut h);
    right.click(&mut h);
    h.input_mut().events.extend([
        Event::Text("draft ".into()),
        Event::Ime(Preedit("한".into())),
        stroke(Key::Enter, NONE, 1),
        stroke(Key::Enter, NONE, 3),
        Event::Ime(Commit("한".into())),
        Event::Ime(Disabled),
        Event::Ime(Enabled),
        Event::Ime(Preedit("새".into())),
        Event::Ime(Commit("새".into())),
        Event::Ime(Disabled),
    ]);
    h.run_steps(2);
    type_line(&mut h, "test");
    assert_eq!(right.bytes(), "draft 새test\r".as_bytes());
    assert!(left.bytes().is_empty());
    Ok(())
}

#[test]
fn delayed_terminal_candidates_cannot_fill_the_settings_search_box() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, _) = window(root.path(), false)?;
    left.composing(&mut h);
    let ctx = h.ctx.clone();
    h.state_mut()
        .run_command(&ctx, crate::shortcuts::Command::Settings);
    h.run_steps(3);
    h.key_press_modifiers(Modifiers::COMMAND, Key::F);
    h.run_steps(2);
    h.input_mut().events.extend([
        Event::Ime(Preedit("하".into())),
        Event::Ime(Commit("한".into())),
        Event::Ime(Disabled),
    ]);
    h.run_steps(2);
    assert!(h.state().settings_search.is_empty());
    h.input_mut().events.extend([
        Event::Ime(Enabled),
        Event::Ime(Preedit("새".into())),
        Event::Ime(Commit("새".into())),
        Event::Ime(Disabled),
    ]);
    h.run_steps(2);
    assert_eq!(h.state().settings_search, "새");
    assert!(left.bytes().is_empty());
    Ok(())
}

#[test]
fn a_delayed_first_candidate_belongs_to_the_newly_focused_pane() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), true)?;
    left.composing(&mut h);
    h.ctx.memory_mut(|m| m.request_focus(right.input));
    h.input_mut().events.push(Event::Ime(Enabled));
    h.run_steps(3);
    right.focused(&h);
    h.input_mut().events.extend([
        Event::Ime(Preedit("가".into())),
        Event::Ime(Commit("각".into())),
        Event::Ime(Disabled),
    ]);
    h.run_steps(2);
    type_line(&mut h, "!");
    assert_eq!(right.bytes(), "각!\r".as_bytes());
    assert!(left.bytes().is_empty());
    Ok(())
}

#[test]
fn blur_and_refocus_in_one_frame_do_not_replay_a_candidate_or_its_enter() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, _) = window(root.path(), false)?;
    left.composing(&mut h);
    h.input_mut().events.extend([
        Event::WindowFocused(false),
        Event::WindowFocused(true),
        Event::Ime(Commit("한".into())),
        stroke(Key::Enter, NONE, 1),
        stroke(Key::Enter, NONE, 3),
        Event::Ime(Disabled),
        Event::Text("new".into()),
        stroke(Key::Enter, NONE, 1),
        stroke(Key::Enter, NONE, 3),
    ]);
    h.run_steps(2);
    assert_eq!(left.bytes(), b"new\r");
    assert!(!candidate(&h));
    Ok(())
}

#[test]
fn an_empty_candidate_then_plain_text_does_not_cancel_a_later_direct_commit() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, _) = window(root.path(), false)?;
    left.composing(&mut h);
    h.input_mut()
        .events
        .push(Event::Ime(Preedit(String::new())));
    h.run_steps(2);
    h.input_mut().events.push(Event::Text("plain".into()));
    h.run_steps(2);
    h.input_mut()
        .events
        .extend([Event::Ime(Commit("문".into())), Event::Ime(Disabled)]);
    h.run_steps(2);
    assert_eq!(left.bytes(), "plain문".as_bytes());
    Ok(())
}

// winit 0.30 emits a synthetic blank Preedit with no cursor just
// before Commit. The pinned egui-winit maps that pair to three events.
fn native_commit(s: &str) -> [Event; 3] {
    [
        Event::Ime(Disabled),
        Event::Ime(Commit(s.into())),
        Event::Ime(Disabled),
    ]
}

#[test]
fn a_native_precommit_clear_cannot_release_the_abandoned_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), true)?;
    left.composing(&mut h);
    right.click(&mut h);
    h.input_mut().events.extend(native_commit("한"));
    h.run_steps(2);
    assert!(right.bytes().is_empty());
    assert!(left.bytes().is_empty());
    type_line(&mut h, "fresh");
    assert_eq!(right.bytes(), b"fresh\r");
    Ok(())
}

#[test]
fn the_confirm_key_can_be_alone_between_an_abandoned_preedit_and_commit() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), true)?;
    left.composing(&mut h);
    right.click(&mut h);
    h.input_mut().events.push(Event::Ime(Preedit("한".into())));
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert!(right.bytes().is_empty());
    h.input_mut().events.extend(native_commit("한"));
    h.run_steps(2);
    type_line(&mut h, "after");
    assert_eq!(right.bytes(), b"after\r");
    Ok(())
}

#[test]
fn a_click_and_late_preedit_in_the_same_pass_cannot_populate_find() -> io::Result<()> {
    for at in [0, 3] {
        let root = tempfile::tempdir()?;
        let (mut h, left, _) = window(root.path(), false)?;
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run_steps(3);
        let find = left.input.with("find");
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(find));
        left.click(&mut h);
        left.composing(&mut h);
        let pos = h.ctx.read_response(find).unwrap().rect.center();
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: NONE,
        };
        let candidate = Event::Ime(Preedit("한".into()));
        let mut events = vec![Event::PointerMoved(pos), button(true), button(false)];
        events.insert(at, candidate);
        h.input_mut().events.extend(events);
        h.run_steps(2);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(find));
        let search = |h: &Window| {
            let Some(Tab::Terminal(split)) = h.state().front_tab() else {
                panic!("missing grid")
            };
            split.focused().find.clone().unwrap()
        };
        assert_eq!(search(&h), "");
        h.input_mut().events.extend(native_commit("한"));
        h.run_steps(2);
        assert_eq!(search(&h), "");
        h.input_mut().events.extend([
            Event::Ime(Enabled),
            Event::Ime(Preedit("새".into())),
            Event::Ime(Commit("새".into())),
            Event::Ime(Disabled),
        ]);
        h.run_steps(2);
        assert_eq!(search(&h), "새");
        assert!(left.bytes().is_empty());
    }
    Ok(())
}

#[test]
fn discarded_candidates_do_not_become_kitty_all_keys_presses() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), true)?;
    let path = h.state().workspace.clone().unwrap();
    let pane = h
        .state_mut()
        .benches
        .get_mut(&path)
        .unwrap()
        .terminals_mut()
        .next()
        .unwrap()
        .leaves_mut()
        .remove(1);
    pane.seed_find_rows("\x1b[>8u");
    assert_eq!(pane.session.kitty_flags(), Flags::ALL_KEYS);
    left.composing(&mut h);
    right.click(&mut h);
    h.input_mut().events.extend([
        stroke(Key::G, NONE, 1),
        Event::Ime(Preedit("ㅎ".into())),
        stroke(Key::G, NONE, 3),
    ]);
    h.run_steps(2);
    assert!(right.bytes().is_empty(), "{:?}", right.bytes());
    h.input_mut().events.extend(native_commit("한"));
    h.run_steps(2);
    assert!(right.bytes().is_empty());
    h.input_mut().events.extend([
        stroke(Key::G, NONE, 1),
        Event::Text("g".into()),
        stroke(Key::G, NONE, 3),
    ]);
    h.run_steps(2);
    assert_eq!(right.bytes(), b"\x1b[103u");
    Ok(())
}

#[test]
fn a_prior_syllables_commit_cannot_mask_a_later_composition_blur() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, _) = window(root.path(), false)?;
    left.composing(&mut h);
    h.input_mut().events.extend([
        Event::Ime(Commit("한".into())),
        Event::Ime(Disabled),
        Event::Ime(Enabled),
        Event::Ime(Preedit("ㄱ".into())),
        Event::WindowFocused(false),
        Event::WindowFocused(true),
    ]);
    h.run_steps(2);
    assert_eq!(left.bytes(), "한".as_bytes());
    h.input_mut().events.extend([
        Event::Ime(Preedit("구".into())),
        Event::Ime(Commit("국".into())),
        Event::Ime(Disabled),
    ]);
    h.run_steps(2);
    assert_eq!(left.bytes(), "한".as_bytes());
    type_line(&mut h, "ok");
    assert_eq!(left.bytes(), "한ok\r".as_bytes());
    Ok(())
}

#[test]
fn native_clear_then_commit_can_cross_frames_with_or_without_a_transfer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), true)?;
    left.composing(&mut h);
    h.input_mut().events.push(Event::Ime(Disabled));
    h.run_steps(2);
    right.click(&mut h);
    h.input_mut()
        .events
        .extend([Event::Ime(Commit("한".into())), Event::Ime(Disabled)]);
    h.run_steps(2);
    assert!(left.bytes().is_empty() && right.bytes().is_empty());
    right.composing(&mut h);
    h.input_mut().events.push(Event::Ime(Disabled));
    h.run_steps(2);
    h.input_mut()
        .events
        .extend([Event::Ime(Commit("한".into())), Event::Ime(Disabled)]);
    h.run_steps(2);
    assert_eq!(right.bytes(), "한".as_bytes());
    Ok(())
}

#[test]
fn an_independent_enter_after_a_quiet_transfer_still_works() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), true)?;
    left.composing(&mut h);
    right.click(&mut h);
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(right.bytes(), b"\r");
    assert!(left.bytes().is_empty());
    Ok(())
}

#[test]
fn native_trailing_disabled_does_not_release_its_confirmation_enter() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), true)?;
    left.composing(&mut h);
    right.click(&mut h);
    h.input_mut().events.extend(native_commit("한"));
    h.input_mut()
        .events
        .extend([stroke(Key::Enter, NONE, 1), stroke(Key::Enter, NONE, 3)]);
    h.run_steps(2);
    assert!(right.bytes().is_empty());
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(right.bytes(), b"\r");
    Ok(())
}

#[test]
fn a_cancelled_prediction_cannot_swallow_independent_enter_presses() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), true)?;
    left.composing(&mut h);
    right.click(&mut h);
    h.input_mut().events.push(Event::Ime(Preedit("한".into())));
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert!(right.bytes().is_empty());
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(right.bytes(), b"\r");
    h.input_mut().events.extend(native_commit("한"));
    h.run_steps(2);
    assert_eq!(right.bytes(), b"\r");
    // The confirmation came before Commit. Do not arm it a second time.
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(right.bytes(), b"\r\r");
    Ok(())
}

#[test]
fn a_late_blank_preedit_allows_enter_without_an_explicit_commit() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), true)?;
    left.composing(&mut h);
    right.click(&mut h);
    h.input_mut()
        .events
        .push(Event::Ime(Preedit(String::new())));
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(right.bytes(), b"\r\r");
    Ok(())
}

#[test]
fn clear_before_transfer_allows_a_direct_commit_after_plain_input() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), false)?;
    left.composing(&mut h);
    h.input_mut().events.push(Event::Ime(Disabled));
    h.run_steps(2);
    h.key_press_modifiers(CTRL, Key::PageDown);
    h.run_steps(3);
    right.focused(&h);
    h.input_mut().events.push(Event::Text("abc".into()));
    h.run_steps(2);
    // On Linux the adapter ignores the native Enabled notification.
    h.input_mut().events.extend(native_commit("새"));
    h.run_steps(2);
    assert_eq!(right.bytes(), "abc새".as_bytes());
    Ok(())
}

#[test]
fn an_initial_candidate_and_window_blur_can_share_the_first_frame() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, _) = window(root.path(), false)?;
    h.input_mut().focused = false;
    h.input_mut().events.extend([
        Event::Ime(Enabled),
        Event::Ime(Preedit("하".into())),
        Event::WindowFocused(false),
    ]);
    h.run_steps(2);
    h.input_mut().focused = true;
    h.input_mut().events.push(Event::WindowFocused(true));
    h.run_steps(2);
    h.input_mut().events.extend(native_commit("한"));
    h.run_steps(2);
    assert!(left.bytes().is_empty());
    type_line(&mut h, "ok");
    assert_eq!(left.bytes(), b"ok\r");
    Ok(())
}

#[test]
fn the_native_confirmation_can_arrive_after_one_or_more_quiet_frames() -> io::Result<()> {
    for delay in [1, 6, 8] {
        let root = tempfile::tempdir()?;
        let (mut h, left, right) = window(root.path(), true)?;
        right.click(&mut h);
        h.input_mut().events.push(Event::Text("pending".into()));
        h.run_steps(2);
        left.click(&mut h);
        left.composing(&mut h);
        right.click(&mut h);
        h.input_mut().events.extend(native_commit("한"));
        h.run_steps(delay);
        if delay == 8 {
            h.input_mut()
                .events
                .push(Event::Ime(Preedit(String::new())));
            h.run_steps(1);
        }
        h.key_press(Key::Enter);
        h.run_steps(2);
        assert_eq!(right.bytes(), b"pending", "delay={delay}");
        h.key_press(Key::Enter);
        h.run_steps(2);
        assert_eq!(right.bytes(), b"pending\r");
        assert!(left.bytes().is_empty());
    }
    Ok(())
}

#[test]
fn independent_input_ends_a_pending_confirmation_before_the_next_enter() -> io::Result<()> {
    for (batch, expected) in [
        (vec![Event::Text("typed".into())], "typed\r"),
        (vec![Event::Paste("pasted".into())], "pasted\r"),
        (
            vec![
                stroke(Key::ArrowLeft, NONE, 1),
                stroke(Key::ArrowLeft, NONE, 3),
            ],
            "\x1b[D\r",
        ),
        (
            vec![stroke(Key::Enter, SHIFT, 1), stroke(Key::Enter, SHIFT, 3)],
            "\x1b\r\r",
        ),
        (
            vec![
                Event::Ime(Enabled),
                Event::Ime(Preedit("새".into())),
                Event::Ime(Commit("새".into())),
                Event::Ime(Disabled),
            ],
            "새\r",
        ),
        (vec![Event::Ime(Commit("새".into()))], "새\r"),
    ] {
        let root = tempfile::tempdir()?;
        let (mut h, left, right) = window(root.path(), true)?;
        left.composing(&mut h);
        right.click(&mut h);
        h.input_mut().events.extend(native_commit("한"));
        h.run_steps(3);
        h.input_mut().events.extend(batch);
        h.run_steps(2);
        h.key_press(Key::Enter);
        h.run_steps(2);
        assert_eq!(right.bytes(), expected.as_bytes(), "{expected:?}");
        assert!(left.bytes().is_empty());
    }
    Ok(())
}

mod plus_menu;
mod pointer;

#[test]
fn undo_in_a_terminal_is_the_program_s_key_and_not_the_menu_s() -> io::Result<()> {
    use crate::app_menu::{Action, State, choose_for_test};
    let root = tempfile::tempdir()?;
    let (mut h, left, _) = window(root.path(), false)?;
    let ctx = h.ctx.clone();
    for action in [Action::Undo, Action::Redo] {
        assert!(!State::read(h.state(), &ctx).allowed(action));
        choose_for_test(h.state_mut(), action);
        h.run_steps(2);
    }
    assert!(left.bytes().is_empty());
    let control = Modifiers {
        command: !cfg!(target_os = "macos"),
        ..CTRL
    };
    for kind in [1, 3] {
        h.input_mut().events.push(stroke(Key::Z, control, kind));
    }
    h.run_steps(2);
    assert_eq!(left.bytes(), [0x1a]);
    Ok(())
}

#[test]
fn a_file_from_outside_goes_to_the_shell_under_it_but_not_behind_a_dialog() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, right) = window(root.path(), true)?;
    let drop = |h: &mut Window| {
        let at = h.ctx.read_response(right.input).unwrap().rect.center();
        h.input_mut().events.push(Event::PointerMoved(at));
        h.input_mut().dropped_files.push(egui::DroppedFile {
            path: Some("dropped".into()),
            ..Default::default()
        });
        h.run_steps(2);
    };
    let workspace = h.state().workspace.clone().unwrap();
    h.state_mut().prompt = Some(crate::sidebar::Prompt::Rename {
        workspace,
        path: "one".into(),
        name: "one".into(),
    });
    h.run_steps(3);
    drop(&mut h);
    assert!(right.bytes().is_empty());
    h.state_mut().prompt = None;
    h.run_steps(3);
    drop(&mut h);
    assert!(left.bytes().is_empty());
    assert!(String::from_utf8_lossy(&right.bytes()).contains("dropped"));
    Ok(())
}
