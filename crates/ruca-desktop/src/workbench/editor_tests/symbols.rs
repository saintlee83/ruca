use super::{brackets::select, *};
use crate::{
    job::calm::settle,
    text_menu::tests::{choose, right_click},
};

fn caret(h: &Window, name: &str) -> usize {
    let field = source(h, name);
    assert!(field.has_focus(), "{name}");
    let state = egui::TextEdit::load_state(&h.ctx, field.id).unwrap();
    state.cursor.char_range().unwrap().primary.index
}

fn front(h: &Window, name: &str) {
    assert_eq!(
        h.state().front_editor().map(|(path, _)| path),
        Some(Path::new(name))
    );
    assert!(h.state().quick_open.is_none());
}

#[test]
fn f12_and_back_navigate_between_split_unsaved_editors() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = split(
        dir.path(),
        [("lib.rs", "fn old() {}"), ("main.rs", "fn main() {}")],
        false,
    )?;
    let target = "// 한글\n/* 가 */ pub fn 읽기() {}";
    let caller = "fn main() { 읽기(); }";
    for (name, source) in [("lib.rs", target), ("main.rs", caller)] {
        click_source(&mut h, name);
        command(&mut h, Key::A);
        type_text(&mut h, source);
    }
    let original = 13;
    select(&mut h, "main.rs", original, original);
    h.key_press(Key::F12);
    settle(&mut h);
    front(&h, "lib.rs");
    assert_eq!(
        caret(&h, "lib.rs"),
        target.split_once('읽').unwrap().0.chars().count()
    );
    assert!(h.state().palette_lists(&h.ctx, Command::SymbolBack));
    h.key_press_modifiers(Modifiers::SHIFT, Key::F12);
    settle(&mut h);
    front(&h, "main.rs");
    assert_eq!(caret(&h, "main.rs"), original);
    assert_eq!(texts(&h), [target, caller]);
    assert!(h.state().has_edits());
    assert!(!h.state().palette_lists(&h.ctx, Command::SymbolBack));
    let root = h.state().workspace.as_ref().unwrap();
    assert_eq!(fs::read_to_string(root.join("lib.rs"))?, "fn old() {}");
    Ok(())
}

#[test]
fn symbol_back_follows_explorer_renames_even_when_the_old_path_is_reused() -> io::Result<()> {
    for (file, from, name, expected) in [
        ("a.rs", "a.rs", "renamed.rs", "renamed.rs"),
        ("src/a.rs", "src", "lib", "lib/a.rs"),
    ] {
        let dir = tempfile::tempdir()?;
        fs::create_dir_all(dir.path().join("project/src"))?;
        let caller = "fn caller() {\n    target();\n}";
        let mut h = split(
            dir.path(),
            [("b.rs", "pub fn target() {}"), (file, caller)],
            false,
        )?;
        let root = h.state().workspace.clone().unwrap();
        click_source(&mut h, file);
        let original = caller.find("target").unwrap() + 1;
        select(&mut h, file, original, original);
        if file == from {
            h.key_press(Key::F12);
        } else {
            command(&mut h, Key::P);
            type_text(&mut h, "#target");
            settle(&mut h);
            h.get_by_label("target");
            h.key_press(Key::Enter);
        }
        settle(&mut h);
        front(&h, "b.rs");
        h.state_mut().change_entry(crate::sidebar::Prompt::Rename {
            workspace: root.clone(),
            path: from.into(),
            name: name.into(),
        })?;
        fs::create_dir_all(root.join("src"))?;
        fs::write(root.join(file), "fn unrelated() {}")?;
        settle(&mut h);
        click_source(&mut h, "b.rs");
        h.key_press_modifiers(Modifiers::SHIFT, Key::F12);
        settle(&mut h);
        front(&h, expected);
        assert_eq!(caret(&h, expected), original);
        assert!(h.state().symbol_history.is_empty());
    }
    Ok(())
}

#[test]
fn command_click_and_the_text_menu_follow_the_clicked_name_only() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let code = "perform();\nfunction perform() {}\n";
    let mut h = split(
        dir.path(),
        [("left.txt", "idle"), ("right.js", code)],
        false,
    )?;
    click_source(&mut h, "right.js");
    select(&mut h, "right.js", 5, 5);
    let pos = h.output().platform_output.ime.unwrap().cursor_rect.center() + vec2(2., 0.);
    for modifiers in [Modifiers::NONE, Modifiers::COMMAND] {
        for pressed in [true, false] {
            h.input_mut().events.extend([
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers,
                },
            ]);
            h.run_steps(1);
        }
        settle(&mut h);
        front(&h, "right.js");
        let expected = if modifiers.command {
            code.rfind("perform").unwrap()
        } else {
            5
        };
        assert_eq!(caret(&h, "right.js"), expected, "{modifiers:?}");
    }
    // With a selection the editor opens its own menu. Both follow the actual right click.
    for (start, end) in [(0, 10), (5, 5)] {
        select(&mut h, "right.js", start, end);
        right_click(&mut h, pos);
        assert_eq!(h.query_by_label("Add to chat").is_some(), start != end);
        choose(&mut h, "Go to Definition");
        settle(&mut h);
        front(&h, "right.js");
        assert_eq!(caret(&h, "right.js"), code.rfind("perform").unwrap());
    }
    assert!(!h.state().has_edits());
    click_source(&mut h, "left.txt");
    assert!(!h.state().palette_lists(&h.ctx, Command::GoToDefinition));
    h.key_press(Key::F12);
    settle(&mut h);
    front(&h, "left.txt");
    Ok(())
}

#[test]
fn ambiguous_definitions_wait_for_a_choice_and_hash_search_can_cross_languages() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = split(
        dir.path(),
        [("a.rs", "fn run() {}"), ("b.rs", "fn b() { run(); }")],
        false,
    )?;
    let root = h.state().workspace.clone().unwrap();
    fs::write(root.join("c.rs"), "// second\nfn run() {}")?;
    fs::write(root.join("create.py"), "# example\ndef long_name(): pass\n")?;
    click_source(&mut h, "b.rs");
    select(&mut h, "b.rs", 10, 10);
    let ctx = h.ctx.clone();
    h.state_mut().run_listed(&ctx, Command::GoToDefinition);
    settle(&mut h);
    assert_eq!(h.state().quick_open.as_ref().unwrap().query, "#run");
    assert_eq!(h.query_all_by_label("run").count(), 2);
    h.key_press(Key::ArrowDown);
    h.run_steps(2);
    h.key_press(Key::Enter);
    settle(&mut h);
    front(&h, "c.rs");
    assert_eq!(caret(&h, "c.rs"), 13);

    command(&mut h, Key::P);
    type_text(&mut h, "#lngnm");
    settle(&mut h);
    h.get_by_label("long_name");
    h.key_press(Key::Enter);
    settle(&mut h);
    front(&h, "create.py");
    assert_eq!(caret(&h, "create.py"), 14);
    Ok(())
}

#[test]
fn escape_and_non_code_never_follow_an_unrelated_name() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = split(
        dir.path(),
        [
            ("lib.rs", "fn launch() {}"),
            ("main.rs", "// launch()\nfn main() { missing(); }"),
        ],
        false,
    )?;
    click_source(&mut h, "main.rs");
    for (at, message) in [
        (5, "Place the cursor on a name in code."),
        (26, "No definition found in this workspace."),
    ] {
        select(&mut h, "main.rs", at, at);
        h.key_press(Key::F12);
        settle(&mut h);
        h.get_by_label(message);
        h.key_press(Key::Escape);
        settle(&mut h);
        front(&h, "main.rs");
        click_source(&mut h, "main.rs");
    }
    command(&mut h, Key::P);
    type_text(&mut h, "#launch");
    h.key_press(Key::Escape);
    settle(&mut h);
    front(&h, "main.rs");
    assert!(h.state().symbol_history.is_empty());
    Ok(())
}

#[test]
fn symbol_search_refreshes_after_a_reload_and_drops_results_when_the_prefix_is_removed()
-> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = split(
        dir.path(),
        [("items.py", "def item(): pass"), ("caller.py", "item()")],
        false,
    )?;
    click_source(&mut h, "caller.py");
    command(&mut h, Key::P);
    type_text(&mut h, "#item");
    settle(&mut h);
    h.get_by_label("item");
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.documents[0].text = "def replacement(): pass".into();
    settle(&mut h);
    h.get_by_label("No symbol matches.");
    h.key_press(Key::Enter);
    settle(&mut h);
    assert!(h.state().quick_open.is_some());
    command(&mut h, Key::A);
    type_text(&mut h, "items.py:1:2");
    settle(&mut h);
    h.key_press(Key::Enter);
    settle(&mut h);
    front(&h, "items.py");
    assert_eq!(caret(&h, "items.py"), 1);
    assert!(h.state().symbol_history.is_empty());
    Ok(())
}
