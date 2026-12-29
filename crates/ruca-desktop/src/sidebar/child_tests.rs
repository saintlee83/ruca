//! Exercise the rendered sidebar in isolation. No external project discovery,
//! terminal program, or user profile is needed by these fixtures.
use super::{drop_tests::card, *};
use crate::{Store, configure_style, tabs::Tabs};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use std::{
    fs,
    time::{Duration, Instant},
};

type Window = Harness<'static, Desktop>;

fn tree(root: &Path) -> io::Result<(Desktop, PathBuf)> {
    let dir = root.join("project");
    fs::create_dir(&dir)?;
    let store = Store::new(root.join("state"));
    store.add(&dir)?;
    let mut app = Desktop::new(store)?;
    let root = app.workspace.clone().unwrap();
    app.benches.clear();
    app.workspaces.clear();
    app.metadata.clear();
    app.listings_stale = false;
    app.readings = Default::default();
    app.settings.view.sort = Sort::Manual;
    app.settings.hide_sleeping_workspaces = false;
    for (name, folder, parent) in [
        ("Parent", "", ""),
        ("Direct", "work", "."),
        ("Nested", "deep", "work"),
        ("Sibling", "sibling", "."),
        ("Other", "other", ""),
    ] {
        let path = root.join(folder);
        fs::create_dir_all(&path)?;
        let mut meta = Metadata::default();
        if !parent.is_empty() {
            meta.parent = Some(root.join(parent));
        }
        app.metadata.insert(path.clone(), meta);
        app.workspaces.push(Workspace {
            path: path.clone(),
            branch: Some(name.into()),
            head: None,
            is_main: folder.is_empty(),
        });
        app.benches.insert(path, Tabs::default());
    }
    Ok((app, root))
}

fn paint(app: Desktop) -> Window {
    let mut h = Harness::builder().with_size(vec2(300., 880.)).build_state(
        |ctx, app: &mut Desktop| {
            app.poll_chat_activity(ctx);
            let p = theme::palette(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                app.project_list(
                    ui,
                    &p,
                    RowFill {
                        hover: p.hover(p.sidebar),
                        current: p.sidebar_accent,
                    },
                );
            });
        },
        app,
    );
    configure_style(&h.ctx);
    h.run_steps(4);
    h
}

#[test]
fn child_toggle_rolls_up_hidden_descendant_unread_without_selecting_the_parent() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, root) = tree(temp.path())?;
    app.workspace = Some(root.join("other"));
    app.metadata.get_mut(&root.join("deep")).unwrap().unread = true;
    let mut h = paint(app);
    // What names the action already does not get the state as well.
    crate::fold_words::install(&h.ctx);
    h.run_steps(2);
    assert!(
        h.query_by_label("Hide 2 child workspaces").is_some(),
        "missing child count in disclosure"
    );
    h.get_by_label("Hide 2 child workspaces").click();
    h.run_steps(3);
    let button = h.get_by_label("Show 2 child workspaces");
    assert!(
        button
            .accesskit_node()
            .description()
            .unwrap()
            .contains("1 unread workspace")
    );
    assert!(card(&h, "Nested").is_none());
    assert!(card(&h, "Direct").is_none());
    assert_eq!(
        h.state().workspace.as_deref(),
        Some(root.join("other").as_path())
    );
    assert!(h.state().next.is_none());
    h.state_mut().collapse_projects();
    h.run_steps(2);
    assert!(card(&h, "Parent").is_none());
    h.state_mut().collapse_projects();
    h.run_steps(2);
    h.get_by_label("Show 2 child workspaces").click();
    h.run_steps(3);
    card(&h, "Nested").unwrap();
    assert!(h.state().metadata[&root.join("deep")].unread);
    assert!(h.state().renaming.is_none());
    Ok(())
}

/// Whether the mark of this colour is on the card.
fn title_dot(h: &Window, title: &str, color: Color32) -> bool {
    let rect = card(h, title).unwrap().rect();
    h.output()
        .shapes
        .iter()
        .any(|clipped| match &clipped.shape {
            egui::Shape::Circle(dot) => rect.contains(dot.center) && dot.fill == color,
            egui::Shape::Path(path) => path.fill == color && rect.contains(path.points[0]),
            _ => false,
        })
}

#[test]
fn child_counts_prioritize_one_status_per_workspace_and_include_hidden_chat() -> io::Result<()> {
    use crate::{split::Split, terminal::Terminal};
    use ruca_sessions::{Uuid, chat::Provider};
    let temp = tempfile::tempdir()?;
    let (mut app, root) = tree(temp.path())?;
    let nested = root.join("deep");
    let chat = app.sessions.chats()?.create(&nested, Provider::Codex)?;
    let db =
        rusqlite::Connection::open(app.store.profile_dir().join("sessions/chats.sqlite3")).unwrap();
    db.execute("INSERT INTO turns(chat,session,prompt,state,created,finished) VALUES(?,?,'title','completed',1,2)",
        rusqlite::params![chat.to_string(),Uuid::new_v4().to_string()]).unwrap();
    app.benches.insert(
        nested,
        Tabs::new(vec![Tab::Conversation(chat, "Chat child".into())], 0),
    );
    // Obtain local terminal IDs without running a program. A directory cannot
    // be executed and each fixture has a fresh, isolated profile.
    let mut alarm = None;
    for (folder, name, ring) in [
        ("work", "Attention", true),
        ("work", "Building", false),
        ("sibling", "Testing", false),
    ] {
        let path = root.join(folder);
        let ids: Vec<_> = app.sessions.list()?.into_iter().map(|s| s.id).collect();
        assert!(app.sessions.start(&path, &[], &path).is_err());
        let id = app
            .sessions
            .list()?
            .into_iter()
            .find(|s| !ids.contains(&s.id))
            .unwrap()
            .id;
        let mut pane = Terminal::attach(app.sessions.open(id)?)?;
        pane.title = "codex".into();
        pane.name = Some(name.into());
        pane.ended = false;
        pane.unseen = false;
        pane.rung = ring;
        pane.working = !ring;
        pane.defer_focus();
        if ring {
            alarm = Some(ThreadKey::Terminal(id));
        }
        app.benches
            .get_mut(&path)
            .unwrap()
            .list
            .push(Tab::Terminal(Split::Leaf(pane)));
    }
    let mut h = paint(app);
    let deadline = Instant::now() + Duration::from_secs(8);
    while h.query_by_label("Chat child").is_none() {
        assert!(Instant::now() < deadline);
        h.step();
        std::thread::yield_now();
    }
    h.state_mut().mark_items(&[ThreadKey::Chat(chat)], false);
    h.run_steps(2);
    let p = theme::palette(&h.ctx);
    let told = |h: &Window, title: &str| card(h, title).unwrap().accesskit_node().label();
    assert!(!title_dot(&h, "Parent", p.unread));
    assert_eq!(told(&h, "Parent").as_deref(), Some("Parent"));
    let waiting = "Direct, waiting for you, unread";
    assert_eq!(told(&h, "Direct").as_deref(), Some(waiting));
    // The project tells it of all of them while it is folded.
    h.state_mut().collapsed.insert(root.clone());
    h.run_steps(2);
    h.get_by_label("project, waiting for you, unread, working");
    h.state_mut().collapsed.remove(&root);
    h.run_steps(2);
    let toggle = h.get_by_label("Hide 2 child workspaces");
    let position = toggle.rect().right_center();
    let width = toggle.rect().width();
    toggle.click();
    h.run_steps(3);
    let toggle = h.get_by_label("Show 2 child workspaces");
    assert_eq!(toggle.rect().right_center(), position);
    let full = toggle.rect().width();
    assert!(full > width);
    assert_eq!(
        toggle.accesskit_node().description().unwrap(),
        "1 needs attention, 1 working\n4 agents: 1 needs attention, 2 working, 1 idle\n2 unread workspaces"
    );
    assert!(title_dot(&h, "Parent", p.unread));
    let waiting = "Parent, waiting for you, unread";
    assert_eq!(told(&h, "Parent").as_deref(), Some(waiting));
    assert_eq!(h.state().unread_threads(), 2);
    // Keep the count and full accessible status in a narrow pinned card.
    h.state_mut().metadata.get_mut(&root).unwrap().pinned = true;
    h.set_size(vec2(220., 880.)).run_steps(3);
    let toggle = h.get_by_label("Show 2 child workspaces");
    assert!(toggle.rect().width() < full);
    assert!(toggle.rect().left() - card(&h, "Parent").unwrap().rect().left() > 95.);
    assert!(
        toggle
            .accesskit_node()
            .description()
            .unwrap()
            .contains("4 agents")
    );
    h.state_mut().mark_items(&[alarm.unwrap()], true);
    h.run_steps(2);
    let toggle = h.get_by_label("Show 2 child workspaces");
    assert_eq!(
        toggle.accesskit_node().description().unwrap(),
        "2 working\n4 agents: 2 working, 2 idle\n1 unread workspace"
    );
    assert!(title_dot(&h, "Parent", p.unread));
    h.state_mut().mark_items(&[ThreadKey::Chat(chat)], true);
    h.run_steps(2);
    assert!(!title_dot(&h, "Parent", p.unread));
    assert!(title_dot(&h, "Parent", p.status_warning));
    let working = "Parent, working, pinned";
    assert_eq!(told(&h, "Parent").as_deref(), Some(working));
    h.get_by_label("Show 2 child workspaces").click();
    h.run_steps(3);
    assert!(!title_dot(&h, "Parent", p.status_warning));
    h.get_by_label("Chat child");
    assert_eq!(h.state().unread_threads(), 0);
    Ok(())
}

#[test]
fn child_nested_folds_preserve_selection_order_and_reveal_only_the_active_branch() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let (mut app, root) = tree(temp.path())?;
    let active = root.join("deep");
    app.workspace = Some(active.clone());
    app.settings.compact_cards = true;
    let mut h = paint(app);
    h.get_by_label("Hide 1 child workspace").click();
    h.run_steps(3);
    h.get_by_label("Hide 2 child workspaces").click();
    h.run_steps(3);
    assert!(h.query_by_label("Show 1 child workspace").is_none());
    assert_eq!(h.state().workspace.as_ref(), Some(&active));
    assert_eq!(h.state().card_order.len(), 2);
    assert_eq!(h.state().visible_workspace_position(), Some(0));
    let parent = card(&h, "Parent").unwrap().rect();
    let p = theme::palette(&h.ctx);
    assert!(h.output().shapes.iter().any(|shape| matches!(&shape.shape,
        egui::Shape::Rect(r) if r.rect == parent && r.fill == p.worktree_sidebar_accent
    )));
    h.state_mut().step_workspace(true);
    assert!(
        matches!(h.state_mut().next.take(), Some(Navigation::Open(_, path)) if path == root.join("other"))
    );
    h.get_by_label("Show 2 child workspaces").click();
    h.run_steps(3);
    h.get_by_label("Show 1 child workspace");
    assert!(card(&h, "Nested").is_none());
    assert_eq!(h.state().visible_workspace_position(), Some(1));
    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, Command::FocusWorkspaces);
    assert_eq!(h.state().list_position(), Some(1));
    h.key_press(Key::ArrowDown);
    h.run_steps(2);
    assert_eq!(h.state().list_position(), Some(2));
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert!(h.state().list_cursor.is_none());
    let group =
        |id: &str, parent: Option<&str>, members: &[&Path]| -> ruca_workspace::groups::Group {
            serde_json::from_value(serde_json::json!({
                "id":id, "name":id, "parentGroupId":parent, "isCollapsed":false,
                "tabOrder":0, "projects":members
            }))
            .unwrap()
        };
    let app = h.state_mut();
    app.groups = vec![
        group("top", None, &[]),
        group("sub", Some("top"), &[&root]),
        group("extra", None, &[]),
    ];
    app.collapsed.extend([
        group_key("top"),
        group_key("sub"),
        group_key("extra"),
        root.clone(),
        children_key(&root),
        children_key(&root.join("other")),
    ]);
    h.run_steps(2);
    assert!(card(&h, "Parent").is_none());
    h.state_mut().scroll_to_current = true;
    h.run_steps(3);
    card(&h, "Nested").unwrap();
    assert!(h.state().collapsed.contains(&group_key("extra")));
    assert!(
        h.state()
            .collapsed
            .contains(&children_key(&root.join("other")))
    );
    assert!(h.state().revealed_at.is_some());
    assert_eq!(h.state().visible_workspace_position(), Some(2));
    assert_eq!(h.state().workspace.as_ref(), Some(&active));
    assert!(h.state().next.is_none());
    Ok(())
}

#[test]
fn child_summary_tracks_filtering_and_reparenting_without_stale_marks() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, root) = tree(temp.path())?;
    let nested = root.join("deep");
    app.workspace = Some(nested.clone());
    app.metadata.get_mut(&nested).unwrap().unread = true;
    app.collapsed
        .extend([children_key(&root), children_key(&root.join("other"))]);
    let mut h = paint(app);
    let p = theme::palette(&h.ctx);
    assert!(title_dot(&h, "Parent", p.unread));
    assert!(!title_dot(&h, "Other", p.unread));
    h.state_mut().filter = "parent".into();
    h.state_mut().scroll_to_current = true;
    h.run_steps(2);
    assert!(h.state().visible_workspace_position().is_none());
    assert!(h.state().collapsed.contains(&children_key(&root)));
    assert!(h.query_by_label("Show 2 child workspaces").is_none());
    assert!(!title_dot(&h, "Parent", p.unread));
    h.state_mut().filter = "nested".into();
    h.run_steps(2);
    card(&h, "Nested").unwrap();
    assert!(title_dot(&h, "Nested", p.unread));
    let app = h.state_mut();
    app.filter.clear();
    app.workspaces.swap(0, 4);
    app.metadata.get_mut(&nested).unwrap().parent = Some(root.join("other"));
    h.run_steps(2);
    assert!(!title_dot(&h, "Parent", p.unread));
    assert!(title_dot(&h, "Other", p.unread));
    h.get_by_label("Show 2 child workspaces");
    h.get_by_label("Show 1 child workspace").click();
    h.run_steps(3);
    assert!(card(&h, "Direct").is_none());
    card(&h, "Nested").unwrap();
    assert_eq!(h.state().card_order[1].1, nested);
    Ok(())
}

#[test]
fn child_toggle_keyboard_handles_a_cycle_once_without_opening_or_renaming() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, root) = tree(temp.path())?;
    app.metadata.get_mut(&root).unwrap().parent = Some(root.join("deep"));
    app.metadata.get_mut(&root.join("deep")).unwrap().unread = true;
    app.metadata.get_mut(&root.join("other")).unwrap().parent = Some(root.join("other"));
    let mut h = paint(app);
    assert_eq!(h.state().card_order.len(), 5);
    h.get_by_label("Hide 2 child workspaces").focus();
    h.run_steps(2);
    h.key_press(Key::Space);
    h.run_steps(3);
    let toggle = h.get_by_label("Show 2 child workspaces");
    assert_eq!(
        toggle.accesskit_node().description().unwrap(),
        "1 unread workspace"
    );
    assert_eq!(h.state().card_order.len(), 2);
    toggle.focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    card(&h, "Nested").unwrap();
    assert_eq!(h.state().card_order.len(), 5);
    assert!(h.state().next.is_none() && h.state().renaming.is_none());
    Ok(())
}

#[test]
fn child_depth_does_not_limit_the_number_of_hidden_descendants_or_clip_the_control() {
    let paths: Vec<_> = (0..4096)
        .map(|i| PathBuf::from(format!("item-{i}")))
        .collect();
    let parents = paths
        .windows(2)
        .map(|p| (p[1].as_path(), p[0].as_path()))
        .collect();
    let workspace = Workspace {
        path: paths[0].clone(),
        branch: None,
        head: None,
        is_main: false,
    };
    let cards = paths
        .iter()
        .rev()
        .map(|path| {
            let mut card = Card::of(&workspace, None, false);
            card.unread = path == paths.last().unwrap();
            (path, card)
        })
        .collect();
    let cards = nest(cards, |p| (*p).as_path(), &parents);
    let rows = lineage::rows(
        cards
            .iter()
            .map(|(_, c)| (c.depth, c.depth == 0, lineage::Signal::of(c))),
    );
    assert_eq!(rows.iter().filter(|r| r.visible).count(), 1);
    assert_eq!(rows[0].children.count, 1);
    let depth = cards.last().unwrap().1.depth;
    assert_eq!(depth, paths.len() - 1);
    let narrow = Rect::from_min_size(pos2(0., 0.), vec2(200., 36.));
    assert!(lineage::indent(narrow, depth) < narrow.width() - 100.);
    let mut root = cards.into_iter().next().unwrap().1;
    rows.into_iter().next().unwrap().apply(&mut root);
    assert!(root.unread);
}

#[test]
fn child_disclosure_drag_cannot_reparent_the_card_behind_it() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, root) = tree(temp.path())?;
    // Enable card moves on our in-memory listing, without opening a repository.
    app.projects[0].kind = ProjectKind::Git;
    app.project.as_mut().unwrap().kind = ProjectKind::Git;
    let mut h = paint(app);
    let source = h.get_by_label("Hide 1 child workspace").rect().center();
    let target = card(&h, "Other").unwrap().rect().center();
    for (pos, pressed) in [(source, Some(true)), (target, None), (target, Some(false))] {
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        if let Some(pressed) = pressed {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        h.run_steps(2);
        if pressed.is_none() {
            assert_eq!(
                h.ctx.dragged_id(),
                Some(egui::Id::new(("workspace-children", root.join("work"))))
            );
        }
    }
    card(&h, "Nested").unwrap();
    assert_eq!(
        h.state().metadata[&root.join("work")].parent.as_ref(),
        Some(&root)
    );
    assert!(h.state().ordering.is_none() && h.state().error.is_none());
    Ok(())
}

#[test]
fn the_list_s_keyboard_stays_on_its_workspace_when_the_list_changes() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (app, root) = tree(temp.path())?;
    let mut h = paint(app);
    let other = root.join("other");
    let at = |h: &Window| h.state().list_position();
    let row = h
        .state()
        .card_order
        .iter()
        .find(|(_, path)| *path == other)
        .cloned();
    h.state_mut().list_cursor = row.clone();
    let before = at(&h).unwrap();
    // A workspace made meanwhile lands above it.
    let new = root.join("new");
    fs::create_dir(&new)?;
    h.state_mut().workspaces.insert(
        0,
        Workspace {
            path: new,
            branch: Some("New".into()),
            head: None,
            is_main: false,
        },
    );
    h.run_steps(2);
    assert_eq!(at(&h), Some(before + 1));
    h.key_press(Key::Enter);
    h.run_steps(1);
    assert!(
        matches!(h.state_mut().next.take(), Some(Navigation::Workspace(path)) if path == other)
    );
    // One that left the list ends it instead of handing the keys to a neighbor.
    h.state_mut().list_cursor = row;
    h.state_mut().workspaces.retain(|w| w.path != other);
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert!(h.state().list_cursor.is_none() && h.state().next.is_none());
    Ok(())
}

#[test]
fn the_list_of_possible_parents_scrolls_in_a_low_window() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, root) = tree(temp.path())?;
    for project in app.project.iter_mut().chain(&mut app.projects) {
        project.kind = ProjectKind::Git;
    }
    for n in 0..60 {
        app.workspaces.push(Workspace {
            path: root.join(format!("more{n}")),
            branch: Some(format!("More {n}")),
            head: None,
            is_main: false,
        });
    }
    let mut h = paint(app);
    h.set_size(vec2(900., 600.));
    h.run_steps(3);
    let point = |h: &mut Window, label: &str| {
        let pos = h.get_by_label_contains(label).rect().center();
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        h.run_steps(4);
    };
    h.get_by_label("Sibling").click_secondary();
    h.run_steps(4);
    point(&mut h, "Parent & Children");
    point(&mut h, "Set Parent Worktree...");
    let menu = h.get_by_label("Search worktrees").rect();
    let window = h.ctx.screen_rect();
    assert!(window.contains_rect(menu), "{menu:?}");
    let layers = h.ctx.memory(|m| m.layer_ids().collect::<Vec<_>>());
    for layer in layers {
        if let Some(area) = h.ctx.memory(|m| m.area_rect(layer.id)) {
            assert!(window.contains_rect(area), "{area:?}");
        }
    }
    Ok(())
}

/// Two projects, the open one above, and where the second one's header is.
fn two_projects(root: &Path) -> io::Result<(Window, PathBuf)> {
    let (mut app, first) = tree(root)?;
    let second = root.join("second");
    fs::create_dir(&second)?;
    let second = app.store.add(&second)?;
    app.projects = vec![app.project.clone().unwrap(), second.clone()];
    app.collapsed.insert(second.path.clone());
    app.collapsed.remove(&first);
    let h = paint(app);
    Ok((h, second.path))
}

#[test]
fn an_open_project_menu_keeps_to_its_project_when_rows_appear_above() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, second) = two_projects(temp.path())?;
    h.get_by_label("second").click_secondary();
    h.run_steps(3);
    h.get_by_label("Hide from Sidebar");
    let new = h.state().workspace.as_ref().unwrap().join("new");
    h.state_mut().workspaces.push(Workspace {
        path: new,
        branch: Some("New".into()),
        head: None,
        is_main: false,
    });
    h.run_steps(3);
    h.get_by_label("Hide from Sidebar").click();
    h.run_steps(3);
    assert_eq!(
        h.state().settings.hidden_projects,
        [second.to_string_lossy()]
    );
    Ok(())
}

#[test]
fn the_project_actions_menu_stays_open_under_the_pointer() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, second) = two_projects(temp.path())?;
    let header = h.get_by_label("second").rect().center();
    let go = |h: &mut Window, pos, click: bool| {
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        h.run_steps(2);
        for pressed in [true, false].into_iter().filter(|_| click) {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            h.run_steps(2);
        }
    };
    go(&mut h, header, false);
    let button = h.get_by_label("Project actions").rect().center();
    go(&mut h, button, true);
    let hide = h.get_by_label("Hide from Sidebar").rect().center();
    go(&mut h, hide, true);
    assert_eq!(
        h.state().settings.hidden_projects,
        [second.to_string_lossy()]
    );
    Ok(())
}

#[test]
fn a_removed_project_leaves_no_filter_and_shows_when_it_is_added_again() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, second) = two_projects(temp.path())?;
    let mut app = std::mem::replace(
        h.state_mut(),
        Desktop::new(Store::new(temp.path().join("spare")))?,
    );
    let key = second.to_string_lossy().into_owned();
    app.settings.hidden_projects = vec![key.clone()];
    app.settings.project_filter = vec![key];
    let project = app.projects[1].clone();
    app.prompt = Some(Prompt::RemoveProject(project));
    let mut h =
        Harness::builder().build_state(|ctx, app: &mut Desktop| app.prompt_dialog(ctx), app);
    configure_style(&h.ctx);
    h.run_steps(2);
    h.get_by_label("Remove").click();
    h.run_steps(3);
    let app = h.state();
    assert_eq!(app.error, None);
    assert!(app.settings.hidden_projects.is_empty() && app.settings.project_filter.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn an_app_that_cannot_open_a_location_says_so() {
    let mut h = Harness::new(|ctx| crate::toast::show(ctx, &mut None, false));
    configure_style(&h.ctx);
    for (name, command, why) in [
        ("silent", "exit 3; echo", "The command ended with"),
        (
            "colored",
            r"printf '\n\033[31mUnable to find the app\033[0m\nMore\n' >&2; exit 1; echo",
            "Unable to find the app",
        ),
        (
            "foreign",
            r"printf '\377\376\n' >&2; exit 1; echo",
            "The command ended with",
        ),
    ] {
        launch_command(&h.ctx, command, &Path::new("/nowhere").join(name));
        let said = format!("Could not open {name}. {why}");
        let deadline = Instant::now() + Duration::from_secs(90);
        while h.query_by_label_contains(&said).is_none() {
            assert!(Instant::now() < deadline, "the failure was not shown");
            std::thread::sleep(Duration::from_millis(10));
            h.step();
        }
    }
}

#[cfg(unix)]
#[test]
fn an_app_that_outlives_its_launcher_writes_on_but_not_to_the_disk() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let wrote = temp.path().join("wrote");
    // More than a pipe holds, after the launcher has ended.
    let command = "{ perl -e 'exit !-p STDERR' && sleep 1 && head -c 999999 /dev/zero >&2 && \
                   : > \"$1\"; } & exit 0; echo";
    launch_command(&egui::Context::default(), command, &wrote);
    let deadline = Instant::now() + Duration::from_secs(90);
    while !wrote.exists() {
        assert!(Instant::now() < deadline, "the app could not write");
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_worktree_whose_path_cannot_be_decoded_is_named_at_its_project() -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (mut h, _) = two_projects(&root)?;
    let project = h.state().projects[0].path.clone();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&project)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q"]);
    h.state_mut().projects[0].kind = ProjectKind::Git;
    git(&["commit", "-q", "--allow-empty", "-m", "fixture"]);
    git(&["worktree", "add", "-q", "-b", "odd", "../odd"]);
    let odd = root.join(std::ffi::OsStr::from_bytes(b"odd-\xff"));
    if std::fs::rename(root.join("odd"), &odd).is_ok() {
        let mut line = odd.as_os_str().as_bytes().to_vec();
        line.extend(b"/.git\n");
        std::fs::write(project.join(".git/worktrees/odd/gitdir"), line)?;
    }
    h.state_mut().listings_stale = true;
    let deadline = Instant::now() + Duration::from_secs(90);
    while !h.state().listings.contains_key(&project) {
        assert!(Instant::now() < deadline, "the scan did not end");
        std::thread::sleep(Duration::from_millis(10));
        let ctx = h.ctx.clone();
        h.state_mut().load_listings(&ctx);
    }
    if !odd.exists() {
        // macOS has no such names, so its scan is stood in for.
        h.state_mut()
            .listings
            .get_mut(&project)
            .unwrap()
            .left_out
            .unnamed = vec![odd];
    }
    h.run_steps(2);
    let name = &h.state().projects[0].name;
    let mark = format!("Worktree scan incomplete for {name}. Retry scan");
    h.get_by_label(&mark).hover();
    h.run_steps(4);
    h.get_by_label("Some worktrees are not shown");
    h.get_by_label("Details").click();
    h.run_steps(2);
    h.get_by_label_contains("odd-\u{fffd}: its path is not valid UTF-8");
    Ok(())
}

#[test]
fn why_a_scan_failed_is_read_and_copied_by_key() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = crate::tests::window(temp.path())?;
    let folder = temp.path().join("beta");
    fs::create_dir(&folder)?;
    let app = h.state_mut();
    let beta = app.store.add(&folder)?;
    app.projects.push(beta.clone());
    let mut why: Vec<_> = (0..40).map(|n| format!("fatal: line {n}")).collect();
    why[20] += " of https://ada:hunter2@example.com/repo.git";
    let listing = Listing {
        failed: Some(why.join("\n")),
        ..Default::default()
    };
    app.listings.insert(beta.path, listing);
    (app.readings, app.listings_stale) = (Default::default(), false);
    let mark = "Worktree scan failed for beta. Retry scan";
    let press = |h: &mut Window, key| {
        h.key_press(key);
        h.run_steps(5);
    };
    let focus = |h: &Window| {
        let node = h.query_by(|node| node.is_focused());
        node.and_then(|node| node.accesskit_node().label())
    };
    let words = |h: &Window| {
        h.output().shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(text) if text.galley.text().contains("line 39") => Some(text.pos.y),
            _ => None,
        })
    };
    h.run_steps(2);
    let node = h.get_by_label(mark);
    let told = node.accesskit_node().description().unwrap();
    assert!(told.contains("scan worktrees. fatal: line 0\n") && told.contains("line 39"));
    // The same words are shown and copied.
    assert!(told.contains("line 20 of https://example.com/repo.git"));
    node.focus();
    h.run_steps(2);
    press(&mut h, Key::Enter);
    // It scans nothing yet. What Git said is told, and the keys scroll it.
    assert!(h.state().readings.idle() && !h.state().listings_stale);
    let mut heard = h
        .query_all_by(|node| node.live() == egui::accesskit::Live::Polite)
        .filter_map(|n| n.accesskit_node().value());
    assert!(heard.any(|text| text == told));
    drop(heard);
    assert_eq!(focus(&h).as_deref(), Some("Details"));
    // The menu is whole in the smallest window too.
    let size = h.ctx.screen_rect().size();
    h.state_mut().show_side(crate::side_room::Side::Left);
    h.set_size(egui::vec2(380.0, 240.0));
    h.run_steps(5);
    let last = h.get_by_label("Copy details").rect();
    assert!(last.height() > 14.0 && last.bottom() < 240.0, "{last:?}");
    h.set_size(size);
    h.run_steps(5);
    let top = words(&h).unwrap();
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::End);
    assert!(words(&h).unwrap() < top - 100.);
    press(&mut h, Key::Tab);
    assert_eq!(focus(&h).as_deref(), Some("Retry scan"));
    press(&mut h, Key::ArrowDown);
    assert_eq!(focus(&h).as_deref(), Some("Copy details"));
    press(&mut h, Key::Enter);
    h.get_by_label("Copied details");
    assert_eq!((words(&h), focus(&h).as_deref()), (None, Some(mark)));
    assert!(h.state().readings.idle() && !h.state().listings_stale);
    press(&mut h, Key::Enter);
    press(&mut h, Key::Tab);
    assert_eq!(focus(&h).as_deref(), Some("Retry scan"));
    press(&mut h, Key::Enter);
    let deadline = Instant::now() + Duration::from_secs(90);
    while h.query_by_label(mark).is_some() {
        assert!(Instant::now() < deadline, "it did not scan again");
        std::thread::sleep(Duration::from_millis(10));
        h.step();
    }
    Ok(())
}

#[test]
fn the_command_folds_the_children_of_the_open_workspace_or_else_its_parent_s() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, root) = tree(temp.path())?;
    app.workspace = Some(root.join("other"));
    let mut h = paint(app);
    let toggle = |h: &mut Window, workspace: &str| {
        h.state_mut().workspace = Some(root.join(workspace));
        h.run_steps(2);
        h.state_mut().toggle_children();
        h.run_steps(2);
    };
    // Neither it nor a parent has any.
    assert!(h.state().child_fold().is_none());
    toggle(&mut h, "other");
    assert!(h.state().collapsed.is_empty());
    // Its own children.
    let own = |h: &Window, path: &str| {
        h.state()
            .collapsed
            .contains(&children_key(&root.join(path)))
    };
    toggle(&mut h, "work");
    assert!(own(&h, "work") && card(&h, "Nested").is_none());
    toggle(&mut h, "work");
    assert!(!own(&h, "work") && card(&h, "Nested").is_some());
    // One without children folds its parent, and unfolds it while it is out of sight itself.
    h.state_mut().sidebar_open = false;
    toggle(&mut h, "deep");
    assert!(own(&h, "work") && card(&h, "Nested").is_none());
    assert!(!h.state().sidebar_open);
    toggle(&mut h, "deep");
    assert!(!own(&h, "work") && card(&h, "Nested").is_some());
    assert!(h.state().sidebar_open);
    // The card with the list's keyboard comes first.
    let row = h.state().card_order[0].clone();
    assert_eq!(row.1, root);
    h.state_mut().list_cursor = Some(row);
    assert_eq!(h.state().child_fold(), Some(children_key(&root)));
    Ok(())
}

#[test]
fn the_order_without_the_list_in_view_is_the_one_it_shows() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, second) = two_projects(temp.path())?;
    let first = h.state().workspace.clone().unwrap();
    h.state_mut().collapsed.clear();
    h.state_mut()
        .metadata
        .get_mut(&first.join("sibling"))
        .unwrap()
        .pinned = true;
    let mut seen = std::collections::BTreeSet::new();
    for group in [
        Group::Project,
        Group::None,
        Group::Status,
        Group::PullRequest,
    ] {
        let changes: [fn(&mut Desktop, &Path, &Path); 8] = [
            |_, _, _| {},
            |app, _, _| app.settings.cards.repeat_pinned = true,
            |app, first, _| {
                app.collapsed.insert(children_key(first));
            },
            |app, first, _| {
                app.collapsed.insert(first.to_owned());
            },
            |app, _, _| app.collapsed.extend(app.card_group_keys()),
            |app, _, second| app.settings.hidden_projects = vec![second.to_string_lossy().into()],
            |app, _, second| app.settings.project_filter = vec![second.to_string_lossy().into()],
            |app, _, _| app.filter = "nested".into(),
        ];
        for (at, change) in changes.into_iter().enumerate() {
            let app = h.state_mut();
            app.settings.view.group = group;
            app.settings.cards.repeat_pinned = false;
            app.settings.hidden_projects.clear();
            app.settings.project_filter.clear();
            app.collapsed.clear();
            app.filter.clear();
            change(app, &first, &second);
            h.run_steps(2);
            let drawn = h.state().card_order.clone();
            assert!(h.state().listed_order() == drawn, "{at}");
            seen.insert(drawn.into_iter().map(|(_, path)| path).collect::<Vec<_>>());
        }
    }
    // The changes did change the list.
    assert!(seen.len() > 5, "{}", seen.len());
    Ok(())
}
