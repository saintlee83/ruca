use super::{fixture, view::Group, *};
use crate::{Desktop, right_sidebar::Activity, tests::window};
use eframe::egui::accesskit::Role;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::chat::Provider;
use std::{fs, io};

pub(super) type Panel = Harness<'static, Desktop>;

pub(super) fn settle(h: &mut Panel) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        h.run_steps(3);
        let list = &h.state().agent_list;
        if list.index.status.is_some() && !list.loading() {
            assert!(list.results.error.is_none(), "{:?}", list.results.error);
            return;
        }
        assert!(Instant::now() < deadline, "Agents did not finish reading");
        std::thread::sleep(Duration::from_millis(8));
    }
}

fn click(h: &mut Panel, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

#[test]
fn options_survive_reopening_and_hide_only_empty_or_disabled_sessions() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = window(temp.path())?;
    let cwd = h.state().workspace.clone().unwrap();
    let chats = h.state().sessions.chats()?;
    let empty = chats.create(&cwd, Provider::Codex)?;
    fixture(&h.state().sessions, &cwd, Provider::Codex, "message", 1)?;
    fixture(
        &h.state().sessions,
        &cwd,
        Provider::Claude,
        "Claude sample",
        2,
    )?;
    h.state_mut().activity = Activity::Agents;
    settle(&mut h);
    h.get_by_label(&empty.to_string());
    h.get_by_label("Task 1");
    h.get_by_label("Claude sample");
    click(&mut h, "View options");
    click(&mut h, "Clear");
    assert!(h.state().settings.agent_history.empty());
    assert!(h.query_by_label("Task 1").is_none());
    click(&mut h, "Codex");
    // The composer's agent menu has the same name.
    h.get_by_role_and_label(Role::RadioButton, "Agent").click();
    h.run_steps(3);
    click(&mut h, "Hide empty sessions");
    click(&mut h, "Created");
    h.key_press(eframe::egui::Key::Escape);
    h.run_steps(3);
    h.get_by_label("Task 1");
    assert!(h.query_by_label("Claude sample").is_none());
    assert!(h.query_by_label(&empty.to_string()).is_none());
    let view = h.state().settings.agent_history.clone();
    assert_eq!(view.group, Group::Agent);
    assert!(view.by_created && view.hide_empty);
    assert_eq!(view.agents(), ["codex"]);
    let ctx = h.ctx.clone();
    h.state_mut().save_state(&ctx);
    let profile = h.state().store.profile_dir().to_owned();
    let (saved, bad) = crate::state::Saved::load(&profile);
    assert!(!bad);
    assert_eq!(saved.settings.agent_history, view);
    let legacy: crate::state::Settings = serde_json::from_str("{}")?;
    assert_eq!(legacy.agent_history, View::default());
    click(&mut h, "View options");
    click(&mut h, "Reset view");
    assert_eq!(h.state().settings.agent_history, View::default());
    Ok(())
}

#[test]
fn workspace_and_agent_changes_discard_old_search_hits_and_open_the_right_chat() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = window(temp.path())?;
    let a = h.state().workspace.clone().unwrap();
    let b = temp.path().join("another");
    fs::create_dir(&b)?;
    let b = b.canonicalize()?;
    let store = h.state().sessions.clone();
    let first = fixture(&store, &a, Provider::Codex, "needle", 1)?;
    let second = fixture(&store, &b, Provider::Claude, "other needle", 2)?;
    h.state_mut().activity = Activity::Agents;
    h.state_mut().agent_search = "needle".to_owned();
    settle(&mut h);
    assert!(!store.chats()?.search_status()?.initialized);
    assert!(h.query_by_label("Task 1").is_none());
    h.state_mut().agent_search = "task".into();
    settle(&mut h);
    h.get_by_label("Task 1");
    h.state_mut().agent_search = "needle".into();
    click(&mut h, "Enable");
    settle(&mut h);
    assert_eq!(h.state().agent_list.results.rows[0].chat, first);
    h.state_mut().select_workspace(b.clone());
    h.step();
    assert!(h.state().agent_list.results.rows.is_empty());
    settle(&mut h);
    assert_eq!(h.state().agent_list.results.rows[0].chat, second);
    assert!(h.query_by_label("Task 1").is_none());
    click(&mut h, "View options");
    click(&mut h, "All");
    settle(&mut h);
    click(&mut h, "Newest");
    settle(&mut h);
    assert_eq!(
        h.state()
            .agent_list
            .results
            .rows
            .iter()
            .map(|r| r.chat)
            .collect::<Vec<_>>(),
        [second, first]
    );
    click(&mut h, "Claude");
    settle(&mut h);
    h.key_press(eframe::egui::Key::Escape);
    h.run_steps(2);
    assert_eq!(h.state().agent_list.results.rows.len(), 1);
    click(&mut h, "Task 1");
    let app = h.state();
    assert_eq!(app.workspace.as_deref(), Some(a.as_path()));
    assert_eq!(app.chat_panes[&a].conversation(), Some(first));
    assert!(
        app.chat_panes
            .get(&b)
            .and_then(|chat| chat.conversation())
            .is_none()
    );
    Ok(())
}

#[test]
fn groups_follow_project_roots_and_use_the_sorted_rows_order() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let h = window(temp.path())?;
    let a = h.state().workspace.clone().unwrap();
    let b = temp.path().join("unregistered");
    let make = |agent: &str, cwd: PathBuf, created: u64, updated: u64| {
        let mut result = row(
            Uuid::new_v4(),
            &json!({"agent":agent,"cwd":cwd,"messageCount":1}),
        );
        result.created_ms = created;
        result.updated_ms = updated;
        result
    };
    let list = AgentList {
        rows: vec![
            make("codex", a.join("one"), 2, 8),
            make("claude", a.join("two"), 1, 10),
            make("codex", b, 3, 9),
        ],
        ..Default::default()
    };
    let mut view = View::default();
    let sorted = list.sorted(&view, "");
    let grouped = view.groups(h.state(), &sorted);
    assert_eq!(grouped.len(), 2);
    assert_eq!(grouped[0].rows.len(), 2);
    assert_eq!(grouped[0].rows[0].agent, "claude");
    assert_eq!(grouped[0].rows[1].agent, "codex");
    view.group = Group::Folder;
    assert_eq!(view.groups(h.state(), &sorted).len(), 3);
    view.group = Group::Agent;
    let agents = view.groups(h.state(), &sorted);
    assert_eq!(agents[0].label, "Claude");
    assert_eq!(agents[1].rows.len(), 2);
    view.by_created = true;
    assert_eq!(list.sorted(&view, "")[0].created_ms, 3);
    let mut queued = row(
        Uuid::new_v4(),
        &json!({"agent":"claude","queuedMessageCount":2}),
    );
    view.hide_empty = true;
    assert!(view.accepts(&queued));
    queued.queued = 0;
    assert!(!view.accepts(&queued));
    Ok(())
}

#[test]
fn show_more_and_load_more_page_the_filtered_sessions_and_recover_from_index_changes()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = window(temp.path())?;
    h.set_size(eframe::egui::vec2(1500., 1800.));
    let folder = h.state().workspace.clone().unwrap();
    let store = h.state().sessions.clone();
    for i in 0..PAGE + 1 {
        fixture(&store, &folder, Provider::Codex, "evidence", i as u8)?;
    }
    store.chats()?.configure_vault_search(true)?;
    h.state_mut().activity = Activity::Agents;
    settle(&mut h);
    h.get_by_label("25 of 26 sessions");
    click(&mut h, "Show more sessions");
    h.get_by_label("26 of 26 sessions");
    h.state_mut().agent_search = "evidence".into();
    settle(&mut h);
    assert_eq!(h.state().agent_list.results.rows.len(), PAGE);
    let new = fixture(&store, &folder, Provider::Codex, "evidence", 55)?;
    click(&mut h, "Load more matches");
    settle(&mut h);
    let result = &h.state().agent_list.results;
    assert_eq!(result.rows.len(), PAGE);
    assert!(result.restarted && result.rows.iter().any(|r| r.chat == new));
    click(&mut h, "Load more matches");
    settle(&mut h);
    let results = &h.state().agent_list.results;
    assert!(!results.has_more());
    let ids = results
        .rows
        .iter()
        .map(|row| row.chat)
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(ids.len(), PAGE + 2);
    assert_eq!(results.rows.len(), ids.len());
    // The imported Codex title isn't part of the indexed prompt text.
    h.state_mut().agent_search = "Task 17".into();
    settle(&mut h);
    h.get_by_label("Title matches");
    h.get_by_label("Task 17");
    Ok(())
}
