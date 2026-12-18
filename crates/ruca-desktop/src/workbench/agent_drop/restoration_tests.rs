//! Drive real Agents rows against two saved, independently selected workspaces.
use super::*;
use crate::{
    configure_style,
    right_sidebar::Activity,
    state::{Saved, SavedTab, SavedTabs},
};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::chat::Provider;
use std::{
    collections::BTreeMap,
    fs, io,
    time::{Duration, Instant},
};

type Panel = Harness<'static, Desktop>;

fn restored(root: &Path) -> io::Result<(Panel, PathBuf, PathBuf, Uuid)> {
    let store = ruca_workspace::Store::new(root.join("profile"));
    let a = root.join("origin");
    let b = root.join("destination");
    for dir in [&a, &b] {
        fs::create_dir(dir)?;
        fs::write(dir.join("left"), "left file")?;
        fs::write(dir.join("right"), "right file")?;
    }
    let first = store.add(&a)?;
    let other = store.add(&b)?;
    store.select_workspace(&first, &store.workspaces(&first, false)?[0])?;
    let (a, b) = (first.path, other.path);
    let sessions = ruca_sessions::Store::at(store.profile_dir())?;
    let id = sessions.chats()?.create(&b, Provider::Codex)?;
    let mut saved = Saved::default();
    saved.settings.autosave = false;
    saved.settings.format_on_save = false;
    saved.sidebar_hidden = true;
    for path in [&a, &b] {
        saved.workspaces.insert(
            path.to_str().unwrap().to_owned(),
            SavedTabs {
                tabs: vec![
                    SavedTab::File("left".into()),
                    SavedTab::File("right".into()),
                ],
                front: 1,
                pinned: 1,
                colors: BTreeMap::from([("file:left".into(), "red".into())]),
                group: vec!["file:right".into()],
                group_shown: Some("file:left".into()),
                group_down: true,
                ..Default::default()
            },
        );
    }
    saved.store(store.profile_dir())?;
    let mut app = Desktop::new(store)?;
    app.activity = Activity::Agents;
    app.agent_list.everywhere = true;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1400., 900.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    let deadline = Instant::now() + Duration::from_secs(10);
    while h.query_by_label(&id.to_string()).is_none() {
        h.run_steps(3);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(h.state().workspace.as_deref(), Some(a.as_path()));
    assert!(!h.state().benches.contains_key(&b));
    h.run_steps(3);
    Ok((h, a, b, id))
}

fn request(h: &mut Panel, id: Uuid, new_tab: bool) {
    let label = id.to_string();
    if new_tab {
        h.get_by_label(&label).click_secondary();
        h.run_steps(3);
        h.get_by_label("Resume in New Tab").click();
    } else {
        h.get_by_label(&label).click();
    }
    h.run_steps(4);
    h.get_by_label("Unsaved Changes");
}

#[test]
fn cancel_preserves_both_layouts_and_resumes_the_originating_editor() -> io::Result<()> {
    for new_tab in [false, true] {
        let temp = tempfile::tempdir()?;
        let (mut h, a, b, id) = restored(temp.path())?;
        let key = b.to_str().unwrap();
        let before = h.state().saved.workspaces[key].clone();
        let editor = h.state().benches[&a]
            .editor_id(&a, Path::new("right"))
            .with("source");
        // The first dirty file is behind the currently selected editor.
        h.state_mut().explorer.as_mut().unwrap().documents[0]
            .text
            .push_str(" unsaved left");
        h.ctx.memory_mut(|m| m.request_focus(editor));
        h.input_mut()
            .events
            .push(egui::Event::Text(" draft ".into()));
        h.run_steps(3);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(editor));
        let edited = h.state().explorer.as_ref().unwrap().documents[1]
            .text
            .clone();
        assert!(edited.contains("draft"));
        request(&mut h, id, new_tab);
        assert!(!h.state().benches.contains_key(&b));
        assert!(!h.state().chat_panes.contains_key(&b));
        h.state_mut().saved_at = Instant::now() - Duration::from_secs(2);
        h.run_steps(2);
        h.get_by_label("Cancel").click();
        h.run_steps(5);
        assert_eq!(h.state().workspace.as_deref(), Some(a.as_path()));
        assert_eq!(h.state().benches[&a].front, 1);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(editor));
        let explorer = h.state().explorer.as_ref().unwrap();
        assert_eq!(explorer.documents[0].text, "left file unsaved left");
        assert_eq!(explorer.documents[1].text, edited);
        assert_eq!(explorer.active, 1);
        assert!(!h.state().benches.contains_key(&b));
        assert!(h.state().snapshot(&h.ctx).workspaces[key] == before);
        assert!(Saved::load(h.state().store.profile_dir()).0.workspaces[key] == before);
        h.input_mut()
            .events
            .push(egui::Event::Text("still here".into()));
        h.run_steps(3);
        assert!(
            h.state().explorer.as_ref().unwrap().documents[1]
                .text
                .contains("still here")
        );
    }
    Ok(())
}

#[test]
fn accepted_agent_navigation_restores_the_destination_before_open_or_new_tab() -> io::Result<()> {
    for new_tab in [false, true] {
        let temp = tempfile::tempdir()?;
        let (mut h, a, b, id) = restored(temp.path())?;
        h.state_mut().explorer.as_mut().unwrap().documents[1]
            .text
            .push_str(" saved");
        request(&mut h, id, new_tab);
        // The split editors also have a Save button. Choose the one next
        // to Cancel in the modal itself.
        let y = h.get_by_label("Cancel").rect().center().y;
        h.get_all_by_label("Save")
            .find(|node| (node.rect().center().y - y).abs() < 4.)
            .unwrap()
            .click();
        h.run_steps(8);
        assert_eq!(fs::read_to_string(a.join("right"))?, "right file saved");
        let app = h.state();
        assert_eq!(app.workspace.as_deref(), Some(b.as_path()));
        assert_eq!(
            app.project.as_ref().map(|p| p.path.as_path()),
            Some(b.as_path())
        );
        let tabs = &app.benches[&b];
        assert_eq!(tabs.list.len(), 3);
        assert_eq!(tabs.list[0].key(), "file:left");
        assert_eq!(tabs.list[1].key(), "file:right");
        assert_eq!(tabs.colors["file:left"], "red");
        assert_eq!(tabs.pinned, 1);
        assert_eq!(tabs.group_fronts(), Some((0, 2)));
        assert!(tabs.group.as_ref().unwrap().down);
        assert_eq!(app.explorer.as_ref().unwrap().documents.len(), 2);
        if new_tab {
            assert!(matches!(tabs.front(),Some(Tab::Conversation(shown,_)) if *shown==id));
            assert_eq!(app.conversations[&id].conversation(), Some(id));
        } else {
            assert!(matches!(tabs.front(), Some(Tab::Chat)));
            assert_eq!(app.chat_panes[&b].conversation(), Some(id));
        }
    }
    Ok(())
}
