use super::{brackets::select, *};
use crate::shortcuts::Command;

fn caret(h: &Window, name: &str) -> usize {
    let state = egui::TextEdit::load_state(&h.ctx, source(h, name).id).unwrap();
    let range = state.cursor.char_range().unwrap();
    assert!(range.is_empty());
    range.primary.index
}

fn go(h: &mut Window, query: &str) {
    h.key_press_modifiers(Modifiers::CTRL, Key::G);
    h.run_steps(3);
    type_text(h, query);
}

#[test]
fn ctrl_g_goes_to_a_line_and_column_and_opens_the_fold_it_is_in() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let block = "fn 이름() {\n    한글();\n}\n";
    let code = block.repeat(200);
    let mut h = split(
        dir.path(),
        [("left.txt", "idle"), ("code.rs", &code)],
        false,
    )?;
    click_source(&mut h, "code.rs");
    select(&mut h, "code.rs", 0, 0);
    h.get_by_role_and_label(Role::Button, "Fold line 1").click();
    h.run_steps(4);
    let place = |line: usize, column: usize| {
        let before = code.split_inclusive('\n').take(line - 1);
        before.map(|line| line.chars().count()).sum::<usize>() + column - 1
    };

    // Go to file leaves its cursor at the start of the field they share.
    command(&mut h, Key::P);
    h.key_press(Key::Escape);
    h.run_steps(3);
    h.key_press_modifiers(Modifiers::CTRL, Key::G);
    h.run_steps(3);
    h.get_by_label("Type a line number to go to (from 1 to 601).");
    type_text(&mut h, "2");
    h.get_by_label("Press 'Enter' to go to line 2");
    type_text(&mut h, ":6");
    h.get_by_label("Press 'Enter' to go to line 2 at column 6.");
    h.key_press(Key::Enter);
    h.run_steps(5);
    assert!(h.state().quick_open.is_none());
    assert!(source(&h, "code.rs").has_focus());
    h.get_by_role_and_label(Role::Button, "Fold line 1");
    assert_eq!(caret(&h, "code.rs"), place(2, 6));
    // The cursor stands where the next letter goes.
    type_text(&mut h, "x");
    assert!(texts(&h)[1].starts_with("fn 이름() {\n    한x글();\n"));
    command(&mut h, Key::Z);

    // A line far below comes to the middle.
    go(&mut h, "302");
    h.key_press(Key::Enter);
    h.run_steps(24);
    assert_eq!(caret(&h, "code.rs"), place(302, 1));
    let field = source(&h, "code.rs");
    let row = field.rect.height() / 601.;
    let middle = field.rect.top() + 301.5 * row;
    let view = field.interact_rect;
    assert!(
        (middle - view.center().y).abs() < 3. * row,
        "{middle} in {view:?}"
    );

    // Behind the last line and the end of a line is what comes last.
    go(&mut h, "9999:9999");
    h.get_by_label("Press 'Enter' to go to line 601 at column 1.");
    h.key_press(Key::Enter);
    h.run_steps(5);
    assert_eq!(caret(&h, "code.rs"), code.chars().count());
    go(&mut h, "3,50");
    h.get_by_label("Press 'Enter' to go to line 3 at column 2.");
    // Escape leaves everything as it was.
    h.key_press(Key::Escape);
    h.run_steps(4);
    assert!(h.state().quick_open.is_none());
    assert_eq!(caret(&h, "code.rs"), code.chars().count());
    assert!(!h.state().has_edits());

    // The Find bar has always had it, for lines. More than that is text to look for.
    command(&mut h, Key::F);
    type_text(&mut h, ":5");
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert_eq!(caret(&h, "code.rs"), place(5, 1));
    type_text(&mut h, ":7");
    h.get_by_label("No results");
    // Its keys are the editor's in the Find bar, too.
    go(&mut h, "4");
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert_eq!(caret(&h, "code.rs"), place(4, 1));
    Ok(())
}

#[test]
fn go_to_line_leaves_a_markdown_preview_and_needs_an_editor() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let files = [("left.txt", "idle"), ("read.md", "# One\n\nTwo\n")];
    let mut h = split(dir.path(), files, false)?;
    click_source(&mut h, "read.md");
    h.state_mut().previews.insert("read.md".into());
    h.run_steps(3);
    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, Command::GoToLine);
    h.run_steps(3);
    type_text(&mut h, "3:2");
    h.key_press(Key::Enter);
    h.run_steps(5);
    assert!(h.state().previews.is_empty());
    assert_eq!(caret(&h, "read.md"), 8);

    // The palette has the command only where the editor can be seen.
    for (page, count) in [(Page::Automations, 0), (Page::Workbench, 1)] {
        h.state_mut().page = page;
        h.state_mut().palette = Some("line/column".into());
        h.run_steps(3);
        let listed = h.query_all_by_label("Go to line/column").count();
        assert_eq!(listed, count);
        h.state_mut().palette = None;
        h.run_steps(2);
    }

    // In any other field the keys are not the editor's.
    h.state_mut().run_command(&ctx, Command::Search);
    h.run_steps(4);
    let field = h.ctx.memory(|m| m.focused()).unwrap();
    assert!(egui::TextEdit::load_state(&h.ctx, field).is_some());
    assert_ne!(field, source(&h, "read.md").id);
    h.key_press_modifiers(Modifiers::CTRL, Key::G);
    h.run_steps(3);
    assert!(h.state().quick_open.is_none());

    let app = h.state_mut();
    app.explorer.as_mut().unwrap().documents.clear();
    app.benches.clear();
    h.run_steps(2);
    h.state_mut().run_command(&ctx, Command::GoToLine);
    assert!(h.state().quick_open.is_none());
    h.state_mut().run_command(&ctx, Command::QuickOpen);
    h.run_steps(2);
    type_text(&mut h, ":3");
    h.get_by_label("Open a text editor first to go to a line.");
    Ok(())
}
