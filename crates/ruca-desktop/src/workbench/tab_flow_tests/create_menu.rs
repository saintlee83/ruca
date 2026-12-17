use super::*;

/// Pick the physical trigger, independently of which group is active.
fn menu(h: &mut Window, second: bool) {
    let app = h.state();
    let path = app.workspace.clone().unwrap();
    let tabs = &app.benches[&path];
    let group = tabs.group.as_ref().unwrap();
    let before = group.before;
    let down = group.down;
    let mut buttons: Vec<_> = h.get_all_by_label("New tab").collect();
    assert_eq!(buttons.len(), 2);
    buttons.sort_by(|a, b| {
        let axis = |r: Rect| if down { r.top() } else { r.left() };
        axis(a.rect()).total_cmp(&axis(b.rect()))
    });
    let (a, b) = (buttons[0].rect(), buttons[1].rect());
    if down {
        assert!(b.top() - a.top() > 240., "top {a:?}, bottom {b:?}");
    } else {
        assert!((a.top() - b.top()).abs() < 2., "left {a:?}, right {b:?}");
        assert!(
            a.center().x < 720. && b.center().x > 720.,
            "left {a:?}, right {b:?}"
        );
    }
    buttons[usize::from(second != before)].click();
    drop(buttons);
    h.run_steps(3);
    assert_eq!(h.state().plus_target, Some((path, second)));
    h.get_by_label("New Terminal");
}

fn type_query(h: &mut Window, text: &str) {
    h.input_mut().events.push(egui::Event::Text(text.into()));
    h.run_steps(3);
    assert_eq!(h.state().plus_query, text);
    for _ in 0..150 {
        if h.state().plus_files.as_ref().is_some_and(|f| !f.loading()) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.step();
    }
    panic!("file list did not become ready");
}

#[test]
fn each_split_owns_a_menu_without_changing_the_active_tab_on_cancel() -> io::Result<()> {
    for (down, before) in [(false, false), (false, true), (true, false), (true, true)] {
        let root = tempfile::tempdir()?;
        let (mut h, path) = split(root.path(), down, before)?;
        let previous = shown(&h);
        menu(&mut h, false);
        type_query(&mut h, "한글");
        assert_eq!(shown(&h), previous);
        send(&mut h, Modifiers::NONE, Key::Escape);
        assert!(h.state().plus_target.is_none());
        assert!(h.state().plus_query.is_empty());
        assert_eq!(shown(&h), previous);
        menu(&mut h, false);
        h.get_by_label("New Browser Tab").click();
        h.run_steps(4);
        let tabs = &h.state().benches[&path];
        assert_eq!(tabs.active_indices(), [0, 1, 5]);
        assert_eq!(tabs.front, 5);
        assert!(matches!(tabs.front(), Some(Tab::BrowserPage(_))));
        assert_eq!(tabs.group_fronts(), Some((5, 3)));
        menu(&mut h, true);
        h.get_by_label("Chat").click();
        h.run_steps(4);
        let tabs = &h.state().benches[&path];
        assert_eq!(tabs.active_indices(), [2, 3, 4, 6]);
        assert_eq!(tabs.front, 6);
        assert!(matches!(tabs.front(), Some(Tab::Draft(_))));
        assert_eq!(tabs.group_fronts(), Some((5, 6)));
        send(&mut h, Modifiers::COMMAND, Key::W);
        assert_eq!(h.state().benches[&path].group_fronts(), Some((5, 3)));
        assert_eq!(h.state().benches[&path].front, 3);
    }
    Ok(())
}

#[test]
fn icon_keys_and_browser_shortcut_create_distinct_tabs_in_the_requested_group() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), false, false)?;
    menu(&mut h, false);
    for key in [Key::ArrowDown, Key::ArrowRight, Key::Enter] {
        send(&mut h, Modifiers::NONE, key);
    }
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.active_indices(), [0, 1, 5]);
    let first = tabs.front().unwrap().key();
    assert!(matches!(tabs.front(), Some(Tab::BrowserPage(_))));
    send(&mut h, Modifiers::COMMAND | Modifiers::SHIFT, Key::B);
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.active_indices(), [0, 1, 5, 6]);
    assert_ne!(tabs.front().unwrap().key(), first);
    send(&mut h, Modifiers::COMMAND, Key::W);
    assert_eq!(h.state().front_tab().unwrap().key(), first);
    Ok(())
}

#[test]
fn file_search_keeps_the_other_groups_preview_and_arrow_selection_switches_existing_tabs()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), false, false)?;
    std::fs::write(path.join("found.txt"), "found")?;
    h.state_mut().settings.preview_tabs = true;
    h.state_mut().benches.get_mut(&path).unwrap().preview = Some("four.txt".into());
    menu(&mut h, false);
    type_query(&mut h, "found.txt");
    send(&mut h, Modifiers::NONE, Key::Enter);
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.active_indices(), [0, 1, 5]);
    assert_eq!(tabs.title(tabs.front), "found.txt");
    assert_eq!(tabs.preview.as_deref(), Some(Path::new("four.txt")));
    assert_eq!(tabs.group_fronts(), Some((5, 3)));
    h.input_mut().events.push(egui::Event::Text("입력".into()));
    h.run_steps(3);
    let editor = h.state().explorer.as_ref().unwrap();
    assert!(editor.documents[editor.active].text.contains("입력"));
    menu(&mut h, true);
    type_query(&mut h, ".txt");
    send(&mut h, Modifiers::NONE, Key::ArrowDown);
    send(&mut h, Modifiers::NONE, Key::Enter);
    assert_eq!(shown(&h).2, "two.txt");
    assert_eq!(h.state().benches[&path].list.len(), 6);
    Ok(())
}

#[test]
fn agent_settings_and_empty_enter_use_the_menu_without_a_phantom_tab() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), false, false)?;
    let original = shown(&h);
    menu(&mut h, false);
    h.get_by_label("Agent settings").click();
    h.run_steps(3);
    assert_eq!(h.state().page, Page::Settings);
    assert_eq!(h.state().settings_pane, crate::settings::Pane::Agents);
    h.get_by_label("Back to app").click();
    h.run_steps(3);
    assert_eq!(shown(&h), original);
    let missing = root.path().join("missing-shell").display().to_string();
    h.state_mut().settings.terminal_shell = missing.clone();
    menu(&mut h, false);
    send(&mut h, Modifiers::NONE, Key::Enter);
    assert_eq!(h.state().error, Some(format!("Shell not found: {missing}")));
    assert_eq!(shown(&h), original);
    assert_eq!(h.state().benches[&path].list.len(), 5);
    Ok(())
}

#[test]
fn overflowing_strips_keep_their_own_trigger_visible() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), false, false)?;
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    for i in 0..22 {
        tabs.reveal_in_group(Tab::new_browser(), i % 2 == 0);
    }
    h.run_steps(6);
    menu(&mut h, true);
    send(&mut h, Modifiers::NONE, Key::Escape);
    menu(&mut h, false);
    Ok(())
}

#[test]
fn markdown_command_and_plus_append_in_their_own_group_and_restore_the_previous_file()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), true, false)?;
    menu(&mut h, false);
    h.get_by_label("New Markdown").click();
    h.run_steps(4);
    assert_eq!(shown(&h).2, "untitled.md");
    assert_eq!(shown(&h).1, "four.txt");
    assert!(path.join("untitled.md").is_file());
    send(&mut h, Modifiers::COMMAND | Modifiers::SHIFT, Key::M);
    assert_eq!(shown(&h).2, "untitled-2.md");
    assert_eq!(h.state().benches[&path].active_indices(), [0, 1, 5, 6]);
    send(&mut h, Modifiers::COMMAND, Key::W);
    assert_eq!(shown(&h).2, "untitled.md");
    assert!(!path.join("untitled-2.md").exists());
    send(&mut h, Modifiers::COMMAND, Key::W);
    assert_eq!(shown(&h).2, "two.txt");
    assert_eq!(shown(&h).1, "four.txt");
    assert!(!path.join("untitled.md").exists());
    Ok(())
}
