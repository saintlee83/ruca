use super::*;
use crate::app_menu::{Action, choose_for_test};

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
