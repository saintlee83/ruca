use super::*;
use crate::{
    shortcuts::{Chord, Command, name},
    tests::window,
};
use eframe::egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use std::io;

type Window = Harness<'static, Desktop>;

fn press(h: &mut Window, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(4);
}

fn region(h: &Window) -> Region {
    h.state().region(&h.ctx)
}

fn focused(h: &Window) -> Option<Id> {
    h.ctx.memory(|m| m.focused())
}

/// A window whose start page has the keyboard in its field, with a key for the board.
fn started(root: &std::path::Path) -> io::Result<(Window, Id)> {
    let mut h = window(root)?;
    let app = h.state_mut();
    app.settings.workspace_board = true;
    let board = Chord::of(Command::ToggleBoard, Modifiers::NONE, Key::F9).unwrap();
    let keys = &mut app.settings.shortcuts;
    keys.insert(name(Command::ToggleBoard), board.into());
    app.right_sidebar_open = false;
    let dir = app.workspace.clone().unwrap();
    app.benches.get_mut(&dir).unwrap().list.clear();
    h.set_size(vec2(1900.0, 900.0));
    h.run_steps(4);
    let field = focused(&h).unwrap();
    assert_eq!(region(&h), Region::Work);
    Ok((h, field))
}

#[test]
fn one_key_goes_through_every_part_of_the_window_and_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    h.set_size(vec2(1900.0, 900.0));
    h.state_mut().board_open = true;
    h.state_mut().right_sidebar_open = true;
    h.run_steps(4);
    assert_eq!(region(&h), Region::Work);
    let mut round = |modifiers| {
        let step = |_| {
            press(&mut h, modifiers, Key::F6);
            let at = region(&h);
            // The list of workspaces needs no focus for its keys.
            assert!(focused(&h).is_some() || at == Region::Sidebar, "{at:?}");
            at
        };
        ORDER.map(step)
    };
    use Region::{Board, Rail, Right, Sidebar, Status, Tabs, Work};
    let onward = [Right, Status, Rail, Sidebar, Board, Tabs, Work];
    assert_eq!(round(Modifiers::COMMAND), onward);
    let back = [Tabs, Board, Sidebar, Rail, Status, Right, Work];
    assert_eq!(round(Modifiers::COMMAND | Modifiers::SHIFT), back);
    Ok(())
}

#[test]
fn a_panel_opened_by_key_takes_the_keyboard_and_gives_it_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, field) = started(root.path())?;
    let explorer = (Modifiers::COMMAND | Modifiers::SHIFT, Key::E);
    let board = (Modifiers::NONE, Key::F9);
    let escape = (Modifiers::NONE, Key::Escape);
    for (panel, opens, closes) in [
        (Region::Board, board, board),
        (Region::Board, board, escape),
        (Region::Right, explorer, explorer),
    ] {
        press(&mut h, opens.0, opens.1);
        assert_eq!(region(&h), panel);
        assert!(h.state().tree_has_keys(&h.ctx) || panel == Region::Board);
        press(&mut h, closes.0, closes.1);
        assert_eq!(focused(&h), Some(field), "{panel:?} {closes:?}");
        assert!(!h.state().board_open && !h.state().right_sidebar_open);
    }
    Ok(())
}

/// Command+B and Command+L show what was there: the keyboard stays, unless it is in what closes.
#[test]
fn the_keyboard_leaves_a_sidebar_that_closes() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, field) = started(root.path())?;
    let command = Modifiers::COMMAND;
    press(&mut h, command, Key::L);
    assert!(h.state().right_sidebar_open);
    assert_eq!(focused(&h), Some(field));
    press(&mut h, command, Key::L);
    assert_eq!(focused(&h), Some(field));
    press(&mut h, command | Modifiers::SHIFT, Key::Num0);
    assert_eq!(region(&h), Region::Sidebar);
    press(&mut h, command, Key::B);
    assert!(!h.state().sidebar_open);
    assert_eq!(focused(&h), Some(field));
    press(&mut h, command, Key::B);
    assert!(h.state().sidebar_open);
    assert_eq!(focused(&h), Some(field));
    Ok(())
}

#[test]
fn a_menu_keeps_the_keyboard() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = started(root.path())?;
    press(&mut h, Modifiers::NONE, Key::F9);
    press(&mut h, Modifiers::SHIFT, Key::F10);
    assert!(Popup::is_any_open(&h.ctx));
    let held = focused(&h);
    press(&mut h, Modifiers::COMMAND, Key::F6);
    assert_eq!(focused(&h), held);
    assert!(Popup::is_any_open(&h.ctx));
    Ok(())
}
