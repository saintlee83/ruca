use super::*;
use crate::{Store, shortcuts::Command, tests::window};
use egui::{Event, ImeEvent};
use egui_kittest::{Harness, kittest::Queryable};
use std::{fs, io, path::Path};

type Window = Harness<'static, Desktop>;

fn tabs(h: &Window) -> &Tabs {
    &h.state().benches[h.state().workspace.as_ref().unwrap()]
}

fn setup_chat(root: &Path) -> io::Result<Window> {
    let mut h = window(root)?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    app.open_chat_draft(path);
    h.run_steps(4);
    Ok(h)
}

fn type_text(h: &mut Window, text: &str) {
    h.input_mut().events.push(Event::Text(text.to_owned()));
    h.run_steps(2);
}

fn key(h: &mut Window, key: Key) {
    h.key_press(key);
    h.run_steps(3);
}

fn double_click(h: &mut Window, label: &str) {
    // The harness defaults to 250 ms between frames. Issue both clicks together.
    let pos = h
        .get_by_role_and_label(egui::accesskit::Role::Button, label)
        .rect()
        .center();
    h.input_mut().events.push(Event::PointerMoved(pos));
    for pressed in [true, false, true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    h.run_steps(4);
}

fn title(h: &Window) -> String {
    tabs(h).title(tabs(h).front)
}

fn edit(h: &Window) -> &TabRename {
    let edit = tabs(h).renaming.as_ref().expect("inline rename");
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(edit.id));
    edit
}

fn via_shortcut(h: &mut Window) {
    if cfg!(target_os = "macos") {
        h.key_press_modifiers(Modifiers::COMMAND, Key::R);
    } else {
        let ctx = h.ctx.clone();
        h.state_mut().run_command(&ctx, Command::RenameTab);
    }
    h.run_steps(4);
}

#[test]
fn double_click_and_keyboard_edit_the_chat_tab_without_changing_the_draft() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = setup_chat(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let Tab::Draft(id) = *h.state().front_tab().unwrap() else {
        unreachable!()
    };
    let composer = tabs(&h).chat_drafts[&id].composer_input.unwrap();
    type_text(&mut h, "unsent");
    let initial = title(&h);
    double_click(&mut h, &initial);
    let field = edit(&h).id;
    let input = h.ctx.read_response(field).unwrap();
    assert!(
        h.get_by_label(&initial)
            .rect()
            .contains(input.rect.center())
    );
    assert_eq!(edit(&h).value, initial);
    type_text(&mut h, "  테스트  ");
    assert_eq!(edit(&h).value, "  테스트  ");
    key(&mut h, Key::Enter);
    assert!(tabs(&h).renaming.is_none());
    assert_eq!(title(&h), "테스트");
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(composer));
    assert_eq!(tabs(&h).chat_drafts[&id].composer(), "unsent");

    via_shortcut(&mut h);
    assert_eq!(edit(&h).value, "테스트");
    type_text(&mut h, "discard");
    key(&mut h, Key::Escape);
    assert_eq!(title(&h), "테스트");
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(composer));
    let ctx = h.ctx.clone();
    let bench = h.state_mut().benches.get_mut(&path).unwrap();
    bench.move_tab(bench.front, 1);
    bench.move_to_group(bench.front, true, false, false);
    h.run_steps(4);
    assert_eq!(title(&h), "테스트");
    h.state_mut().save_state(&ctx);
    let restored = Desktop::new(Store::new(root.path().join("state")))?;
    let strip = &restored.benches[&path];
    assert_eq!(strip.title(strip.front), "테스트");
    assert!(strip.in_group(strip.front));
    via_shortcut(&mut h);
    key(&mut h, Key::Backspace);
    key(&mut h, Key::Enter);
    assert_eq!(title(&h), initial);
    assert!(tabs(&h).titles.is_empty());
    Ok(())
}

#[test]
fn title_blur_commits_once_without_activating_a_background_tab() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = setup_chat(root.path())?;
    let initial = title(&h);
    let index = tabs(&h).front;
    h.get_by_label("Chat").click();
    h.run_steps(3);
    h.get_by_label(&initial).click_secondary();
    h.run_steps(3);
    h.get_by_label_contains("Change Title").click();
    h.run_steps(4);
    assert!(matches!(tabs(&h).front(), Some(Tab::Chat)));
    assert_eq!(edit(&h).initial, initial);
    type_text(&mut h, "incoming");
    h.get_by_label("Browser").click();
    h.run_steps(3);
    assert!(tabs(&h).renaming.is_none());
    assert_eq!(tabs(&h).title(index), "incoming");
    assert!(matches!(tabs(&h).front(), Some(Tab::Browser)));
    Ok(())
}

#[test]
fn composition_confirms_text_without_submitting_the_rename() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = setup_chat(root.path())?;
    via_shortcut(&mut h);
    h.input_mut().events.extend([
        Event::Ime(ImeEvent::Enabled),
        Event::Ime(ImeEvent::Preedit("ㅎ".into())),
    ]);
    h.run_steps(2);
    assert_eq!(edit(&h).value, "ㅎ");
    key(&mut h, Key::Escape);
    assert_eq!(edit(&h).value, "ㅎ");
    h.input_mut()
        .events
        .push(Event::Ime(ImeEvent::Commit("한".into())));
    key(&mut h, Key::Enter);
    assert_eq!(edit(&h).value, "한");
    assert!(tabs(&h).titles.is_empty());
    key(&mut h, Key::Enter);
    assert_eq!(title(&h), "한");
    Ok(())
}

#[test]
fn preview_promotes_before_filename_edit_and_move_keeps_its_group_and_unsaved_text()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    let old = "notes.test.rs";
    fs::write(path.join(old), "old text")?;
    app.explorer.as_mut().unwrap().preview(old.into())?;
    let strip = app.benches.get_mut(&path).unwrap();
    strip.reveal(Tab::File(old.into()));
    strip.move_to_group(strip.front, true, true, false);
    strip.preview = Some(old.into());
    strip
        .colors
        .insert(Tab::File(old.into()).key(), "red".into());
    h.run_steps(4);
    double_click(&mut h, old);
    assert!(tabs(&h).preview.is_none());
    assert!(tabs(&h).renaming.is_none());
    h.state_mut().explorer.as_mut().unwrap().documents[0]
        .text
        .push_str(" updated");
    h.run_steps(3);
    double_click(&mut h, old);
    assert_eq!(edit(&h).value, old);
    type_text(&mut h, "수정");
    assert_eq!(edit(&h).value, "수정.rs");
    key(&mut h, Key::Enter);
    let new = "수정.rs";
    assert!(tabs(&h).renaming.is_none());
    assert_eq!(title(&h), new);
    assert!(!path.join(old).exists());
    assert_eq!(fs::read_to_string(path.join(new))?, "old text");
    let doc = &h.state().explorer.as_ref().unwrap().documents[0];
    assert_eq!(doc.text, "old text updated");
    assert!(doc.dirty());
    assert!(tabs(&h).in_group(tabs(&h).front));
    assert_eq!(tabs(&h).colors[&Tab::File(new.into()).key()], "red");
    assert_eq!(
        h.ctx.memory(|m| m.focused()),
        Some(tabs(&h).editor_id(&path, Path::new(new)).with("source"))
    );
    Ok(())
}

#[test]
fn terminal_rename_keeps_pane_names_and_returns_to_the_same_split() -> io::Result<()> {
    use crate::{split::Split, terminal::Terminal};
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    let record = |name: &str| -> io::Result<Terminal> {
        // A failed launch gives the pane a local session without starting a shell.
        let old = app.sessions.list()?;
        assert!(app.sessions.start(&path, &[], &path).is_err());
        let now = app
            .sessions
            .list()?
            .into_iter()
            .find(|t| !old.iter().any(|o| o.id == t.id))
            .unwrap();
        let mut t = Terminal::attach(app.sessions.open(now.id)?)?;
        t.name = Some(name.to_owned());
        t.ended = true;
        Ok(t)
    };
    let first = record("Build")?;
    let second = record("Test")?;
    let (old, next) = (first.id(), second.id());
    let input = second.input_id();
    let split = Split::Branch {
        ratio: Default::default(),
        down: true,
        first: Box::new(Split::Leaf(first)),
        second: Box::new(Split::Leaf(second)),
    };
    let strip = app.benches.get_mut(&path).unwrap();
    strip.reveal(Tab::Terminal(split));
    h.run_steps(4);
    assert_eq!(title(&h), "Test");
    double_click(&mut h, "Test");
    assert_eq!(edit(&h).initial, "Test");
    type_text(&mut h, "Daily work");
    key(&mut h, Key::Enter);
    assert_eq!(title(&h), "Daily work");
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    let strip = h.state_mut().benches.get_mut(&path).unwrap();
    let pane = strip.remove_pane(strip.front, old).unwrap();
    assert_eq!(pane.name.as_deref(), Some("Build"));
    assert!(!strip.titles.contains_key(&old.to_string()));
    assert_eq!(strip.titles[&next.to_string()], "Daily work");
    h.run_steps(3);
    via_shortcut(&mut h);
    type_text(&mut h, "  ");
    key(&mut h, Key::Enter);
    assert_eq!(title(&h), "Test");
    assert!(tabs(&h).titles.is_empty());
    via_shortcut(&mut h);
    // The pane can update its own label while a tab rename field is open.
    h.state_mut()
        .benches
        .get_mut(&path)
        .unwrap()
        .terminals_mut()
        .next()
        .unwrap()
        .focused_mut()
        .name = Some("Finished".into());
    h.run_steps(3);
    assert_eq!(edit(&h).value, "Test");
    key(&mut h, Key::Enter);
    assert_eq!(title(&h), "Finished");
    assert!(tabs(&h).titles.is_empty());
    Ok(())
}

#[test]
fn filename_blur_keeps_its_source_and_refuses_an_external_replacement() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    app.right_sidebar_open = false;
    app.sidebar_open = false;
    fs::write(path.join(".env"), "original")?;
    app.explorer.as_mut().unwrap().preview(".env".into())?;
    app.benches
        .get_mut(&path)
        .unwrap()
        .reveal(Tab::File(".env".into()));
    h.run_steps(3);
    double_click(&mut h, ".env");
    type_text(&mut h, "notes.txt");
    assert_eq!(edit(&h).value, "notes.txt");
    h.get_by_label("Chat").click();
    h.run_steps(3);
    assert!(matches!(tabs(&h).front(), Some(Tab::Chat)));
    assert_eq!(fs::read_to_string(path.join("notes.txt"))?, "original");
    assert!(!path.join(".env").exists());

    h.get_by_label("notes.txt").click_secondary();
    h.run_steps(2);
    h.get_by_label("Rename").click();
    h.run_steps(3);
    type_text(&mut h, "changed");
    assert_eq!(edit(&h).value, "changed.txt");
    fs::rename(path.join("notes.txt"), path.join("backup.txt"))?;
    fs::write(path.join("notes.txt"), "replacement")?;
    h.state_mut().explorer.as_mut().unwrap().refresh()?;
    key(&mut h, Key::Enter);
    assert!(!path.join("changed.txt").exists());
    assert_eq!(fs::read_to_string(path.join("notes.txt"))?, "replacement");
    assert_eq!(fs::read_to_string(path.join("backup.txt"))?, "original");
    assert!(
        h.state()
            .error
            .as_deref()
            .is_some_and(|s| s.contains("file changed"))
    );
    Ok(())
}

#[test]
fn rename_cannot_take_the_name_of_a_deleted_but_open_document() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    let explorer = app.explorer.as_mut().unwrap();
    explorer.preview("notes".into())?;
    explorer.documents[0].text.push_str(" edited");
    fs::remove_file(path.join("notes"))?;
    fs::write(path.join("original"), "other")?;
    assert!(explorer.rename(Path::new("original"), "notes").is_err());
    assert_eq!(fs::read_to_string(path.join("original"))?, "other");
    assert!(!path.join("notes").exists());
    assert!(explorer.documents[0].dirty());
    Ok(())
}

#[test]
fn settings_dismisses_rename_and_returns_to_the_surviving_composer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = setup_chat(root.path())?;
    let target = h.ctx.memory(|m| m.focused()).unwrap();
    via_shortcut(&mut h);
    type_text(&mut h, "Before settings");
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, None);
    h.run_steps(4);
    assert_eq!(title(&h), "Before settings");
    assert!(tabs(&h).renaming.is_none());
    h.state_mut().open_settings(&ctx, None);
    h.run_steps(3);
    h.state_mut().close_settings(&ctx);
    h.run_steps(3);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(target));
    Ok(())
}

#[test]
fn keyboard_tab_switch_finishes_the_previous_editor() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = setup_chat(root.path())?;
    let key = tabs(&h).front().unwrap().key();
    via_shortcut(&mut h);
    type_text(&mut h, "Ready");
    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, Command::NextTab);
    h.run_steps(3);
    assert_ne!(tabs(&h).front().unwrap().key(), key);
    assert!(tabs(&h).renaming.is_none());
    assert_eq!(tabs(&h).titles[&key], "Ready");
    Ok(())
}

#[test]
fn context_rename_promotes_the_preview_before_the_next_file_opens() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    app.right_sidebar_open = false;
    fs::write(path.join("preview.rs"), "draft")?;
    app.open_document_in_group("preview.rs".into(), false, true, false);
    h.run_steps(3);
    assert_eq!(tabs(&h).preview.as_deref(), Some(Path::new("preview.rs")));
    h.get_by_role_and_label(egui::accesskit::Role::Button, "preview.rs")
        .click_secondary();
    h.run_steps(3);
    h.get_by_label("Rename").click();
    h.run_steps(3);
    assert_eq!(edit(&h).value, "preview.rs");
    assert!(tabs(&h).preview.is_none());
    type_text(&mut h, "kept");
    key(&mut h, Key::Enter);
    h.state_mut()
        .open_document_in_group("notes".into(), false, true, false);
    h.run_steps(3);
    assert!(tabs(&h).index_of("file:kept.rs").is_some());
    assert_eq!(tabs(&h).preview.as_deref(), Some(Path::new("notes")));
    Ok(())
}

#[test]
fn settings_returns_to_the_new_editor_key_after_unmounting_a_filename_edit() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    app.right_sidebar_open = false;
    app.open_document_in_group("notes".into(), false, false, false);
    h.run_steps(4);
    double_click(&mut h, "notes");
    type_text(&mut h, "renamed.txt");
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, None);
    h.run_steps(4);
    assert_eq!(title(&h), "renamed.txt");
    h.state_mut().open_settings(&ctx, None);
    h.run_steps(3);
    h.state_mut().close_settings(&ctx);
    h.run_steps(4);
    let input = tabs(&h)
        .editor_id(&path, Path::new("renamed.txt"))
        .with("source");
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    Ok(())
}
