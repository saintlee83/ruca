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

#[cfg(target_os = "macos")]
#[test]
fn the_dock_counts_what_is_unread_in_activity_while_its_setting_is_on() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    let chats = [turn(app, &path, "One")?, turn(app, &path, "Two")?];
    let mut tabs = vec![Tab::Browser];
    tabs.extend(chats.map(|id| Tab::Conversation(id, "Chat".into())));
    app.benches.insert(path.clone(), Tabs::new(tabs, 0));
    refresh(&mut h);
    let mark = |h: &mut Harness<'_, Desktop>, read| {
        h.state_mut().mark_items(&chats.map(ThreadKey::Chat), read);
        h.run_steps(1);
    };
    mark(&mut h, false);
    assert_eq!(
        (h.state().unread_threads(), &*h.state().dock_badge),
        (2, "")
    );
    h.state_mut().settings.dock_unread_badge = true;
    h.run_steps(1);
    assert_eq!(h.state().dock_badge, "2");
    h.state_mut().visit_chat_thread(path, chats[0]);
    h.run_steps(1);
    assert_eq!(h.state().dock_badge, "1");
    mark(&mut h, true);
    assert_eq!(h.state().dock_badge, "");
    mark(&mut h, false);
    assert!(!h.state().dock_badge.is_empty());
    h.state_mut().settings.dock_unread_badge = false;
    h.run_steps(1);
    assert_eq!(h.state().dock_badge, "");
    Ok(())
}

#[test]
fn a_chat_that_cannot_be_read_keeps_its_state_and_leaves_the_others_alone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    let broken = turn(app, &path, "Broken")?;
    let good = turn(app, &path, "Good")?;
    let tabs = vec![
        Tab::Browser,
        Tab::Conversation(broken, "Broken".into()),
        Tab::Conversation(good, "Good".into()),
    ];
    app.benches.insert(path.clone(), Tabs::new(tabs, 0));
    refresh(&mut h);
    assert_eq!(h.state().threads().len(), 2);
    let app = h.state_mut();
    let db = Connection::open(app.store.profile_dir().join("sessions/chats.sqlite3")).unwrap();
    db.execute(
        "UPDATE chats SET cwd=x'00' WHERE id=?",
        [broken.to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO turns(chat,session,prompt,state,created,finished) VALUES(?,?,'more','completed',1,?)",
        params![good.to_string(), Uuid::new_v4().to_string(), now_ms()],
    )
    .unwrap();
    refresh(&mut h);
    let unread = |id| {
        let threads = h.state().threads();
        threads
            .iter()
            .find(|t| t.key == ThreadKey::Chat(id))
            .map(|t| t.unread)
    };
    assert_eq!((unread(good), unread(broken)), (Some(true), Some(false)));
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
                terminal: None,
                cwd: path.clone(),
                provider: "claude",
                turn: Some(n),
                state: state.into(),
                asking: false,
                created_ms: None,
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
fn a_mark_as_read_leaves_the_answer_that_no_row_showed_yet() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    let id = Uuid::new_v4();
    let tab = Tab::Conversation(id, "Chat".into());
    app.benches
        .insert(path.clone(), Tabs::new(vec![Tab::Browser, tab], 0));
    let snapshot = |state: &str, finished_ms| {
        vec![(
            id,
            path.clone(),
            Snapshot {
                terminal: None,
                cwd: path.clone(),
                provider: "claude",
                turn: Some(1),
                state: state.into(),
                asking: false,
                created_ms: None,
                finished_ms,
            },
        )]
    };
    app.inbox.native.accept(snapshot("running", None), None);
    // It ends here, and the next read of the chat finds that out.
    let ended = Some(now_ms());
    app.mark_shown(&ctx, &[ThreadKey::Chat(id)], true);
    app.inbox.native.accept(snapshot("completed", ended), None);
    assert_eq!(app.unread_threads(), 1);
    app.mark_shown(&ctx, &[ThreadKey::Chat(id)], true);
    app.inbox.native.accept(snapshot("completed", ended), None);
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
                terminal: None,
                cwd: "work".into(),
                provider: "codex",
                turn,
                state: if turn.is_some() {
                    "completed".into()
                } else {
                    String::new()
                },
                asking: false,
                created_ms: finished,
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
    visit_other(false)
}

#[test]
fn workspace_card_chat_waits_for_dirty_confirmation_before_acknowledging_or_focusing()
-> io::Result<()> {
    visit_other(true)
}

fn visit_other(card: bool) -> io::Result<()> {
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
    if card {
        let db = Connection::open(app.store.profile_dir().join("sessions/chats.sqlite3")).unwrap();
        db.execute(
            "UPDATE chats SET thread=? WHERE id=?",
            params![Uuid::new_v4().to_string(), id.to_string()],
        )
        .unwrap();
    }
    let mut unsent = Chat::of(id);
    unsent.add_to_composer("미전송 작업");
    app.conversations.insert(id, unsent);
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
    app.activity_view = !card;
    let mut h = Harness::builder()
        .with_size(crate::egui::vec2(1320., 800.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    refresh(&mut h);
    h.state_mut().mark_items(&[ThreadKey::Chat(id)], false);
    h.run_steps(3);
    let until = Instant::now() + Duration::from_secs(10);
    while h.query_by_label("Inspect deployment").is_none() {
        h.step();
        assert!(Instant::now() < until, "inactive workspace never appeared");
    }
    let mut previous = None;
    if card {
        h.get_by_role_and_label(
            crate::egui::accesskit::Role::MultilineTextInput,
            "notes.txt",
        )
        .focus();
        h.run_steps(3);
        previous = h.ctx.memory(|m| m.focused());
        assert!(previous.is_some());
        // Continuing a background chat must also wait for this decision.
        card_row(&h, "Inspect deployment", true);
        h.run_steps(4);
        h.get_by_label("Continue in terminal").click();
        h.run_steps(4);
        h.get_by_label("Unsaved Changes");
        h.get_by_label("Cancel").click();
        h.run_steps(5);
        assert!(h.state().session_starts.is_empty());
        assert_eq!(h.state().workspace.as_ref(), Some(&start));
        assert_eq!(h.state().unread_threads(), 1);
        assert_eq!(h.ctx.memory(|m| m.focused()), previous);
    }
    for confirm in ["Cancel", "Save"] {
        if card && confirm == "Save" {
            card_row(&h, "Inspect deployment", true);
            h.run_steps(4);
            h.get_by_label("Open").click();
        } else {
            h.get_by_label("Inspect deployment").click();
        }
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
        if card && confirm == "Cancel" {
            assert_eq!(h.state().workspace.as_ref(), Some(&start));
            assert_eq!(h.state().unread_threads(), 1);
            assert_eq!(
                h.state().explorer.as_ref().unwrap().documents[0].text,
                "pending edits"
            );
            assert_eq!(h.ctx.memory(|m| m.focused()), previous);
        }
    }
    assert_eq!(h.state().workspace.as_ref(), Some(&other));
    let tabs = &h.state().benches[&other];
    assert_eq!(tabs.front, 1);
    assert_eq!(tabs.list.len(), 2);
    assert!(tabs.in_group(1));
    let chat = &h.state().conversations[&id];
    assert_eq!(chat.composer(), "미전송 작업");
    assert!(chat.composer_input.is_some());
    assert_eq!(h.ctx.memory(|m| m.focused()), chat.composer_input);
    assert_eq!(h.state().unread_threads(), 0);
    assert!(std::fs::read_to_string(start.join("notes.txt"))?.contains("pending edits"));
    Ok(())
}

fn card_row(h: &Harness<'_, Desktop>, label: &str, secondary: bool) {
    let row = h
        .get_all_by_label(label)
        .find(|n| n.rect().left() < 250.)
        .unwrap_or_else(|| panic!("missing workspace card row {label}"));
    if secondary {
        row.click_secondary()
    } else {
        row.click()
    }
}

mod cards;
mod restart;
mod tab_marks;

#[test]
fn only_an_open_chat_of_an_awake_workspace_counts_as_idle() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    let open = turn(app, &path, "Open")?;
    turn(app, &path, "Closed")?;
    let tabs = vec![Tab::Browser, Tab::Conversation(open, "Open".into())];
    app.benches.insert(path.clone(), Tabs::new(tabs, 0));
    assert_eq!(app.idle_open_chats(), HashSet::from([open]));
    app.benches.get_mut(&path).unwrap().asleep = true;
    assert!(app.idle_open_chats().is_empty());
    Ok(())
}

#[test]
fn threads_out_of_sight_are_not_laid_out() -> io::Result<()> {
    let mut frames = vec![];
    for threads in [100, 400] {
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        let app = h.state_mut();
        let path = root.path().join("elsewhere");
        let ids: Vec<_> = (0..threads).map(|_| Uuid::new_v4()).collect();
        let tab = |(n, id): (usize, &Uuid)| Tab::Conversation(*id, format!("Thread {n}"));
        let tabs = ids.iter().enumerate().map(tab).collect();
        app.benches.insert(path.clone(), Tabs::new(tabs, 0));
        let feed = &mut app.inbox.native;
        let row = |id: &Uuid| {
            let snapshot = Snapshot {
                terminal: None,
                cwd: path.clone(),
                provider: "claude",
                turn: Some(1),
                state: "completed".into(),
                asking: false,
                created_ms: None,
                finished_ms: None,
            };
            (*id, path.clone(), snapshot)
        };
        feed.accept(ids.iter().map(row).collect(), None);
        // No chat of the store answers to these: do not look.
        feed.requested = ids.iter().map(|id| (*id, path.clone())).collect();
        feed.last = Some(Instant::now() + Duration::from_secs(3600));
        app.activity_view = true;
        app.sidebar_open = true;
        h.run_steps(4);
        assert_eq!(h.state().threads().len(), threads);
        h.get_by_label("Select Thread 0");
        frames.push(h.ctx.fonts(|fonts| fonts.num_galleys_in_cache()));
        // The bell's count goes on with the list closed, and only looks at what is unread.
        let app = h.state_mut();
        app.activity_view = false;
        app.inbox.native.rows.get_mut(&ids[0]).unwrap().unseen = true;
        assert_eq!(app.threads().iter().filter(|t| t.unread).count(), 1);
        LOOKUPS.set(0);
        assert_eq!(app.unread_threads(), 1);
        assert_eq!(LOOKUPS.get(), 1);
        // A card goes through the chats of its own workspace alone.
        let own = app.workspace.clone().unwrap();
        LOOKUPS.set(0);
        assert_eq!(app.native_threads(Some(&own)).count(), 0);
        assert_eq!(LOOKUPS.get(), 0);
    }
    assert!(frames[1] < frames[0] + 10, "{frames:?}");
    Ok(())
}
