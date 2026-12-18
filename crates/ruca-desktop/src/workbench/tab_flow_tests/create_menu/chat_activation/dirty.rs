//! Delayed closes are committed by the navigation dialog after the tab
//! strip has already drawn. The focused input can belong to either group.
use super::*;
use egui_kittest::kittest::NodeT;
use std::fs;

fn modified(root: &Path, name: &str, down: bool) -> io::Result<(Window, PathBuf, Uuid)> {
    let (mut h, path) = split(root, down, false)?;
    h.state_mut().settings.autosave = false;
    h.state_mut().settings.final_newline = false;
    let id = create(&mut h, &path, true, "Alpha focus");
    text(&mut h, "abc");
    send(&mut h, Modifiers::NONE, Key::ArrowLeft);
    menu(&mut h, true);
    type_query(&mut h, name);
    send(&mut h, Modifiers::NONE, Key::Enter);
    assert_eq!(shown(&h).2, name);
    send(&mut h, Modifiers::COMMAND, Key::A);
    text(&mut h, "edited");
    assert!(h.state().has_edits());
    assert_eq!(fs::read_to_string(path.join(name))?, name);
    Ok((h, path, id))
}

fn answer(h: &mut Window, path: &Path, name: &str, action: &str) -> io::Result<()> {
    h.get_by_label("Unsaved Changes");
    assert!(h.state().return_input.is_none());
    let y = h.get_by_label("Cancel").rect().center().y;
    h.get_all_by_label(action)
        .find(|n| !n.accesskit_node().is_disabled() && (n.rect().center().y - y).abs() < 2.)
        .unwrap()
        .click();
    h.run_steps(5);
    assert!(h.query_by_label("Unsaved Changes").is_none());
    assert_eq!(h.state().has_edits(), action == "Cancel");
    assert_eq!(
        h.state().benches[path]
            .index_of(&format!("file:{name}"))
            .is_some(),
        action == "Cancel"
    );
    assert_eq!(
        fs::read_to_string(path.join(name))?,
        if action == "Save" { "edited" } else { name }
    );
    Ok(())
}

fn check_chat(h: &mut Window, path: &Path, id: Uuid) {
    let tabs = &h.state().benches[path];
    assert_eq!(tabs.title(tabs.front), "Alpha focus");
    text(h, "한");
    let pane = &h.state().benches[path].chat_drafts[&id];
    assert_eq!(pane.composer(), "ab한c");
    assert_eq!(h.ctx.memory(|m| m.focused()), pane.composer_input);
}

fn close_active(action: &str) -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, id) = modified(temp.path(), "five.txt", false)?;
    send(&mut h, Modifiers::COMMAND, Key::W);
    answer(&mut h, &path, "five.txt", action)?;
    assert_eq!(shown(&h).0, "two.txt");
    if action == "Cancel" {
        assert_eq!(shown(&h).2, "five.txt");
        text(&mut h, "!");
        assert_eq!(
            h.state().explorer.as_ref().unwrap().documents[4].text,
            "edited!"
        );
        assert_eq!(h.state().benches[&path].chat_drafts[&id].composer(), "abc");
    } else {
        check_chat(&mut h, &path, id);
    }
    Ok(())
}

#[test]
fn dirty_save_returns_to_the_previous_chat() -> io::Result<()> {
    close_active("Save")
}
#[test]
fn dirty_discard_returns_to_the_previous_chat() -> io::Result<()> {
    close_active("Don't Save")
}
#[test]
fn dirty_cancel_stays_in_the_file_editor() -> io::Result<()> {
    close_active("Cancel")
}

#[test]
fn dirty_close_behind_a_chat_does_not_change_the_active_group_or_draft() -> io::Result<()> {
    for name in ["five.txt", "two.txt"] {
        for action in ["Save", "Don't Save", "Cancel"] {
            let temp = tempfile::tempdir()?;
            let (mut h, path, id) = modified(temp.path(), name, true)?;
            h.get_by_role_and_label(Role::Button, "Alpha focus").click();
            h.run_steps(3);
            assert_eq!(
                h.ctx.memory(|m| m.focused()),
                h.state().benches[&path].chat_drafts[&id].composer_input
            );
            h.get_by_label(&format!("Close {name}")).click();
            h.run_steps(3);
            answer(&mut h, &path, name, action)?;
            check_chat(&mut h, &path, id);
        }
    }
    Ok(())
}

#[test]
fn dirty_close_in_another_group_cannot_focus_its_chat_successor() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, id) = modified(temp.path(), "five.txt", false)?;
    h.get_by_role_and_label(Role::MultilineTextInput, "two.txt")
        .click();
    h.run_steps(3);
    h.get_by_label("Close five.txt").click();
    h.run_steps(3);
    answer(&mut h, &path, "five.txt", "Don't Save")?;
    assert_eq!(shown(&h).2, "two.txt");
    assert_eq!(shown(&h).1, "Alpha focus");
    text(&mut h, "한");
    assert!(
        h.state().explorer.as_ref().unwrap().documents[1]
            .text
            .contains('한')
    );
    assert_eq!(h.state().benches[&path].chat_drafts[&id].composer(), "abc");
    Ok(())
}

#[test]
fn closing_the_last_file_in_the_other_group_keeps_the_visible_composer() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, id) = modified(temp.path(), "two.txt", false)?;
    h.get_by_label("Close one.txt").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Alpha focus").click();
    h.run_steps(3);
    h.get_by_label("Close two.txt").click();
    h.run_steps(3);
    answer(&mut h, &path, "two.txt", "Don't Save")?;
    assert!(h.state().benches[&path].group.is_none());
    check_chat(&mut h, &path, id);
    Ok(())
}

#[test]
fn escape_from_the_close_confirmation_returns_only_to_the_editor() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, id) = modified(temp.path(), "five.txt", true)?;
    send(&mut h, Modifiers::COMMAND, Key::W);
    h.get_by_label("Unsaved Changes");
    send(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(shown(&h).2, "five.txt");
    assert!(h.query_by_label("Unsaved Changes").is_none());
    text(&mut h, "!");
    assert_eq!(
        h.state().explorer.as_ref().unwrap().documents[4].text,
        "edited!"
    );
    assert_eq!(h.state().benches[&path].chat_drafts[&id].composer(), "abc");
    Ok(())
}

#[test]
fn closing_the_other_group_preserves_chat_find_instead_of_focusing_the_draft() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, id) = modified(temp.path(), "two.txt", false)?;
    h.get_by_label("Close one.txt").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Alpha focus").click();
    h.run_steps(3);
    send(&mut h, Modifiers::COMMAND, Key::F);
    let field = h.ctx.memory(|m| m.focused()).expect("chat search input");
    assert_ne!(
        Some(field),
        h.state().benches[&path].chat_drafts[&id].composer_input
    );
    text(&mut h, "first");
    h.get_by_label("Close two.txt").click();
    h.run_steps(3);
    answer(&mut h, &path, "two.txt", "Don't Save")?;
    assert!(h.state().benches[&path].group.is_none());
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(field));
    text(&mut h, " more");
    assert_eq!(h.state().benches[&path].chat_drafts[&id].composer(), "abc");
    Ok(())
}
