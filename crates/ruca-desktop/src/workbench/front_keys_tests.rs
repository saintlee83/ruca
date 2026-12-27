//! Enter and Escape act for what has the keyboard, or for what is in front, and for nothing else.

use crate::{Desktop, tests::window};
use eframe::egui::{Event, Key, accesskit::Role};
use egui_kittest::{Harness, kittest::Queryable};
use std::io;

fn press(h: &mut Harness<'_, Desktop>, key: Key) {
    h.key_press(key);
    h.run_steps(3);
}

#[test]
fn enter_starts_from_the_empty_page_only_in_its_own_search_field() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let dir = h.state().workspace.clone().unwrap();
    let app = h.state_mut();
    app.benches.get_mut(&dir).unwrap().list.clear();
    app.landing_query = "Browser".into();
    // A file is renamed in the explorer meanwhile.
    app.tree_selection = vec!["notes".into()];
    app.tree_anchor = Some("notes".into());
    app.tree_keys = true;
    h.run_steps(3);
    press(&mut h, Key::Enter);
    h.input_mut().events.push(Event::Text("memo".into()));
    h.run_steps(2);
    press(&mut h, Key::Enter);
    assert!(dir.join("memo").exists());
    assert!(h.state().front_tab().is_none());
    // Something else in the window has the keyboard.
    h.state_mut().board_open = true;
    h.run_steps(2);
    let search = h.get_all_by_role(Role::TextInput);
    search
        .min_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap()
        .focus();
    h.run_steps(2);
    press(&mut h, Key::Enter);
    assert!(h.state().front_tab().is_none());
    // Its own field takes the keyboard once nothing has it and the board is closed.
    h.state_mut().tree_keys = false;
    for _ in 0..2 {
        press(&mut h, Key::Escape);
    }
    assert!(!h.state().board_open && h.ctx.wants_keyboard_input());
    assert_eq!(h.state().landing_query, "Browser");
    press(&mut h, Key::Enter);
    assert!(h.state().front_tab().is_some());
    Ok(())
}

#[test]
fn the_session_history_fits_a_narrow_window() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    h.set_size(eframe::egui::vec2(480.0, 600.0));
    let dir = h.state().workspace.clone().unwrap();
    h.state_mut().history_open = Some((dir, false));
    h.run_steps(4);
    let layer = h.ctx.memory(|m| m.top_modal_layer()).unwrap();
    let dialog = h.ctx.memory(|m| m.area_rect(layer.id)).unwrap();
    assert!(
        dialog.left() >= 0.0 && dialog.right() <= 480.0,
        "{dialog:?}"
    );
    Ok(())
}
