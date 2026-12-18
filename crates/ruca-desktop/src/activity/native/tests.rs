use super::*;
use crate::tabs::Tabs;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::chat::Provider;
use rusqlite::{Connection, params};
use std::io;

fn refresh(h: &mut Harness<'_, Desktop>) {
    h.state_mut().inbox.native.last = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        h.run_steps(2);
        if h.state().inbox.native.job.is_none() {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn turn(app: &Desktop, folder: &Path, title: &str) -> io::Result<Uuid> {
    let id = app.sessions.chats()?.create(folder, Provider::Codex)?;
    let db = Connection::open(app.store.profile_dir().join("sessions/chats.sqlite3")).unwrap();
    db.execute("INSERT INTO turns(chat,session,prompt,answer,state,created,finished) VALUES(?,?,?,?,?,?,?)",
        params![id.to_string(),Uuid::new_v4().to_string(),title,"test response","completed",1234,4321]).unwrap();
    Ok(id)
}

#[test]
fn native_activity_ignores_history_and_empty_chats_and_opens_the_existing_tab() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    let id = turn(app, &path, "Build documentation")?;
    let blank = app.sessions.chats()?.create(&path, Provider::Claude)?;
    let imported = crate::agent_list::fixture(
        &app.sessions,
        &path,
        Provider::Claude,
        "Previous project",
        1,
    )?;
    let elsewhere = root.path().join("other");
    std::fs::create_dir(&elsewhere)?;
    let foreign = turn(app, &elsewhere, "Different workspace")?;
    app.benches.insert(
        path.clone(),
        Tabs::new(
            vec![
                Tab::Browser,
                Tab::Conversation(id, "Build documentation".into()),
                Tab::Conversation(blank, "Empty".into()),
                Tab::Conversation(imported, "Archive".into()),
                Tab::Conversation(foreign, "Wrong folder".into()),
            ],
            0,
        ),
    );
    app.activity_view = true;
    app.sidebar_open = true;
    refresh(&mut h);
    let items = h.state().threads();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].key, ThreadKey::Chat(id));
    assert_eq!(items[0].agent, "codex");
    let first = items[0].title.clone();
    h.state_mut().mark_items(&[ThreadKey::Chat(id)], false);
    h.run_steps(3);
    assert_eq!(h.state().unread_threads(), 1);
    h.get_all_by_label(&first)
        .min_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap()
        .click();
    h.run_steps(5);
    assert!(matches!(h.state().front_tab(),Some(Tab::Conversation(current,_)) if *current==id));
    assert_eq!(h.state().benches[&path].list.len(), 5);
    assert_eq!(h.state().unread_threads(), 0);
    h.state_mut().close_tab(&path, 1);
    h.run_steps(4);
    assert!(h.state().threads().is_empty());
    h.state_mut().visit_chat_thread(path.clone(), id);
    assert_eq!(h.state().benches[&path].list.len(), 4);
    Ok(())
}

#[test]
fn native_read_marks_cannot_address_a_terminal_with_the_same_uuid() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let app = h.state_mut();
    let id = Uuid::new_v4();
    let path = app.workspace.clone().unwrap();
    app.benches.insert(
        path.clone(),
        Tabs::new(
            vec![Tab::Browser, Tab::Conversation(id, "Compile".into())],
            0,
        ),
    );
    let snapshot = |state: &str, n| {
        vec![(
            id,
            path.clone(),
            Snapshot {
                cwd: path.clone(),
                provider: "claude",
                turn: Some(n),
                state: state.into(),
                finished_ms: None,
            },
        )]
    };
    app.inbox.native.accept(snapshot("running", 1), None);
    assert_eq!(app.threads()[0].status, "Working");
    app.inbox.native.accept(snapshot("completed", 1), None);
    assert_eq!(app.threads()[0].status, "Done");
    assert_eq!(app.unread_threads(), 1);
    app.mark_threads(&[id], true);
    assert_eq!(app.unread_threads(), 1);
    app.mark_items(&[ThreadKey::Chat(id)], true);
    app.inbox.native.accept(snapshot("completed", 1), None);
    assert_eq!(app.unread_threads(), 0);
    app.inbox.native.accept(snapshot("failed", 2), None);
    assert_eq!(app.threads()[0].status, "Needs attention");
    app.inbox.native.accept(snapshot("failed", 2), Some(id));
    assert_eq!(app.unread_threads(), 0);
    Ok(())
}

#[test]
fn a_fast_first_turn_is_unread_even_when_no_poll_caught_it_running() {
    let id = Uuid::new_v4();
    let snapshot = |turn, finished| {
        vec![(
            id,
            PathBuf::from("work"),
            Snapshot {
                cwd: "work".into(),
                provider: "codex",
                turn,
                state: if turn.is_some() {
                    "completed".into()
                } else {
                    String::new()
                },
                finished_ms: finished,
            },
        )]
    };
    let mut feed = Feed {
        started: Started(100),
        ..Default::default()
    };
    feed.accept(snapshot(None, None), None);
    assert!(!feed.rows[&id].unseen);
    feed.accept(snapshot(Some(1), Some(105)), None);
    assert!(feed.rows[&id].unseen);
    feed.read(id);
    feed.accept(snapshot(Some(1), Some(105)), None);
    assert!(!feed.rows[&id].unseen);
    let mut new = Feed {
        started: Started(100),
        ..Default::default()
    };
    new.accept(snapshot(Some(1), Some(105)), None);
    assert!(new.rows[&id].unseen);
    let mut old = Feed {
        started: Started(100),
        ..Default::default()
    };
    old.accept(snapshot(Some(1), Some(50)), None);
    assert!(!old.rows[&id].unseen);
    old.read_through.insert(id, 120);
    old.accept(snapshot(Some(2), Some(110)), None);
    assert!(!old.rows[&id].unseen);
}

#[test]
fn another_workspaces_native_chat_waits_for_a_dirty_document_and_reuses_the_saved_group()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let store = crate::Store::new(temp.path().join("profile"));
    for project in ["one", "two"] {
        let path = temp.path().join(project);
        std::fs::create_dir(&path)?;
        std::fs::write(path.join("notes.txt"), "original")?;
        store.add(&path)?;
    }
    let mut app = Desktop::new(store)?;
    let start = app.workspace.clone().unwrap();
    let other = app
        .projects
        .iter()
        .find(|p| p.path != start)
        .unwrap()
        .path
        .clone();
    let id = turn(&app, &other, "Inspect deployment")?;
    let mut tabs = Tabs::new(
        vec![
            Tab::Browser,
            Tab::Conversation(id, "Inspect deployment".into()),
        ],
        0,
    );
    tabs.move_to_group(1, true, false, false);
    tabs.focus(0);
    app.benches.insert(other.clone(), tabs);
    let original = app.explorer.as_mut().unwrap();
    original.preview("notes.txt".into())?;
    original.documents[0].text = "pending edits".into();
    app.benches.insert(
        start.clone(),
        Tabs::new(vec![Tab::File("notes.txt".into())], 0),
    );
    app.sidebar_open = true;
    app.activity_view = true;
    let mut h = Harness::builder()
        .with_size(crate::egui::vec2(1320., 800.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    refresh(&mut h);
    h.state_mut().mark_items(&[ThreadKey::Chat(id)], false);
    h.run_steps(3);
    for confirm in ["Cancel", "Save"] {
        h.get_by_label("Inspect deployment").click();
        h.run_steps(4);
        h.get_by_label("Unsaved Changes");
        assert_eq!(h.state().workspace.as_ref(), Some(&start));
        assert_eq!(h.state().unread_threads(), 1);
        assert_eq!(h.state().benches[&other].front, 0);
        let y = h.get_by_label("Cancel").rect().center().y;
        h.get_all_by_label(confirm)
            .find(|node| (node.rect().center().y - y).abs() < 4.)
            .unwrap()
            .click();
        h.run_steps(5);
    }
    assert_eq!(h.state().workspace.as_ref(), Some(&other));
    let tabs = &h.state().benches[&other];
    assert_eq!(tabs.front, 1);
    assert_eq!(tabs.list.len(), 2);
    assert!(tabs.in_group(1));
    assert_eq!(h.state().unread_threads(), 0);
    assert!(std::fs::read_to_string(start.join("notes.txt"))?.contains("pending edits"));
    Ok(())
}
