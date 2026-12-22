use super::*;
use crate::{
    Store, configure_style,
    shortcuts::{self, Bound, Chord, Command},
    split::Split,
    state::{SavedTabs, Settings},
    tabs::Tabs,
};
use egui_kittest::{Harness, kittest::Queryable};
use std::{fs, io, path::Path};

fn workspace(root: &Path, name: &str, main: bool) -> Workspace {
    Workspace {
        path: root.join(name),
        branch: Some(name.to_owned()),
        head: None,
        is_main: main,
    }
}

#[test]
fn the_filter_keeps_the_current_workspace_and_never_guesses_during_an_unknown_read()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = Desktop::new(Store::new(root.path().join("state")))?;
    let mut project = Project {
        path: root.path().join("one"),
        name: "one".into(),
        kind: ProjectKind::Git,
    };
    let primary = workspace(root.path(), "one", true);
    let active = workspace(root.path(), "open", false);
    let sleeping = workspace(root.path(), "sleep", false);
    app.workspace = Some(active.path.clone());
    assert!(app.visible_by_activity(&project, &sleeping));
    app.settings.hide_sleeping_workspaces = true;
    assert!(app.visible_by_activity(&project, &sleeping));
    app.sleeping.known = Some(Live::default());
    assert!(!app.visible_by_activity(&project, &sleeping));
    assert!(app.visible_by_activity(&project, &primary));
    app.settings.keep_primary_workspaces = false;
    assert!(!app.visible_by_activity(&project, &primary));
    assert!(app.visible_by_activity(&project, &active));
    project.kind = ProjectKind::Folder;
    assert!(app.visible_by_activity(&project, &sleeping));
    let saved: Settings = serde_json::from_str(&serde_json::to_string(&app.settings)?)?;
    assert!(saved.hide_sleeping_workspaces && !saved.keep_primary_workspaces);
    let old: Settings = serde_json::from_str("{}")?;
    assert!(!old.hide_sleeping_workspaces && old.keep_primary_workspaces);
    Ok(())
}

#[test]
fn a_live_unrestored_split_chat_or_browser_keeps_a_workspace_visible() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = Desktop::new(Store::new(root.path().join("state")))?;
    let project = Project {
        path: root.path().join("main"),
        name: "one".into(),
        kind: ProjectKind::Git,
    };
    let folder = workspace(root.path(), "topic", false);
    let id = Uuid::new_v4();
    app.settings.hide_sleeping_workspaces = true;
    app.sleeping.known = Some(Live::default());
    let existing = SavedTab::Terminal(Split::Branch {
        ratio: Default::default(),
        first: Box::new(Split::Leaf(Uuid::new_v4())),
        second: Box::new(Split::Leaf(id)),
        down: false,
    });
    app.saved.workspaces.insert(
        folder.path.display().to_string(),
        SavedTabs {
            tabs: vec![existing],
            ..Default::default()
        },
    );
    assert!(!app.visible_by_activity(&project, &folder));
    app.sleeping.known.as_mut().unwrap().ids.insert(id);
    assert!(app.visible_by_activity(&project, &folder));
    app.benches.insert(
        folder.path.clone(),
        Tabs::new(vec![Tab::File("notes".into())], 0),
    );
    assert!(!app.visible_by_activity(&project, &folder));
    for tab in [
        Tab::new_chat(),
        Tab::Chat,
        Tab::Conversation(id, "question".into()),
        Tab::Browser,
        Tab::new_browser(),
        Tab::Starting(id),
    ] {
        app.benches
            .insert(folder.path.clone(), Tabs::new(vec![tab], 0));
        assert!(app.visible_by_activity(&project, &folder));
    }
    app.benches.remove(&folder.path);
    app.sleeping.known.as_mut().unwrap().ids.clear();
    app.sleeping
        .known
        .as_mut()
        .unwrap()
        .dirs
        .insert(folder.path.clone());
    assert!(app.visible_by_activity(&project, &folder));
    Ok(())
}

#[test]
fn the_unbound_toggle_and_the_sidebar_menu_share_settings_and_reset_without_closing_tabs()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("garden");
    fs::create_dir(&dir)?;
    let store = Store::new(root.path().join("state"));
    store.add(&dir)?;
    let mut app = Desktop::new(store)?;
    let active = app.workspace.clone().unwrap();
    app.sidebar_open = true;
    app.benches.insert(
        active.clone(),
        Tabs::new(vec![Tab::Chat, Tab::new_chat()], 1),
    );
    let keys = egui::Modifiers::COMMAND | egui::Modifiers::ALT;
    let cmd = Command::ToggleSleeping;
    assert!(
        shortcuts::listed(&app.settings.shortcuts)
            .into_iter()
            .find(|(c, _)| *c == cmd)
            .unwrap()
            .1
            .is_empty()
    );
    app.settings.shortcuts.insert(
        shortcuts::name(cmd),
        Bound::Many(vec![Chord::of(cmd, keys, egui::Key::Y).unwrap()]),
    );
    let mut h = Harness::builder()
        .with_size(egui::vec2(1400., 850.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    h.run_steps(4);
    h.key_press_modifiers(keys, egui::Key::Y);
    h.run_steps(4);
    assert!(h.state().settings.hide_sleeping_workspaces);
    h.get_by_label("Workspace options").click();
    h.run_steps(4);
    h.get_by_label("Except default branch").click();
    h.run_steps(3);
    assert!(!h.state().settings.keep_primary_workspaces);
    h.get_by_label("Reset filters").click();
    h.run_steps(4);
    assert!(!h.state().settings.hide_sleeping_workspaces);
    assert!(h.state().settings.keep_primary_workspaces);
    assert!(h.query_by_label("Except default branch").is_none());
    let tabs = &h.state().benches[&active];
    assert_eq!((tabs.front, tabs.list.len()), (1, 2));
    assert_eq!(h.state().workspace.as_ref(), Some(&active));
    Ok(())
}

#[test]
fn confirmation_cannot_close_a_replacement_and_sleep_survives_a_restart_without_autorun()
-> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = crate::tests::window(tmp.path())?;
    let owner = h.state().workspace.clone().unwrap();
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    app.benches.insert(
        owner.clone(),
        Tabs::new(vec![Tab::Browser, Tab::Starting(first)], 1),
    );
    let plan = app.sleep_plan(&owner).unwrap();
    app.benches.get_mut(&owner).unwrap().list[1] = Tab::Starting(second);
    assert!(app.confirm_sleep(plan).is_err());
    assert!(matches!(app.benches[&owner].list[1],Tab::Starting(id) if id==second));
    let plan = app.sleep_plan(&owner).unwrap();
    app.confirm_sleep(plan)?;
    assert!(app.asleep(&owner));
    assert_eq!(app.benches[&owner].list.len(), 1);
    assert!(matches!(app.benches[&owner].front(), Some(Tab::Browser)));
    let profile = app.store.profile_dir();
    let saved = app.snapshot(&ctx);
    assert!(saved.workspace_tabs(&owner).unwrap().asleep);
    saved.store(profile)?;
    let mut restored = Desktop::new(Store::new(profile.to_owned()))?;
    assert!(restored.asleep(&owner));
    assert!(restored.session_starts.is_empty() && !restored.benches[&owner].initial_shell);
    // The failed launch supplies an inert record. Never run a real shell.
    assert!(restored.sessions.start(&owner, &[], &owner).is_err());
    let fixture = restored.sessions.list()?.remove(0).id;
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("next-test-shell"), fixture));
    restored.wake_workspace(&ctx);
    restored.wake_workspace(&ctx);
    assert_eq!(restored.session_starts.len(), 1);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !restored.session_starts.is_empty() {
        let _ = ctx.run(Default::default(), |ctx| restored.show(ctx));
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(!restored.asleep(&owner));
    assert!(
        restored.benches[&owner]
            .list
            .iter()
            .any(|t| t.has_session(fixture))
    );
    assert!(
        restored.benches[&owner]
            .list
            .iter()
            .any(|t| matches!(t, Tab::Browser))
    );
    Ok(())
}

#[test]
fn the_sleep_dialog_defaults_to_cancel_and_only_the_confirmed_workspace_is_affected()
-> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = crate::tests::window(tmp.path())?;
    let path = h.state().workspace.clone().unwrap();
    let id = Uuid::new_v4();
    h.state_mut().benches.insert(
        path.clone(),
        Tabs::new(vec![Tab::Starting(id), Tab::new_chat()], 1),
    );
    for answer in ["Cancel", "Stop and sleep"] {
        let plan = h.state().sleep_plan(&path).unwrap();
        h.state_mut().prompt = Some(crate::sidebar::Prompt::Sleep(plan));
        h.run_steps(3);
        h.get_by_label(answer).click();
        h.run_steps(3);
        let approved = answer != "Cancel";
        assert_eq!(h.state().asleep(&path), approved);
        assert_eq!(
            h.state().benches[&path].list.len(),
            if approved { 1 } else { 2 }
        );
        assert!(h.state().prompt.is_none());
    }
    Ok(())
}
