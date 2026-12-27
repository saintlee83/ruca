use super::*;
use egui_kittest::kittest::Queryable;

fn row(path: &str, agent: &'static str, title: &str) -> Thread {
    Thread {
        workspace: path.into(),
        key: crate::activity::ThreadKey::Terminal(ruca_sessions::Uuid::new_v4()),
        tab: 0,
        agent,
        title: title.into(),
        status: "Idle",
        unread: true,
        quiet_since: None,
        at: None,
    }
}

#[test]
fn group_identity_and_search_do_not_cross_same_named_worktrees() {
    let rows = vec![
        row("A/dev", "codex", "Fix header"),
        row("B/dev", "claude", "한글 Notes"),
        row("C/task", "claude", "Test"),
    ];
    let mut places = Places {
        current: Some("A".into()),
        workspace: Some("A/dev".into()),
        ..Default::default()
    };
    places
        .projects
        .insert("A/dev".into(), ("A".into(), "Garden".into()));
    places
        .projects
        .insert("B/dev".into(), ("B".into(), "Garden".into()));
    places
        .projects
        .insert("C/task".into(), ("A".into(), "Garden".into()));
    let mut view = View {
        group: Group::Worktree,
        ..Default::default()
    };
    let mut inbox = Inbox::default();
    inbox.marked_unread.insert(rows[1].key);
    inbox.selected.insert(rows[1].key);
    let mut shown = rows.clone();
    assert_ne!(
        view.heading(&shown[0], &places),
        view.heading(&shown[1], &places)
    );
    view.group = Group::Project;
    assert_ne!(
        view.heading(&shown[0], &places),
        view.heading(&shown[1], &places)
    );
    view.scope = Scope::Project;
    assert!(view.prepare(&mut inbox, &mut shown, &places));
    assert_eq!(
        shown.iter().map(|r| r.key).collect::<Vec<_>>(),
        [rows[0].key, rows[2].key]
    );
    assert!(inbox.selected.is_empty());
    assert!(inbox.marked_unread.contains(&rows[1].key));
    view.scope = Scope::Worktree;
    view.prepare(&mut inbox, &mut shown, &places);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].key, rows[0].key);
    view.scope = Scope::All;
    view.group = Group::Agent;
    shown = rows.clone();
    view.prepare(&mut inbox, &mut shown, &places);
    assert_eq!(
        shown.iter().map(|r| r.agent).collect::<Vec<_>>(),
        ["claude", "claude", "codex"]
    );
    view.search = true;
    inbox.query = " 한글 NOTES ".into();
    shown = rows.clone();
    view.prepare(&mut inbox, &mut shown, &places);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].key, rows[1].key);
    assert_eq!(inbox.cursor, Some(rows[1].key));
}

#[test]
fn the_options_menu_persists_layout_but_keeps_queries_out_of_the_profile() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = crate::tests::window(temp.path())?;
    h.state_mut().sidebar_open = true;
    h.state_mut().activity_view = true;
    h.run_steps(4);
    h.get_by_label("Thread list options").click();
    h.run_steps(4);
    h.get_by_label("Compact mode").click();
    h.run_steps(4);
    assert!(h.state().settings.activity_threads.compact);
    h.get_by_label("Current worktree").click();
    h.run_steps(4);
    h.get_by_label("Show search").click();
    h.run_steps(5);
    h.input_mut()
        .events
        .push(egui::Event::Text("jx보관금지".into()));
    h.run_steps(4);
    assert_eq!(h.state().inbox.query, "jx보관금지");
    assert!(h.state().inbox.selected.is_empty());
    let ctx = h.ctx.clone();
    h.state_mut().save_state(&ctx);
    let saved = crate::state::Saved::load(&temp.path().join("state")).0;
    assert!(saved.settings.activity_threads.compact && saved.settings.activity_threads.search);
    assert!(saved.settings.activity_threads.scope == Scope::Worktree);
    assert!(!serde_json::to_string(&saved)?.contains("보관금지"));
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().inbox.query.is_empty());
    assert!(h.state().activity_view);
    Ok(())
}

#[test]
fn find_goes_to_the_search_of_the_list_while_the_list_has_the_keyboard() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = crate::tests::window(temp.path())?;
    h.state_mut().sidebar_open = true;
    h.state_mut().activity_view = true;
    h.state_mut().settings.activity_threads.search = true;
    h.state_mut().inbox.query = "before".into();
    let find = |h: &mut egui_kittest::Harness<'static, Desktop>| {
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
        h.run_steps(4);
        h.input_mut().events.push(egui::Event::Text("x".into()));
        h.run_steps(3);
        h.state().inbox.query.clone()
    };
    // It is for the tab in front otherwise.
    h.run_steps(4);
    assert_eq!(find(&mut h), "before");
    h.state_mut().inbox.focus = true;
    h.run_steps(3);
    assert_eq!(find(&mut h), "x");
    h.state_mut().inbox.query = "again".into();
    assert_eq!(find(&mut h), "x");
    // Without the field there is nothing to go to.
    h.state_mut().settings.activity_threads.search = false;
    h.state_mut().inbox.focus = true;
    h.run_steps(3);
    assert!(!h.state().finds_activity(&h.ctx));
    Ok(())
}
