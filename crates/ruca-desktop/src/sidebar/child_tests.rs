//! Exercise the rendered sidebar in isolation. No external project discovery,
//! terminal program, or user profile is needed by these fixtures.
use super::*;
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
    app.listings_job = None;
    app.settings.sort_by_name = false;
    app.settings.sort_by_activity = false;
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
    assert!(h.query_by_label("Nested").is_none());
    assert!(h.query_by_label("Direct").is_none());
    assert_eq!(
        h.state().workspace.as_deref(),
        Some(root.join("other").as_path())
    );
    assert!(h.state().next.is_none());
    h.state_mut().collapse_projects();
    h.run_steps(2);
    assert!(h.query_by_label("Parent").is_none());
    h.state_mut().collapse_projects();
    h.run_steps(2);
    h.get_by_label("Show 2 child workspaces").click();
    h.run_steps(3);
    h.get_by_label("Nested");
    assert!(h.state().metadata[&root.join("deep")].unread);
    assert!(h.state().renaming.is_none());
    Ok(())
}

fn title_dot(h: &Window, title: &str, color: Color32) -> bool {
    let rect = h.get_by_label(title).rect();
    h.output().shapes.iter().any(|clipped| {
        matches!(
            &clipped.shape, egui::Shape::Circle(dot)
                if rect.contains(dot.center) && dot.radius == 3.5 && dot.fill == color
        )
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
    assert!(!title_dot(&h, "Parent", p.unread));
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
    assert_eq!(h.state().unread_threads(), 2);
    // Keep the count and full accessible status in a narrow pinned card.
    h.state_mut().metadata.get_mut(&root).unwrap().pinned = true;
    h.set_size(vec2(220., 880.)).run_steps(3);
    let toggle = h.get_by_label("Show 2 child workspaces");
    assert!(toggle.rect().width() < full);
    assert!(toggle.rect().left() - h.get_by_label("Parent").rect().left() > 95.);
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
    let parent = h.get_by_label("Parent").rect();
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
    assert!(h.query_by_label("Nested").is_none());
    assert_eq!(h.state().visible_workspace_position(), Some(1));
    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, Command::FocusWorkspaces);
    assert_eq!(h.state().list_cursor, Some(1));
    h.key_press(Key::ArrowDown);
    h.run_steps(2);
    assert_eq!(h.state().list_cursor, Some(2));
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
    assert!(h.query_by_label("Parent").is_none());
    h.state_mut().scroll_to_current = true;
    h.run_steps(3);
    h.get_by_label("Nested");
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
    h.get_by_label("Nested");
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
    assert!(h.query_by_label("Direct").is_none());
    h.get_by_label("Nested");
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
    h.get_by_label("Nested");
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
    let cards = nest(cards, |p| p.to_path_buf(), &parents);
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
    let target = h.get_by_label("Other").rect().center();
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
    h.get_by_label("Nested");
    assert_eq!(
        h.state().metadata[&root.join("work")].parent.as_ref(),
        Some(&root)
    );
    assert!(h.state().ordering.is_none() && h.state().error.is_none());
    Ok(())
}
