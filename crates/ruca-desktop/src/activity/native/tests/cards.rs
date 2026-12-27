//! Exercise the actual workspace card, including popup and split focus.
use super::*;

#[test]
fn workspace_card_native_chat_marks_and_opens_the_existing_composer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    let id = turn(app, &path, "Deploy native")?;
    let mut pane = Chat::of(id);
    pane.add_to_composer("unsent 한글");
    app.conversations.insert(id, pane);
    app.benches.insert(
        path.clone(),
        Tabs::new(
            vec![Tab::Browser, Tab::Conversation(id, "Deploy native".into())],
            0,
        ),
    );
    app.sidebar_open = true;
    app.activity_view = false;
    refresh(&mut h);
    card_row(&h, "Deploy native", true);
    h.run_steps(4);
    h.get_by_label("Mark Unread").click();
    h.run_steps(3);
    assert_eq!(h.state().unread_threads(), 1);
    assert!(h.state().session_marks(&path).1);
    assert_eq!(h.state().benches[&path].front, 0);
    card_row(&h, "Deploy native", false);
    h.run_steps(5);
    assert_eq!(h.state().unread_threads(), 0);
    assert_eq!(h.state().benches[&path].front, 1);
    let pane = &h.state().conversations[&id];
    assert!(pane.composer().contains("unsent 한글"));
    assert!(pane.composer_input.is_some());
    assert_eq!(h.ctx.memory(|m| m.focused()), pane.composer_input);
    Ok(())
}

fn row_description(h: &Harness<'_, Desktop>, title: &str) -> Option<String> {
    use egui_kittest::kittest::NodeT;
    h.query_all_by_label(title)
        .find(|n| n.rect().left() < 180.)
        .and_then(|n| n.accesskit_node().description())
}

fn copied<'a>(h: &'a Harness<'_, Desktop>) -> Option<&'a str> {
    h.output()
        .platform_output
        .commands
        .iter()
        .find_map(|c| match c {
            crate::egui::OutputCommand::CopyText(text) => Some(text.as_str()),
            _ => None,
        })
}

#[test]
fn workspace_card_reveals_only_live_native_sessions_and_never_the_input_draft() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    let blank = app.sessions.chats()?.create(&path, Provider::Claude)?;
    let sent = turn(app, &path, "Source title")?;
    let archive =
        crate::agent_list::fixture(&app.sessions, &path, Provider::Claude, "Not open", 1)?;
    let elsewhere = root.path().join("elsewhere");
    std::fs::create_dir(&elsewhere)?;
    let foreign = turn(app, &elsewhere, "Another owner")?;
    let draft = Uuid::new_v4();
    let mut tabs = Tabs::new(
        vec![
            Tab::Browser,
            Tab::Conversation(sent, "Source title".into()),
            Tab::Chat,
            Tab::Conversation(blank, "First request pending".into()),
            Tab::Draft(draft),
            Tab::Conversation(archive, "Archived session".into()),
            Tab::Conversation(foreign, "Different workspace".into()),
        ],
        0,
    );
    tabs.titles
        .insert(tabs.list[1].key(), "Renamed thread".into());
    let mut composer = Chat::default();
    composer.add_to_composer("private unsent text");
    tabs.chat_drafts.insert(draft, composer);
    app.chat_panes.insert(path.clone(), Chat::of(sent));
    app.benches.insert(path.clone(), tabs);
    app.activity_view = false;
    app.sidebar_open = true;
    refresh(&mut h);
    assert_eq!(h.state().threads().len(), 1);
    assert_eq!(h.state().native_threads(Some(&path)).count(), 2);
    h.get_by_label("All 2 agents idle");
    assert!(row_description(&h, "Renamed thread").is_some());
    assert!(
        row_description(&h, "First request pending")
            .unwrap()
            .contains("Idle")
    );
    for title in [
        "Archived session",
        "Different workspace",
        "private unsent text",
        "Source title",
    ] {
        assert!(row_description(&h, title).is_none());
    }
    card_row(&h, "First request pending", true);
    h.run_steps(3);
    h.get_by_label("Open");
    h.get_by_label("Workspace");
    assert!(h.query_by_label("Continue in terminal").is_none());
    assert!(h.query_by_label("Mark Unread").is_none());
    h.get_by_label("Copy ID").click();
    h.step();
    assert_eq!(
        copied(&h),
        Some(format!("orcaTabId: chat:{blank}\ntabKind: chat\norcaSessionId: {blank}").as_str())
    );
    assert_eq!(
        h.state().benches[&path].chat_drafts[&draft].composer(),
        "private unsent text"
    );
    assert_eq!(h.state().benches[&path].front, 0);
    Ok(())
}

#[test]
fn workspace_card_overflow_and_fold_keep_the_hidden_agent_state_and_do_not_hide_the_last_row()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    let one = turn(app, &path, "First chat")?;
    let two = turn(app, &path, "Second chat")?;
    let three = turn(app, &path, "Third chat")?;
    app.benches.insert(
        path.clone(),
        Tabs::new(
            vec![
                Tab::Browser,
                Tab::Conversation(one, "First chat".into()),
                Tab::Conversation(two, "Second chat".into()),
                Tab::Conversation(three, "Third chat".into()),
            ],
            0,
        ),
    );
    app.sidebar_open = true;
    app.activity_view = false;
    app.settings.compact_cards = true;
    refresh(&mut h);
    let feed = &mut h.state_mut().inbox.native;
    feed.last = Some(Instant::now() + Duration::from_secs(60));
    feed.accept(
        [(one, "running"), (two, "failed"), (three, "completed")]
            .into_iter()
            .map(|(id, state)| {
                (
                    id,
                    path.clone(),
                    Snapshot {
                        terminal: None,
                        cwd: path.clone(),
                        provider: "codex",
                        turn: Some(2),
                        state: state.into(),
                        asking: false,
                        created_ms: None,
                        finished_ms: None,
                    },
                )
            })
            .collect(),
        None,
    );
    // A live native session can already have a provider thread. Expose the
    // same explicit action as Continue in CLI without submitting anything.
    feed.rows.get_mut(&one).unwrap().snapshot.terminal =
        ruca_sessions::TerminalChat::new(one, Provider::Codex, &Uuid::new_v4().to_string());
    h.run_steps(3);
    assert!(
        row_description(&h, "First chat")
            .unwrap()
            .contains("Working")
    );
    assert!(row_description(&h, "Second chat").is_none());
    assert_eq!(h.state().session_marks(&path), (true, true));
    assert_eq!(h.state().unread_threads(), 2);
    // Its arc turns without asking for every frame of the display. A background read that ends
    // just then asks for one more.
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let input = crate::egui::RawInput {
            predicted_dt: 0.,
            ..h.input().clone()
        };
        let ctx = h.ctx.clone();
        let output = ctx.run(input, |ctx| h.state_mut().show(ctx));
        let delay = output.viewport_output[&crate::egui::ViewportId::ROOT].repaint_delay;
        if !delay.is_zero() {
            break;
        }
        assert!(Instant::now() < until, "The window never rests.");
    }
    card_row(&h, "First chat", true);
    h.run_steps(3);
    h.get_by_label("Continue in terminal");
    h.key_press(crate::egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().session_starts.is_empty());
    h.get_by_label("2 more agents").click();
    h.run_steps(3);
    let summary = "3 agents: 1 needs attention, 1 working, 1 done";
    h.get_by_label(summary);
    let second = row_description(&h, "Second chat").unwrap();
    assert!(second.contains("Needs attention") && second.contains("Unread"));
    assert!(row_description(&h, "Third chat").unwrap().contains("Done"));
    assert_eq!(h.state().benches[&path].front, 0);
    h.get_by_label(summary).click();
    h.run_steps(3);
    assert!(row_description(&h, "Second chat").is_none());
    assert_eq!(h.state().session_marks(&path), (true, true));
    h.state_mut().settings.compact_cards = false;
    h.run_steps(3);
    h.get_by_label(summary).click();
    h.run_steps(3);
    assert!(row_description(&h, "First chat").is_none());
    h.state_mut().close_tab(&path, 3);
    h.state_mut().close_tab(&path, 2);
    // Keep the injected running snapshot stable; the SQLite fixture itself
    // stores a completed turn, which a fresh poll would correctly mark unread.
    h.state_mut()
        .inbox
        .native
        .requested
        .retain(|id, _| *id == one);
    h.run_steps(4);
    assert!(row_description(&h, "First chat").is_some());
    assert_eq!(h.state().unread_threads(), 0);
    Ok(())
}

#[test]
fn workspace_card_keeps_chat_and_terminal_references_distinct_even_for_the_same_uuid()
-> io::Result<()> {
    use crate::{split::Split, terminal::Terminal};
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    // A directory cannot start an agent. Reuse the failed session's local ID.
    assert!(app.sessions.start(&path, &[], &path).is_err());
    let id = app.sessions.list()?.first().unwrap().id;
    let mut pane = Terminal::attach(app.sessions.open(id)?)?;
    pane.title = "codex".into();
    pane.name = Some("Shell worker".into());
    pane.ended = false;
    pane.unseen = false;
    pane.rung = false;
    pane.defer_focus();
    app.benches.insert(
        path.clone(),
        Tabs::new(
            vec![
                Tab::Browser,
                Tab::Terminal(Split::Leaf(pane)),
                Tab::Conversation(id, "Chat worker".into()),
            ],
            0,
        ),
    );
    let later = Instant::now() + Duration::from_secs(60);
    app.polled_at = later;
    app.sidebar_open = true;
    app.activity_view = false;
    let feed = &mut app.inbox.native;
    feed.last = Some(later);
    feed.job = None;
    feed.requested.insert(id, path.clone());
    feed.accept(
        vec![(
            id,
            path.clone(),
            Snapshot {
                terminal: None,
                cwd: path.clone(),
                provider: "codex",
                turn: Some(1),
                state: "completed".into(),
                asking: false,
                created_ms: Some(1),
                finished_ms: Some(1),
            },
        )],
        None,
    );
    h.run_steps(4);
    h.get_by_label("All 2 agents idle");
    for title in ["Shell worker", "Chat worker"] {
        card_row(&h, title, true);
        h.run_steps(4);
        h.get_by_label("Mark Unread").click();
        h.run_steps(3);
    }
    assert_eq!(h.state().unread_threads(), 2);
    card_row(&h, "Chat worker", true);
    h.run_steps(4);
    h.state_mut()
        .benches
        .get_mut(&path)
        .unwrap()
        .list
        .swap(1, 2);
    h.run_steps(3);
    h.get_by_label("Mark Read").click();
    h.run_steps(3);
    assert_eq!(h.state().unread_threads(), 1);
    assert!(
        row_description(&h, "Shell worker")
            .unwrap()
            .contains("Unread")
    );
    assert!(
        !row_description(&h, "Chat worker")
            .unwrap()
            .contains("Unread")
    );
    card_row(&h, "Shell worker", true);
    h.run_steps(3);
    h.get_by_label("Copy ID").click();
    h.step();
    assert_eq!(
        copied(&h),
        Some(format!("orcaTabId: {id}\ntabKind: terminal").as_str())
    );
    assert_eq!(h.state().benches[&path].front, 0);
    Ok(())
}

#[test]
fn workspace_card_menu_keeps_an_unsent_draft_and_only_open_changes_tabs() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    let id = turn(app, &path, "Background chat")?;
    let draft = Uuid::new_v4();
    let mut tabs = Tabs::new(
        vec![
            Tab::Draft(draft),
            Tab::Conversation(id, "Background chat".into()),
        ],
        0,
    );
    tabs.chat_draft(draft, &app.installed_agents)
        .add_to_composer("원본 초안");
    app.benches.insert(path.clone(), tabs);
    app.sidebar_open = true;
    app.activity_view = false;
    refresh(&mut h);
    let field = h.state().benches[&path].chat_drafts[&draft]
        .composer_input
        .unwrap();
    h.ctx.memory_mut(|m| m.request_focus(field));
    h.run_steps(3);
    for action in ["Mark Unread", "Copy ID", "Mark Read", "Escape"] {
        card_row(&h, "Background chat", true);
        h.run_steps(3);
        if action == "Escape" {
            h.key_press(crate::egui::Key::Escape);
        } else {
            h.get_by_label(action).click();
        }
        h.step();
        if action == "Copy ID" {
            assert_eq!(
                copied(&h),
                Some(format!("orcaTabId: chat:{id}\ntabKind: chat\norcaSessionId: {id}").as_str())
            );
        }
        h.run_steps(4);
        let tabs = &h.state().benches[&path];
        assert_eq!(tabs.front, 0);
        assert_eq!(tabs.chat_drafts[&draft].composer(), "원본 초안");
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(field), "{action}");
    }
    card_row(&h, "Background chat", true);
    h.run_steps(3);
    h.get_by_label("Open").click();
    h.run_steps(4);
    assert_eq!(h.state().benches[&path].front, 1);
    assert_eq!(
        h.state().benches[&path].chat_drafts[&draft].composer(),
        "원본 초안"
    );
    assert_eq!(
        h.ctx.memory(|m| m.focused()),
        h.state().conversations[&id].composer_input
    );
    Ok(())
}

#[test]
fn workspace_card_follows_the_legacy_chat_selection_and_forgets_the_old_target() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    let one = turn(app, &path, "Earlier message")?;
    let two = turn(app, &path, "Current message")?;
    app.chat_panes.insert(path.clone(), Chat::of(one));
    app.benches
        .insert(path.clone(), Tabs::new(vec![Tab::Browser, Tab::Chat], 0));
    app.sidebar_open = true;
    app.activity_view = false;
    refresh(&mut h);
    assert_eq!(
        h.state().native_threads(Some(&path)).next().unwrap().0.key,
        ThreadKey::Chat(one)
    );
    card_row(&h, "Chat", true);
    h.run_steps(3);
    h.get_by_label("Copy ID").click();
    h.step();
    assert_eq!(
        copied(&h),
        Some(format!("orcaTabId: Chat\ntabKind: chat\norcaSessionId: {one}").as_str())
    );
    let mut next = Chat::of(two);
    next.add_to_composer("Keep draft");
    h.state_mut().chat_panes.insert(path.clone(), next);
    assert!(h.state().native_threads(Some(&path)).next().is_none());
    h.state_mut().visit_chat_thread(path.clone(), one);
    assert_eq!(h.state().benches[&path].front, 0);
    refresh(&mut h);
    card_row(&h, "Chat", false);
    h.run_steps(4);
    assert!(matches!(h.state().front_tab(), Some(Tab::Chat)));
    let selected = &h.state().chat_panes[&path];
    assert_eq!(selected.conversation(), Some(two));
    assert_eq!(selected.composer(), "Keep draft");
    assert!(selected.composer_input.is_some());
    assert_eq!(h.ctx.memory(|m| m.focused()), selected.composer_input);
    Ok(())
}
