use super::*;
use crate::tests::window;
use egui::{Event, Key, Modifiers};
use egui_kittest::{Harness, kittest::Queryable};
use std::fs;

fn send(h: &mut Harness<'_, Desktop>, text: &str) {
    h.input_mut().events.push(Event::Text(text.into()));
    h.run_steps(2);
}

fn create(h: &mut Harness<'_, Desktop>) {
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::M);
    h.run_steps(3);
}

fn close(app: &mut Desktop, workspace: &Path) {
    let front = app.benches[workspace].front;
    app.close_tab(workspace, front);
}

#[test]
fn creates_in_the_focused_group_with_collision_safe_names_and_edit_focus() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    fs::write(workspace.join("untitled.md"), "existing")?;
    fs::create_dir(workspace.join("untitled-2.md"))?;
    h.state_mut().settings.markdown_view = "preview".into();
    h.state_mut().settings.preview_tabs = true;
    let tabs = h.state_mut().benches.get_mut(&workspace).unwrap();
    tabs.move_to_group(1, true, false, false);
    create(&mut h);
    let tabs = &h.state().benches[&workspace];
    assert!(tabs.in_group(tabs.front));
    assert_eq!(tabs.preview, None);
    assert!(matches!(tabs.front(), Some(Tab::File(path)) if path == Path::new("untitled-3.md")));
    assert!(h.state().previews.is_empty());
    send(&mut h, "# 한글");
    assert_eq!(
        h.state().explorer.as_ref().unwrap().documents[0].text,
        "# 한글"
    );
    create(&mut h);
    let tabs = &h.state().benches[&workspace];
    assert!(tabs.in_group(tabs.front));
    assert!(matches!(tabs.front(), Some(Tab::File(path)) if path == Path::new("untitled-4.md")));
    assert_eq!(h.state().explorer.as_ref().unwrap().documents.len(), 2);
    assert_eq!(
        fs::read_to_string(workspace.join("untitled.md"))?,
        "existing"
    );
    close(h.state_mut(), &workspace);
    assert!(!workspace.join("untitled-4.md").exists());
    assert!(workspace.join("untitled-3.md").is_file());
    Ok(())
}

#[test]
fn first_save_names_the_note_and_preserves_the_split_and_the_existing_target() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    fs::write(workspace.join("taken.md"), "existing")?;
    h.state_mut()
        .benches
        .get_mut(&workspace)
        .unwrap()
        .move_to_group(1, true, false, false);
    create(&mut h);
    send(&mut h, "draft");
    h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    h.run_steps(3);
    h.get_by_label("Save as");
    send(&mut h, "taken");
    h.key_press(Key::Enter);
    h.run_steps(3);
    let error = h.get_by_label("A file with that name already exists.");
    let place = error.rect();
    // The dialog stays as high as it is.
    h.run_steps(5);
    let error = h.get_by_label("A file with that name already exists.");
    assert_eq!(error.rect(), place);
    assert_eq!(fs::read_to_string(workspace.join("taken.md"))?, "existing");
    assert!(h.state().has_edits());
    // The name can be changed at once, and Enter on another control is that one's.
    assert!(h.ctx.wants_keyboard_input());
    send(&mut h, "free");
    h.get_by_label("Cancel").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(h.state().markdown_dialog.is_none());
    assert!(!workspace.join("free.md").exists());
    assert!(h.state().has_edits());
    h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    h.run_steps(3);
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().has_edits());
    h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    h.run_steps(3);
    send(&mut h, "회의록");
    crate::tests::end_syllable(&mut h);
    assert!(h.state().markdown_dialog.is_some());
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(!workspace.join("untitled.md").exists());
    assert_eq!(fs::read_to_string(workspace.join("회의록한.md"))?, "draft");
    let tabs = &h.state().benches[&workspace];
    assert!(tabs.in_group(tabs.front));
    assert_eq!(tabs.group_fronts().unwrap().1, tabs.front);
    assert!(tabs.untitled.is_empty());
    close(h.state_mut(), &workspace);
    assert!(workspace.join("회의록한.md").is_file());
    Ok(())
}

#[test]
fn template_selection_can_cancel_search_and_keep_even_an_empty_template() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    let templates = workspace.join(".orca/templates");
    fs::create_dir_all(templates.join("team"))?;
    fs::create_dir_all(templates.join(".git"))?;
    fs::create_dir_all(templates.join("node_modules"))?;
    fs::write(
        templates.join("team/meeting-notes.mdx"),
        "# {{ title }}\n{{filename}}\n{{unknown}}",
    )?;
    fs::write(templates.join("blank.markdown"), "")?;
    fs::write(templates.join(".git/private.md"), "ignored")?;
    fs::write(templates.join("node_modules/readme.md"), "ignored")?;
    let items = templates::list(&h.state().explorer.as_ref().unwrap().root)?;
    assert_eq!(
        items.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(),
        ["Blank", "Meeting notes"]
    );
    create(&mut h);
    h.get_by_label("Blank Markdown untitled.md");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(!workspace.join("untitled.md").exists());
    create(&mut h);
    h.get_by_label("Cancel").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(h.state().markdown_dialog.is_none());
    assert!(!workspace.join("untitled.md").exists());
    create(&mut h);
    send(&mut h, "meeting");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(
        fs::read_to_string(workspace.join("untitled.md"))?,
        "# Untitled\nuntitled.md\n{{unknown}}"
    );
    close(h.state_mut(), &workspace);
    assert!(workspace.join("untitled.md").exists());
    create(&mut h);
    h.get_by_label("Blank blank.markdown").click();
    h.run_steps(3);
    close(h.state_mut(), &workspace);
    assert!(workspace.join("untitled-2.md").is_file());
    let now = "2026-12-17T09:05:00[Asia/Seoul]".parse().unwrap();
    let rendered = templates::render(
        "{{title}} {{ date }} {{time}} {{datetime}}",
        "untitled-2.md",
        &now,
    )?;
    assert_eq!(rendered, "Untitled 2 2026-12-17 09:05 2026-12-17 09:05");
    Ok(())
}

#[test]
fn close_preserves_replaced_changed_and_hardlinked_placeholders() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    let app = h.state_mut();
    for (name, change) in [
        ("untitled.md", "replace"),
        ("untitled-2.md", "write"),
        ("untitled-3.md", "link"),
    ] {
        app.new_markdown_in_group(&workspace, false);
        let path = workspace.join(name);
        match change {
            "replace" => {
                fs::rename(&path, workspace.join("original"))?;
                fs::write(&path, "")?;
            }
            "write" => fs::write(&path, "external")?,
            _ => fs::hard_link(&path, workspace.join("alias"))?,
        }
        app.explorer.as_mut().unwrap().refresh();
        close(app, &workspace);
        assert!(path.is_file(), "{change}");
        assert!(app.error.take().is_some());
    }
    assert_eq!(
        fs::read_to_string(workspace.join("untitled-2.md"))?,
        "external"
    );
    Ok(())
}

#[test]
fn autosave_keeps_the_note_and_allows_a_later_move_inside_the_workspace() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    create(&mut h);
    send(&mut h, "autosaved");
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.settings.autosave = true;
    app.edited_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(20));
    app.autosave(&ctx);
    let old = Path::new("untitled.md");
    assert_eq!(fs::read_to_string(workspace.join(old))?, "autosaved");
    assert!(app.benches[&workspace].untitled[old].pristine.is_none());
    assert!(
        app.name_markdown(&Default::default(), &workspace, old, "../outside", "no")
            .is_err()
    );
    assert!(
        app.name_markdown(&Default::default(), &workspace, old, ".", "../no")
            .is_err()
    );
    let mut folder = "folder/nested".to_owned();
    if cfg!(target_os = "macos") {
        // It can be typed in another letter case than the disk has.
        let typed = workspace.to_str().unwrap().to_uppercase();
        folder = format!("{typed}/{folder}");
    }
    app.name_markdown(&Default::default(), &workspace, old, &folder, "note.md")?;
    close(app, &workspace);
    assert_eq!(
        fs::read_to_string(workspace.join("folder/nested/note.md"))?,
        "autosaved"
    );
    Ok(())
}

#[test]
fn exhaustion_never_touches_existing_notes() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    for n in 1..=100 {
        let name = if n == 1 {
            "untitled.md".to_owned()
        } else {
            format!("untitled-{n}.md")
        };
        fs::write(root.path().join(name), n.to_string())?;
    }
    let mut explorer = Explorer::open(root.path())?;
    assert!(files::create(&mut explorer, None).is_err());
    assert_eq!(
        fs::read_to_string(root.path().join("untitled-100.md"))?,
        "100"
    );
    assert_eq!(fs::read_dir(root.path())?.count(), 100);
    Ok(())
}

#[test]
fn save_without_renaming_keeps_even_a_blank_note() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    create(&mut h);
    h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    h.run_steps(3);
    h.get_by_label("Save as");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(h.state().benches[&workspace].untitled.is_empty());
    close(h.state_mut(), &workspace);
    assert_eq!(fs::read(workspace.join("untitled.md"))?, b"");
    Ok(())
}

#[test]
fn a_dirty_close_saves_to_the_chosen_name_or_discards_only_the_blank_placeholder() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    create(&mut h);
    send(&mut h, "keep this");
    h.get_by_label("Close untitled.md").click();
    h.run_steps(3);
    h.get_by_label("Unsaved Changes");
    h.get_all_by_label("Save").last().unwrap().click();
    h.run_steps(3);
    h.get_by_label("Save as");
    send(&mut h, "real");
    h.key_press(Key::Enter);
    h.run_steps(4);
    let tabs = &h.state().benches[&workspace];
    assert!(!tabs.list.iter().any(|t| matches!(t, Tab::File(_))));
    assert_eq!(fs::read_to_string(workspace.join("real.md"))?, "keep this");
    assert!(!workspace.join("untitled.md").exists());

    create(&mut h);
    send(&mut h, "discard");
    h.get_by_label("Close untitled.md").click();
    h.run_steps(3);
    h.get_by_label("Don't Save").click();
    h.run_steps(4);
    assert!(!workspace.join("untitled.md").exists());
    assert_eq!(fs::read_to_string(workspace.join("real.md"))?, "keep this");
    Ok(())
}

#[cfg(unix)]
#[test]
fn no_links_are_followed_for_templates_save_folders_or_close() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    let outside = root.path().join("outside");
    fs::create_dir(&outside)?;
    let other = outside.join("note.md");
    fs::write(&other, "external")?;
    let templates = workspace.join(".orca/templates");
    fs::create_dir_all(&templates)?;
    symlink(&other, templates.join("unexpected.md"))?;
    symlink(&outside, templates.join("dir"))?;
    symlink(&outside, workspace.join("linked"))?;
    create(&mut h);
    let old = Path::new("untitled.md");
    let app = h.state_mut();
    assert!(
        app.name_markdown(&Default::default(), &workspace, old, "linked", "renamed")
            .is_err()
    );
    assert!(!outside.join("renamed.md").exists());
    fs::remove_file(workspace.join(old))?;
    symlink(&other, workspace.join(old))?;
    close(app, &workspace);
    assert!(workspace.join(old).is_symlink());
    assert_eq!(fs::read_to_string(other)?, "external");
    Ok(())
}

#[test]
fn save_as_keeps_the_selection_scroll_and_undo_in_the_named_editor() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    let source = |app: &Desktop, name: &str| {
        app.benches[&workspace]
            .editor_id(&workspace, Path::new(name))
            .with("source")
    };
    create(&mut h);
    let id = source(h.state(), "untitled.md");
    let body = "line of notes\n".repeat(200);
    send(&mut h, &body);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(3);
    let selection = |ctx: &egui::Context| {
        egui::TextEdit::load_state(ctx, id)
            .unwrap()
            .cursor
            .char_range()
            .unwrap()
            .as_sorted_char_range()
    };
    let offset = |ctx: &egui::Context| {
        let field = ctx.read_response(id).unwrap();
        field.interact_rect.top() - field.rect.top()
    };
    let pos = h.ctx.read_response(id).unwrap().interact_rect.center();
    h.input_mut().events.push(Event::PointerMoved(pos));
    let delta = if offset(&h.ctx) > 500.0 {
        320.0
    } else {
        -320.0
    };
    h.input_mut().events.push(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, delta),
        modifiers: Default::default(),
    });
    h.run_steps(20);
    let before = offset(&h.ctx);
    assert!(before > 100.);
    assert_eq!(selection(&h.ctx), 0..body.chars().count());

    h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    h.run_steps(3);
    send(&mut h, "meeting");
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert_eq!(source(h.state(), "meeting.md"), id);
    assert_eq!(selection(&h.ctx), 0..body.chars().count());
    assert!((offset(&h.ctx) - before).abs() < 2.);
    assert!(h.ctx.read_response(id).unwrap().has_focus());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(3);
    assert_eq!(h.state().explorer.as_ref().unwrap().documents[0].text, "");
    assert_eq!(fs::read_to_string(workspace.join("meeting.md"))?, body);
    create(&mut h);
    assert_ne!(source(h.state(), "untitled.md"), id);
    Ok(())
}

/// The undo steps of a large file go with its tab, but not with its old name.
#[test]
fn a_large_note_keeps_its_undo_when_it_gets_its_name() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    create(&mut h);
    send(&mut h, &"line of notes\n".repeat(20_000));
    h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    h.run_steps(3);
    send(&mut h, "meeting");
    h.key_press(Key::Enter);
    h.run_steps(4);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(3);
    let note = &h.state().explorer.as_ref().unwrap().documents[0];
    assert_eq!(note.path, Path::new("meeting.md"));
    assert!(note.text.is_empty(), "there was nothing to undo");
    Ok(())
}

#[test]
fn the_marked_template_is_said() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    let templates = workspace.join(".orca/templates");
    fs::create_dir_all(&templates)?;
    fs::write(templates.join("meeting-notes.md"), "# {{title}}")?;
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::M);
    let said = |h: &mut Harness<'_, Desktop>| crate::controls::spoken::tests::heard(h, 7);
    assert_eq!(said(&mut h), ["Blank Markdown, untitled.md, 1 of 2"]);
    h.key_press(Key::ArrowDown);
    assert_eq!(said(&mut h), ["Meeting notes, meeting-notes.md, 2 of 2"]);
    h.input_mut().events.push(Event::Text("zz".into()));
    assert_eq!(said(&mut h), ["No matching templates."]);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_note_that_autosave_wrote_late_is_still_asked_for_its_name() -> io::Result<()> {
    use crate::{document::held::Held, reach::tests::quickly};
    let root = tempfile::tempdir()?;
    quickly(|| {
        let mut h = window(root.path())?;
        let workspace = h.state().workspace.clone().unwrap();
        // Other tests have notes, too, and what is held goes by the name.
        fs::write(workspace.join("untitled.md"), "")?;
        for n in 2..57 {
            fs::write(workspace.join(format!("untitled-{n}.md")), "")?;
        }
        let path = Path::new("untitled-57.md");
        create(&mut h);
        send(&mut h, "typed");
        h.state_mut().settings.autosave = true;
        let writing = Held::new("untitled-57.md");
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(90);
        let until = |h: &mut Harness<'_, Desktop>, done: &dyn Fn(&mut Document) -> bool| {
            while !done(&mut h.state_mut().explorer.as_mut().unwrap().documents[0]) {
                assert!(std::time::Instant::now() < limit);
                std::thread::sleep(std::time::Duration::from_millis(5));
                h.run_steps(1);
            }
        };
        until(&mut h, &|note| !note.landed());
        // Autosave's next try would take it in as its own.
        h.run_steps(2);
        drop(writing);
        until(&mut h, &|note| !note.dirty());
        assert_eq!(fs::read_to_string(workspace.join(path))?, "typed");
        let ctx = h.ctx.clone();
        assert!(!h.state_mut().save_file(&ctx));
        assert!(h.state().markdown_dialog.is_some());
        Ok(())
    })
}
