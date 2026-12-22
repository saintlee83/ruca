use super::*;
use egui::accesskit::Role;
use egui_kittest::kittest::NodeT;

fn context(h: &mut Window, label: &str) {
    h.get_by_role_and_label(Role::Button, label)
        .click_secondary();
    h.run_steps(3);
}

fn choose(h: &mut Window, label: &str) {
    h.get_by_role_and_label(Role::Button, label).click();
    h.run_steps(3);
}

#[test]
fn tab_context_menu_copies_the_occluded_strip_target_without_taking_focus() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), false, false)?;
    let original = shown(&h);
    assert_eq!(original.2, "four.txt");
    let input = editor_view::id(&path, Path::new("four.txt")).with("source");
    let pos = h.ctx.read_response(input).unwrap().interact_rect.center();
    for pressed in [true, false] {
        h.input_mut().events.extend([
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: Modifiers::NONE,
            },
        ]);
        h.step();
    }
    h.run_steps(2);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    context(&mut h, "one.txt");
    let copy = h.get_by_label("Copy Tab ID");
    // The menu actually covers the other strip's editor.
    let source = h
        .ctx
        .read_response(editor_view::id(&path, Path::new("two.txt")).with("source"))
        .unwrap();
    assert!(source.rect.contains(copy.rect().center()));
    copy.click();
    h.run_steps(1);
    let expected = format!(
        "orcaTabId: file:one.txt\ntabKind: editor\nfilePath: {}",
        path.join("one.txt").display()
    );
    assert!(
        h.output()
            .platform_output
            .commands
            .contains(&egui::OutputCommand::CopyText(expected))
    );
    h.run_steps(3);
    assert_eq!(shown(&h), original);
    assert!(!egui::Popup::is_any_open(&h.ctx));
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    context(&mut h, "one.txt");
    send(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(input));
    h.input_mut()
        .events
        .push(egui::Event::Text("target".into()));
    h.run_steps(2);
    let docs = &h.state().explorer.as_ref().unwrap().documents;
    assert!(docs[3].text.contains("target"));
    assert!(docs[0].text == "one.txt" && docs[1].text == "two.txt");
    Ok(())
}

#[test]
fn tab_context_menu_follows_the_clicked_file_across_reordering_and_closes_when_it_leaves()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), true, false)?;
    context(&mut h, "one.txt");
    h.state_mut().benches.get_mut(&path).unwrap().move_tab(0, 1);
    h.run_steps(3);
    choose(&mut h, "Pin Tab");
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.pinned, 1);
    assert_eq!(tabs.title(0), "one.txt");
    assert_eq!(shown(&h).2, "four.txt");
    context(&mut h, "one.txt");
    choose(&mut h, "Unpin Tab");
    context(&mut h, "one.txt");
    h.state_mut().close_tab(&path, 0);
    h.run_steps(3);
    assert!(h.query_by_label("Copy Tab ID").is_none());
    assert!(!egui::Popup::is_any_open(&h.ctx));
    assert_eq!(shown(&h).2, "four.txt");
    Ok(())
}

#[test]
fn tab_context_menu_offers_only_the_actual_destination_when_both_groups_exist() -> io::Result<()> {
    for (down, before, label) in [
        (false, false, "Right"),
        (false, true, "Left"),
        (true, false, "Down"),
        (true, true, "Up"),
    ] {
        let root = tempfile::tempdir()?;
        let (mut h, path) = split(root.path(), down, before)?;
        context(&mut h, "one.txt");
        assert!(h.query_by_label("Show Beside").is_none());
        choose(&mut h, "Move Tab to Split");
        for direction in ["Right", "Left", "Down", "Up"] {
            let row = h.get_by_label(direction);
            assert_eq!(row.accesskit_node().is_disabled(), label != direction);
        }
        choose(&mut h, label);
        assert_eq!(shown(&h).2, "one.txt");
        let tabs = &h.state().benches[&path];
        assert!(tabs.in_group(tabs.front));
        assert_eq!(tabs.group_indices(false).len(), 1);
    }
    Ok(())
}

#[test]
fn tab_context_menu_uses_custom_keys_without_changing_accessible_labels() -> io::Result<()> {
    use crate::shortcuts::{self, Bound, Chord};
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), false, false)?;
    let chord = Chord::of(
        Command::CloseTab,
        Modifiers::COMMAND | Modifiers::SHIFT,
        Key::H,
    )
    .unwrap();
    let key = shortcuts::said(&h.ctx, &chord);
    let keys = &mut h.state_mut().settings.shortcuts;
    keys.insert(shortcuts::name(Command::CloseTab), chord.into());
    keys.insert(shortcuts::name(Command::CloseAllTabs), Bound::Many(vec![]));
    context(&mut h, "one.txt");
    let close = h.get_by_role_and_label(Role::Button, "Close");
    assert_eq!(
        close.accesskit_node().data().keyboard_shortcut(),
        Some(key.as_str())
    );
    assert_eq!(
        h.get_by_label("Close All Editor Tabs")
            .accesskit_node()
            .data()
            .keyboard_shortcut(),
        None
    );
    assert!(h.get_by_label("Move Left").accesskit_node().is_disabled());
    assert!(!h.get_by_label("Move Right").accesskit_node().is_disabled());
    choose(&mut h, "Rename");
    assert_eq!(shown(&h).2, "one.txt");
    assert!(h.state().benches[&path].renaming.is_some());
    send(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.state().benches[&path].renaming.is_none());
    Ok(())
}

#[test]
fn tab_context_menu_split_activates_the_clicked_terminal_and_uses_its_command() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), false, false)?;
    let app = h.state_mut();
    // Fail before a worker can be started. The same real command path still
    // has to focus the menu's terminal and resolve the configured shell.
    app.settings.terminal_shell = path.join("missing-shell").display().to_string();
    assert!(app.sessions.start(&path, &[], &path).is_err());
    let id = app.sessions.list()?[0].id;
    let mut terminal = Terminal::attach(app.sessions.open(id)?)?;
    terminal.name = Some("build".into());
    terminal.ended = true;
    let tabs = app.benches.get_mut(&path).unwrap();
    tabs.insert_in_group(
        Tab::Terminal(crate::split::Split::Leaf(terminal)),
        false,
        None,
    );
    tabs.focus(tabs.index_of("file:four.txt").unwrap());
    h.run_steps(4);
    context(&mut h, "build");
    assert_eq!(shown(&h).2, "four.txt");
    h.get_by_label("Copy Tab ID").click();
    h.run_steps(1);
    assert!(
        h.output()
            .platform_output
            .commands
            .contains(&egui::OutputCommand::CopyText(format!(
                "orcaTabId: {id}\ntabKind: terminal"
            )))
    );
    h.run_steps(3);
    context(&mut h, "build");
    choose(&mut h, "Split terminal");
    assert_eq!(shown(&h).2, "four.txt");
    let right = h.get_by_label("Split terminal right");
    assert!(right.accesskit_node().data().keyboard_shortcut().is_some());
    choose(&mut h, "Split terminal down");
    assert_eq!(shown(&h).2, "build");
    assert_eq!(shown(&h).1, "four.txt");
    assert!(
        h.state()
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Shell not found"))
    );
    assert!(h.state().session_starts.is_empty());
    Ok(())
}

#[test]
fn tab_context_menu_file_rename_hint_runs_the_same_command_and_preserves_the_extension()
-> io::Result<()> {
    use crate::shortcuts::{self, Chord};
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), true, false)?;
    let chord = Chord::of(Command::RenameTab, Modifiers::NONE, Key::F9).unwrap();
    let label = shortcuts::said(&h.ctx, &chord);
    h.state_mut()
        .settings
        .shortcuts
        .insert(shortcuts::name(Command::RenameTab), chord.into());
    context(&mut h, "four.txt");
    assert_eq!(
        h.get_by_label("Rename")
            .accesskit_node()
            .data()
            .keyboard_shortcut(),
        Some(label.as_str())
    );
    send(&mut h, Modifiers::NONE, Key::Escape);
    send(&mut h, Modifiers::NONE, Key::F9);
    assert!(h.state().benches[&path].renaming.is_some());
    h.input_mut()
        .events
        .push(egui::Event::Text("changed".into()));
    h.run_steps(2);
    send(&mut h, Modifiers::NONE, Key::Enter);
    assert_eq!(shown(&h).2, "changed.txt");
    assert_eq!(
        std::fs::read_to_string(path.join("changed.txt"))?,
        "four.txt"
    );
    Ok(())
}

#[test]
fn tab_context_menu_at_minimum_window_size_keeps_the_color_row_reachable() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    h.set_size(egui::vec2(760., 480.));
    let app = h.state_mut();
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    let path = app.workspace.clone().unwrap();
    std::fs::write(path.join("notes.md"), "# Fixture")?;
    app.open_document_in_group("notes.md".into(), false, false, false);
    h.run_steps(4);
    context(&mut h, "notes.md");
    let first = h.get_by_label("Move Tab to Split").rect();
    assert!(first.top() >= 0.0);
    let pos = h.get_by_label("Copy Tab ID").rect().center();
    h.input_mut().events.extend([
        egui::Event::PointerMoved(pos),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0., -720.),
            modifiers: Modifiers::NONE,
        },
    ]);
    h.run_steps(4);
    let last = h.get_by_label("Gray").rect();
    assert!(
        last.top() >= 0.0 && last.bottom() <= 480.0,
        "{first:?} to {last:?}"
    );
    choose(&mut h, "Gray");
    assert!(
        h.state().benches[&path]
            .colors
            .contains_key("file:notes.md")
    );
    Ok(())
}

#[test]
fn a_browser_tab_opens_its_own_submitted_page_outside_ruca() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = split(root.path(), false, false)?;
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let web = tabs
        .browser_pages
        .restore(Uuid::new_v4(), Some("https://one.example/a?b=1"));
    tabs.reveal(Tab::BrowserPage(web));
    tabs.reveal(Tab::BrowserPage(Uuid::new_v4()));
    h.run_steps(3);
    let front = h.state().front_tab().unwrap().key();
    context(&mut h, "one.example");
    h.get_by_role_and_label(Role::Button, "Open in browser")
        .click();
    h.step();
    let open = egui::OpenUrl::new_tab("https://one.example/a?b=1");
    assert!(
        h.output()
            .platform_output
            .commands
            .contains(&egui::OutputCommand::OpenUrl(open))
    );
    h.run_steps(3);
    assert_eq!(h.state().front_tab().unwrap().key(), front);
    // A new tab has no page to hand over.
    let tabs = &h.state().benches[&path];
    let title = tabs.title(tabs.front);
    context(&mut h, &title);
    assert!(
        h.get_by_role_and_label(Role::Button, "Open in browser")
            .accesskit_node()
            .is_disabled()
    );
    Ok(())
}
