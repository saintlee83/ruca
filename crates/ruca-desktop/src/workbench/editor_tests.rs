//! Drive both file panes through the same pointer and keyboard path as the window.
use super::*;
use crate::{configure_style, tabs::Tabs};
use egui::{Event, Key, Modifiers, accesskit::Role};
use egui_kittest::{Harness, kittest::Queryable};
use std::{fs, io};

type Window = Harness<'static, Desktop>;

fn split(root: &Path, files: [(&str, &str); 2], down: bool) -> io::Result<Window> {
    let project = root.join("project");
    fs::create_dir_all(&project)?;
    let store = ruca_workspace::Store::new(root.join("state"));
    store.add(&project)?;
    let mut app = Desktop::new(store)?;
    let path = app.workspace.clone().unwrap();
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    app.settings.autosave = false;
    app.settings.final_newline = false;
    app.settings.format_on_save = false;
    let mut tabs = Tabs::default();
    for (name, contents) in files {
        fs::write(path.join(name), contents)?;
        app.explorer.as_mut().unwrap().preview(name.into())?;
        tabs.reveal(Tab::File(name.into()));
    }
    app.benches.insert(path.clone(), tabs);
    let mut h = Harness::builder()
        .with_size(egui::vec2(1560., 900.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    h.run_steps(3);
    h.state_mut()
        .benches
        .get_mut(&path)
        .unwrap()
        .move_to_group(1, true, down, false);
    h.run_steps(4);
    Ok(h)
}

fn source(h: &Window, name: &str) -> egui::Response {
    let workspace = h.state().workspace.as_ref().unwrap();
    h.ctx
        .read_response(editor_view::id(workspace, Path::new(name)).with("source"))
        .unwrap_or_else(|| panic!("missing source editor for {name}"))
}

fn click_source(h: &mut Window, name: &str) {
    let pos = source(h, name).interact_rect.left_top() + vec2(75., 15.);
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerMoved(pos));
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
        let explorer = h.state().explorer.as_ref().unwrap();
        assert_eq!(explorer.documents[explorer.active].path, Path::new(name));
    }
    h.run_steps(2);
    assert!(
        source(h, name).has_focus(),
        "{name} did not get the keyboard"
    );
}

fn type_text(h: &mut Window, text: &str) {
    h.input_mut().events.push(Event::Text(text.into()));
    h.run_steps(2);
}

fn command(h: &mut Window, key: Key) {
    h.key_press_modifiers(Modifiers::COMMAND, key);
    h.run_steps(2);
}

fn texts(h: &Window) -> [&str; 2] {
    let docs = &h.state().explorer.as_ref().unwrap().documents;
    [&docs[0].text, &docs[1].text]
}

#[test]
fn both_sources_are_visible_and_clicking_a_pane_edits_and_saves_only_its_file() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = split(
        temp.path(),
        [("a.txt", "first"), ("b.txt", "second")],
        false,
    )?;
    let folder = h.state().workspace.clone().unwrap();
    for name in ["a.txt", "b.txt"] {
        h.get_by_role_and_label(Role::MultilineTextInput, name);
    }
    assert!(source(&h, "a.txt").rect.left() < source(&h, "b.txt").rect.left());
    click_source(&mut h, "a.txt");
    command(&mut h, Key::A);
    type_text(&mut h, "왼쪽");
    assert_eq!(texts(&h), ["왼쪽", "second"]);
    click_source(&mut h, "b.txt");
    command(&mut h, Key::A);
    type_text(&mut h, "오른쪽");
    assert_eq!(texts(&h), ["왼쪽", "오른쪽"]);

    // The right pane draws first. Neither its shortcuts nor its status may win.
    click_source(&mut h, "a.txt");
    command(&mut h, Key::S);
    assert_eq!(fs::read_to_string(folder.join("a.txt"))?, "왼쪽");
    assert_eq!(fs::read_to_string(folder.join("b.txt"))?, "second");
    h.get_all_by_role_and_label(Role::Button, "Save")
        .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap()
        .click();
    h.run_steps(4);
    assert_eq!(fs::read_to_string(folder.join("b.txt"))?, "오른쪽");
    assert!(!h.state().has_edits());
    Ok(())
}

#[test]
fn find_and_replace_stay_with_each_visible_editor() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = split(
        temp.path(),
        [("a.txt", "abc abc"), ("b.txt", "abc xyz")],
        false,
    )?;
    click_source(&mut h, "a.txt");
    command(&mut h, Key::F);
    type_text(&mut h, "abc");
    h.get_by_label("2 found");
    find::SEARCHES.set(0);
    h.run_steps(2);
    assert_eq!(find::SEARCHES.get(), 0, "nothing changed");
    h.state_mut().find.as_mut().unwrap().replacement = "first".into();

    click_source(&mut h, "b.txt");
    assert!(h.state().find.is_none());
    command(&mut h, Key::F);
    type_text(&mut h, "xyz");
    h.get_by_label("1 found");
    h.get_by_label("2 found");
    h.state_mut().find.as_mut().unwrap().replacement = "second".into();
    h.run_steps(2);
    h.get_all_by_role_and_label(Role::Button, "Replace all")
        .min_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap()
        .click();
    h.run_steps(3);
    assert_eq!(texts(&h), ["first first", "abc xyz"]);
    assert_eq!(h.state().find.as_ref().unwrap().query, "abc");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.state().find.is_none());
    h.get_by_label("1 found");
    click_source(&mut h, "b.txt");
    assert_eq!(h.state().find.as_ref().unwrap().query, "xyz");
    h.get_by_role_and_label(Role::Button, "Replace all").click();
    h.run_steps(3);
    assert_eq!(texts(&h), ["first first", "abc second"]);
    Ok(())
}

#[test]
fn scrolling_the_background_file_preserves_the_front_and_both_viewports() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let long = "line with content\n".repeat(220);
    let mut h = split(temp.path(), [("a.txt", &long), ("b.txt", &long)], false)?;
    let a = source(&h, "a.txt");
    let b = source(&h, "b.txt");
    h.input_mut()
        .events
        .push(Event::PointerMoved(a.interact_rect.center()));
    h.input_mut().events.push(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0., -320.),
        modifiers: Default::default(),
    });
    h.run_steps(16);
    let scrolled = source(&h, "a.txt").rect.top();
    assert!(scrolled < a.rect.top() - 100.);
    assert_eq!(source(&h, "b.txt").rect.top(), b.rect.top());
    assert_eq!(h.state().explorer.as_ref().unwrap().active, 1);
    click_source(&mut h, "a.txt");
    click_source(&mut h, "b.txt");
    assert!((source(&h, "a.txt").rect.top() - scrolled).abs() < 2.);
    assert_eq!(source(&h, "b.txt").rect.top(), b.rect.top());
    // Compare each text origin with its own viewport, including egui's clip margin.
    let before = source(&h, "a.txt");
    let initial_offset = before.interact_rect.top() - before.rect.top();
    let path = h.state().workspace.clone().unwrap();
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.move_to_group(0, true, false, false);
    assert!(tabs.group.is_none());
    h.run_steps(4);
    let joined = source(&h, "a.txt");
    let offset = joined.interact_rect.top() - joined.rect.top();
    assert!(
        (offset - initial_offset).abs() < 2.,
        "scroll offset changed on group collapse from {initial_offset} to {offset}"
    );
    Ok(())
}

#[test]
fn keyboard_switches_restore_the_right_selection_and_markdown_preview() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = split(
        temp.path(),
        [("a.md", "# Alpha"), ("b.md", "# Beta")],
        false,
    )?;
    let path = h.state().workspace.clone().unwrap();
    click_source(&mut h, "a.md");
    command(&mut h, Key::A);
    h.state_mut().benches.get_mut(&path).unwrap().focus(1);
    type_text(&mut h, "!");
    assert_eq!(texts(&h), ["# Alpha", "# Beta!"]);
    h.state_mut().benches.get_mut(&path).unwrap().focus(0);
    type_text(&mut h, "# Edited");
    assert_eq!(texts(&h), ["# Edited", "# Beta!"]);
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::V);
    h.run_steps(3);
    assert!(h.state().previews.contains(Path::new("a.md")));
    assert!(!h.state().previews.contains(Path::new("b.md")));
    command(&mut h, Key::S);
    assert_eq!(fs::read_to_string(path.join("a.md"))?, "# Edited");
    assert_eq!(fs::read_to_string(path.join("b.md"))?, "# Beta");
    Ok(())
}

#[test]
fn reloading_a_stacked_file_does_not_prompt_for_the_other_files_edits() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = split(temp.path(), [("a.txt", "first"), ("b.txt", "second")], true)?;
    let path = h.state().workspace.clone().unwrap();
    assert!(source(&h, "a.txt").rect.top() < source(&h, "b.txt").rect.top());
    click_source(&mut h, "b.txt");
    click_source(&mut h, "a.txt");
    command(&mut h, Key::A);
    type_text(&mut h, "keep this draft");
    fs::write(path.join("b.txt"), "on disk")?;
    h.get_all_by_role_and_label(Role::Button, "Reload")
        .max_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .unwrap()
        .click();
    h.run_steps(4);
    assert!(h.query_by_label("Unsaved Changes").is_none());
    assert_eq!(texts(&h), ["keep this draft", "on disk"]);
    assert_eq!(fs::read_to_string(path.join("a.txt"))?, "first");
    assert_eq!(h.state().explorer.as_ref().unwrap().active, 1);
    Ok(())
}

mod changes_mode;
mod disk_change;
mod edit_from_diff;
mod find_everywhere;
mod find_keys;

mod preview_find;
mod preview_links;
mod preview_notes;
mod preview_sections;

mod folding;
mod front_matter;

mod brackets;
mod go_to_line;
mod large;
mod line_keys;
mod look;
mod menu_undo;
mod note_links;
mod note_pictures;
mod still;
mod symbols;
mod typing;
mod typography;
mod word_wrap;
