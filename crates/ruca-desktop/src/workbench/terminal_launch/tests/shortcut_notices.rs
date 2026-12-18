use super::{press, split_window};
use crate::shortcuts::{self, Chord, Command};
use crate::{Page, egui, settings::Pane};
use egui::{Key, Modifiers};
use egui_kittest::kittest::Queryable;
use std::io;

#[test]
fn captured_terminal_keys_show_the_effective_chord_once_and_open_the_policy() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, ids) = split_window(root.path(), false)?;
    let command = Command::ToggleSidebar;
    let chord = Chord::of(command, Modifiers::NONE, Key::F9).unwrap();
    h.state_mut()
        .settings
        .shortcuts
        .insert(shortcuts::name(command), chord.into());
    let before = h.state().sidebar_open;
    press(&mut h, Modifiers::NONE, Key::F9);
    assert_ne!(h.state().sidebar_open, before);
    h.get_by_label("Terminal shortcut handled");
    h.get_by_label(&format!("{} (F9)", command.title()));
    h.get_by_label("Open Shortcuts").click();
    h.run_steps(5);
    assert_eq!(h.state().page, Page::Settings);
    assert_eq!(h.state().settings_pane, Pane::Shortcuts);
    h.get_by_label("Shortcuts in terminal");
    let ctx = h.ctx.clone();
    h.state_mut().close_settings(&ctx);
    h.run_steps(5);
    assert_eq!(ctx.memory(|m| m.focused()), Some(ids[2]));
    press(&mut h, Modifiers::NONE, Key::F9);
    assert!(h.query_by_label("Terminal shortcut handled").is_none());
    assert_eq!(h.state().sidebar_open, before);
    h.state_mut().save_state(&ctx);
    let (saved, _) = crate::state::Saved::load(&root.path().join("state"));
    assert!(
        saved
            .settings
            .terminal_shortcut_notices
            .contains(&shortcuts::name(command))
    );
    Ok(())
}

#[test]
fn pane_navigation_and_passed_through_shortcuts_do_not_claim_a_notice() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = split_window(root.path(), false)?;
    h.state_mut().settings.terminal_first = true;
    let before = h.state().sidebar_open;
    press(&mut h, Modifiers::COMMAND, Key::B);
    assert_eq!(h.state().sidebar_open, before);
    press(&mut h, Modifiers::COMMAND, Key::CloseBracket);
    assert!(h.state().settings.terminal_shortcut_notices.is_empty());
    h.state_mut().settings.terminal_first = false;
    press(&mut h, Modifiers::COMMAND, Key::B);
    h.get_by_label("Terminal shortcut handled");
    assert_eq!(h.state().settings.terminal_shortcut_notices.len(), 1);
    h.get_by_label("Dismiss notice").click();
    h.run_steps(4);
    assert!(h.query_by_label("Terminal shortcut handled").is_none());
    Ok(())
}
