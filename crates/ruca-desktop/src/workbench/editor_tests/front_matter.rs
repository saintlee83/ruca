//! Drive the editor header and preview with actual pointer and keyboard events.
use super::*;

fn menu(h: &mut Window, right: bool) {
    let buttons = h.get_all_by_role_and_label(Role::Button, "More actions");
    let position = |rect: egui::Rect| (rect.top().round() as i32, rect.left().round() as i32);
    let button = if right {
        buttons.max_by_key(|b| position(b.rect()))
    } else {
        buttons.min_by_key(|b| position(b.rect()))
    };
    button.unwrap().click();
    h.run_steps(4);
}

fn toggle(h: &mut Window, right: bool) {
    menu(h, right);
    h.get_by_role_and_label(Role::CheckBox, "Front Matter")
        .click();
    h.run_steps(5);
}

fn switch(h: &mut Window) {
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::V);
    h.run_steps(4);
}

#[test]
fn front_matter_toggle_only_changes_the_rendered_view_and_preserves_the_original_bytes()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let raw = "\u{feff}--- \t\r\ntitle: 비밀🙂\r\n---\t\r\n# Body\r\ntext";
    let mut h = split(
        temp.path(),
        [("plain.txt", "other"), ("note.md", raw)],
        false,
    )?;
    let file = h.state().workspace.as_ref().unwrap().join("note.md");
    click_source(&mut h, "note.md");
    menu(&mut h, true);
    assert!(
        h.query_by_role_and_label(Role::CheckBox, "Front Matter")
            .is_none()
    );
    h.key_press(Key::Escape);
    h.run_steps(3);
    switch(&mut h);
    toggle(&mut h, true);
    assert!(h.query_by_label("Front Matter").is_none());
    h.get_by_label("Body");
    assert!(!h.state().has_edits());
    assert_eq!(fs::read(&file)?, raw.as_bytes());
    switch(&mut h);
    assert!(source(&h, "note.md").has_focus());
    command(&mut h, Key::A);
    h.key_press(Key::ArrowRight);
    h.run_steps(2);
    type_text(&mut h, " changed");
    command(&mut h, Key::S);
    assert_eq!(fs::read(&file)?, format!("{raw} changed").as_bytes());
    switch(&mut h);
    assert!(h.query_by_label("Front Matter").is_none());
    toggle(&mut h, true);
    h.get_by_label("Front Matter");
    Ok(())
}

#[test]
fn front_matter_search_uses_the_visible_toml_and_keeps_the_preview_query() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let raw = "+++\n# Private heading\ntitle = \"가이드\"\n[region]\n  name = \"서울\"\n+++\n# Public heading\n\n가이드\n";
    let mut h = split(
        temp.path(),
        [("plain.txt", "other"), ("note.md", raw)],
        false,
    )?;
    click_source(&mut h, "note.md");
    switch(&mut h);
    command(&mut h, Key::F);
    type_text(&mut h, "가이드");
    h.run_steps(3);
    h.get_by_label("1/2");
    let field = "Find in markdown preview";
    toggle(&mut h, true);
    h.get_by_label("1/1");
    assert!(h.get_by_label(field).is_focused());
    toggle(&mut h, true);
    h.get_by_label("1/2");
    assert!(h.get_by_label(field).is_focused());
    h.key_press(Key::Enter);
    h.run_steps(3);
    h.get_by_label("2/2");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label(field).is_none());
    command(&mut h, Key::F);
    type_text(&mut h, "Front Matter");
    h.run_steps(3);
    h.get_by_label("No results");
    assert_eq!(texts(&h)[1], raw);
    Ok(())
}

#[test]
fn front_matter_side_preview_keeps_source_search_and_heading_line_numbers() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let raw = "+++\n# Private\nname = \"secret\"\n+++\n\n# Public\n\nsecret\n";
    let mut h = split(
        temp.path(),
        [("plain.txt", "other"), ("note.md", raw)],
        true,
    )?;
    click_source(&mut h, "note.md");
    menu(&mut h, true);
    h.get_by_role_and_label(Role::CheckBox, "Preview to the Side")
        .click();
    h.run_steps(3);
    h.key_press(Key::Escape);
    h.run_steps(3);
    click_source(&mut h, "note.md");
    command(&mut h, Key::F);
    type_text(&mut h, "secret");
    h.get_by_label("2 found");
    toggle(&mut h, true);
    h.get_by_label("2 found");
    assert!(h.query_by_label("Front Matter").is_none());
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(source(&h, "note.md").has_focus());
    h.get_by_role_and_label(Role::Button, "Table of Contents")
        .click();
    h.run_steps(18);
    assert!(h.query_by_label("Private").is_none());
    // Both the preview and the contents list expose the heading as a label.
    h.get_all_by_role_and_label(Role::Label, "Public")
        .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap()
        .click();
    h.run_steps(4);
    assert_eq!(h.state().caret, Some(("note.md".into(), 6)));
    assert_eq!(texts(&h)[1], raw);
    Ok(())
}

#[test]
fn front_matter_visibility_belongs_to_the_open_file_across_groups_rename_and_restart()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = split(
        temp.path(),
        [
            ("one.md", "---\ntitle: Left\n---\n# One"),
            ("two.md", "+++\ntitle = \"Right\"\n+++\n# Two"),
        ],
        false,
    )?;
    let workspace = h.state().workspace.clone().unwrap();
    for name in ["one.md", "two.md"] {
        h.state_mut().previews.insert(name.into());
    }
    h.run_steps(4);
    toggle(&mut h, false);
    assert!(h.query_by_label("title: Left").is_none());
    h.get_by_label("title = \"Right\"");
    let workspace = h.state().workspace.clone().unwrap();
    h.state_mut().change_entry(crate::sidebar::Prompt::Rename {
        workspace,
        path: "one.md".into(),
        name: "moved.md".into(),
    })?;
    h.run_steps(4);
    let saved = h.state().snapshot(&h.ctx);
    saved.store(h.state().store.profile_dir())?;
    drop(h);
    let mut app = Desktop::new(ruca_workspace::Store::new(temp.path().join("state")))?;
    let tabs = app.benches.get_mut(&workspace).unwrap();
    assert_eq!(tabs.hidden_front_matter.len(), 1);
    assert!(tabs.hidden_front_matter.contains(Path::new("moved.md")));
    let at = tabs
        .list
        .iter()
        .position(|t| matches!(t, Tab::File(path) if path == Path::new("moved.md")))
        .unwrap();
    tabs.close(at);
    assert!(tabs.hidden_front_matter.is_empty());
    Ok(())
}

#[test]
fn front_matter_preference_does_not_follow_a_reused_preview_slot() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = split(
        temp.path(),
        [
            ("plain.txt", "other"),
            ("note.md", "---\ntitle: old\n---\n# Body"),
        ],
        false,
    )?;
    let workspace = h.state().workspace.clone().unwrap();
    click_source(&mut h, "note.md");
    switch(&mut h);
    toggle(&mut h, true);
    h.state_mut().benches.get_mut(&workspace).unwrap().preview = Some("note.md".into());
    fs::write(workspace.join("new.md"), "---\ntitle: new\n---\n# New")?;
    h.state_mut().settings.markdown_view = "preview".into();
    h.state_mut()
        .open_document_in_group("new.md".into(), true, true, false);
    h.run_steps(4);
    assert!(h.state().benches[&workspace].hidden_front_matter.is_empty());
    h.get_by_label("title: new");
    Ok(())
}

#[test]
fn front_matter_menu_follows_the_unsaved_draft_and_ignores_incomplete_fences() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let raw = "---\n# Incomplete\n+++\n";
    let mut h = split(
        temp.path(),
        [("plain.txt", "other"), ("note.md", raw)],
        false,
    )?;
    click_source(&mut h, "note.md");
    switch(&mut h);
    menu(&mut h, true);
    assert!(
        h.query_by_role_and_label(Role::CheckBox, "Front Matter")
            .is_none()
    );
    h.key_press(Key::Escape);
    h.run_steps(3);
    switch(&mut h);
    command(&mut h, Key::A);
    let draft = "---\n# Metadata\n---\n# Body\n";
    type_text(&mut h, draft);
    switch(&mut h);
    toggle(&mut h, true);
    h.get_by_label("Body");
    assert!(h.state().has_edits());
    assert_eq!(texts(&h)[1], draft);
    assert_eq!(
        fs::read(h.state().workspace.as_ref().unwrap().join("note.md"))?,
        raw.as_bytes()
    );
    Ok(())
}

#[test]
fn front_matter_toggle_keeps_the_current_section_in_view() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut raw = "---\ntitle: Note\ntags:\n  - Reading\n  - Writing\n---\n".to_owned();
    for n in 0..12 {
        raw.push_str(&format!("# Part {n}\n\n{}", "A paragraph.\n\n".repeat(8)));
    }
    let mut h = split(
        temp.path(),
        [("plain.txt", "other"), ("note.md", &raw)],
        false,
    )?;
    click_source(&mut h, "note.md");
    switch(&mut h);
    h.state_mut().md_scroll_to = Some(5);
    h.run_steps(5);
    let before = h.get_by_label("Part 5").rect().top();
    for _ in 0..2 {
        toggle(&mut h, true);
        let after = h.get_by_label("Part 5").rect().top();
        assert!(
            (before - after).abs() < 3.,
            "heading moved from {before} to {after}"
        );
    }
    Ok(())
}
