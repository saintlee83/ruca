use super::*;
use crate::app_menu::{Action, State, choose_for_test};

#[test]
fn the_menu_undoes_and_redoes_one_step_in_the_focused_editor_only() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let files = [("left.txt", "left"), ("right.txt", "right")];
    let mut h = split(dir.path(), files, false)?;
    for (name, text) in files {
        click_source(&mut h, name);
        // Each pause leaves an undo point of its own.
        brackets::select(&mut h, name, text.len(), text.len());
        for text in [" one", " two"] {
            type_text(&mut h, text);
            h.run_steps(90);
        }
    }
    let mut choose = |action| {
        choose_for_test(h.state_mut(), action);
        h.run_steps(3);
        texts(&h).map(str::to_owned)
    };
    let left = "left one two";
    assert_eq!(choose(Action::Undo), [left, "right one"]);
    assert_eq!(choose(Action::Undo), [left, "right"]);
    assert_eq!(choose(Action::Redo), [left, "right one"]);
    Ok(())
}

#[test]
fn a_click_in_the_editor_takes_the_undo_of_files_from_the_explorer() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = split(
        dir.path(),
        [("left.txt", "left"), ("right.txt", "right")],
        false,
    )?;
    let app = h.state_mut();
    let project = app.workspace.clone().unwrap();
    fs::write(project.join("before"), "")?;
    app.right_sidebar_open = true;
    app.activity = crate::right_sidebar::Activity::Explorer;
    app.change_entry(crate::sidebar::Prompt::Rename {
        workspace: project.clone(),
        path: "before".into(),
        name: "after".into(),
    })?;
    app.tree_keys = true;
    h.run_steps(3);
    let allowed = |h: &Window| State::read(h.state(), &h.ctx).allowed(Action::Undo);
    assert!(allowed(&h));
    click_source(&mut h, "right.txt");
    assert!(allowed(&h));
    // The editor lets go of the keyboard, as when its tab closes.
    h.ctx.memory_mut(|m| m.stop_text_input());
    h.run_steps(3);
    assert!(!allowed(&h));
    command(&mut h, Key::Z);
    assert!(project.join("after").exists());
    Ok(())
}
