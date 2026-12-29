//! Local SQLite profiles and rendered, offscreen egui windows. No agent
//! executable is started by making a bot, opening a chat or picking a bot.
use super::{
    catalog::{Show, Sort},
    preferences::Permission,
    *,
};
use crate::unsent::tests::asked;
use crate::{Page, Store, navigation::Navigation, tabs::Tab};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_sessions::chat::bots::{
    Role,
    inbox::{Entry, Filter},
};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) type Window = Harness<'static, Desktop>;

fn register(app: &Desktop, dir: &Path, name: &str) -> io::Result<Uuid> {
    app.sessions.chats()?.register_bot(
        dir,
        Provider::Codex,
        Role {
            name: name.into(),
            purpose: if name == AUTOMATIONS {
                "Runs this workspace's automations.".into()
            } else {
                format!("Maintain {name}")
            },
            watches: None,
            does: None,
            reports: None,
        },
    )
}

pub(super) fn paint(app: Desktop) -> Window {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1310., 880.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    h.run_steps(3);
    h
}

#[track_caller]
pub(super) fn wait(h: &mut Window, condition: impl Fn(&Window) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !condition(h) {
        assert!(
            Instant::now() < deadline,
            "bot view timed out, error {:?}, item {:?}",
            h.state().error,
            h.state()
                .bot_list
                .needs
                .as_ref()
                .and_then(|panel| panel.failure())
        );
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}

pub(super) fn setup(root: &Path) -> io::Result<(Window, PathBuf, PathBuf, Uuid, Uuid)> {
    let store = Store::new(root.join("profile"));
    let mut paths = vec![];
    for folder in ["alpha", "beta"] {
        let path = root.join(folder);
        fs::create_dir(&path)?;
        fs::write(path.join("notes"), "original")?;
        paths.push(store.add(&path)?.path);
    }
    let mut app = Desktop::new(store)?;
    let project = app
        .projects
        .iter()
        .find(|p| p.path == paths[0])
        .unwrap()
        .clone();
    app.select_project(Some(project), Some(paths[0].clone()));
    let one = register(&app, &paths[0], "Zebra")?;
    let two = register(&app, &paths[1], "Alpine")?;
    register(&app, &paths[0], AUTOMATIONS)?;
    let mut h = paint(app);
    wait(&mut h, |h| h.state().bot_list.rows.len() == 2);
    // What is read of the workspaces moves the bots below them.
    crate::job::calm::settle(&mut h);
    Ok((h, paths[0].clone(), paths[1].clone(), one, two))
}

#[test]
fn a_bot_that_only_has_the_name_of_the_automations_helper_is_listed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (h, _, beta, ..) = setup(root.path())?;
    let role = Role {
        name: AUTOMATIONS.into(),
        purpose: "Push everything at night".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let sessions = &h.state().sessions;
    sessions
        .chats()?
        .register_bot(&beta, Provider::Codex, role)?;
    // Beside the two of the setup, and without the helper that has the purpose too.
    assert_eq!(super::catalog::read(sessions)?.len(), 3);
    Ok(())
}

pub(super) fn pressed(h: &mut Window, label: &str) {
    crate::job::calm::settle(h);
    pressed_at_once(h, label);
}

/// The same while something is still read.
pub(super) fn pressed_at_once(h: &mut Window, label: &str) {
    let pos = h.get_by_label(label).rect().center();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    h.run_steps(2);
}

#[test]
fn clicking_search_and_its_release_in_one_frame_focuses_the_new_bot_field() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, ..) = setup(root.path())?;
    let pos = h.get_by_label("Search bots").rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
    }
    h.run_steps(3);
    h.input_mut().events.push(egui::Event::Text("zebra".into()));
    h.run_steps(3);
    assert_eq!(h.state().bot_list.search.as_deref(), Some("zebra"));
    h.get_by_label("Zebra");
    assert!(h.query_by_label("Alpine").is_none());
    Ok(())
}

#[test]
fn activity_sort_search_and_filters_have_one_source_and_keep_project_order() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, two) = setup(root.path())?;
    let order = h.state().card_order.clone();
    h.get_by_label("Bot options").click();
    h.run_steps(3);
    h.get_by_label("Name").click();
    h.run_steps(3);
    assert_eq!(h.state().settings.bots.sort, Sort::Name);
    assert!(h.get_by_label("Alpine").rect().top() < h.get_by_label("Zebra").rect().top());
    h.get_by_label("Current workspace only").click();
    h.run_steps(3);
    assert!(h.query_by_label("Alpine").is_none());
    h.get_by_label("Zebra");
    h.get_by_label("Move above Projects").click();
    h.run_steps(4);
    assert!(h.state().settings.bots.above_projects);
    assert!(
        h.get_by_label("Zebra").rect().bottom()
            < h.get_all_by_label("alpha").next().unwrap().rect().top()
    );
    h.get_by_label("Search bots").click();
    h.run_steps(3);
    h.input_mut()
        .events
        .push(egui::Event::Text("alpine".into()));
    h.run_steps(3);
    h.get_by_label("No matching bots.");
    h.get_by_label("Clear bot filters").click();
    h.run_steps(3);
    assert_eq!(h.state().bot_list.search, None);
    assert_eq!(h.state().card_order, order);
    h.get_by_label("Alpine");
    let entry = |state: &str, stamp| Entry {
        session_id: Uuid::new_v4(),
        kind: "thread".into(),
        title: "릴리즈 체크".into(),
        created_ms: stamp,
        turn: Some(1),
        state: state.into(),
        finished_ms: None,
        version: "1".into(),
        unseen: true,
        asks: None,
    };
    let app = h.state_mut();
    for row in &mut app.bot_list.rows {
        row.entries = if row.bot.id == one {
            vec![entry("completed", 100), entry("running", 10)]
        } else {
            vec![entry("failed", 99)]
        };
        row.fold();
    }
    let filtered = |show, search: Option<&str>| {
        let preferences = Preferences {
            show,
            ..Default::default()
        };
        let mut result = app
            .bot_list
            .filtered(&preferences, &[], Some(&a))
            .into_iter()
            .map(|i| &app.bot_list.rows[i]);
        result
            .by_ref()
            .filter(|row| {
                search.is_none_or(|text| row.text_matches(&catalog::Query::new(Some(text))))
            })
            .map(|row| row.bot.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(filtered(Show::Working, None), [one]);
    assert_eq!(filtered(Show::Attention, None), [two]);
    assert_eq!(filtered(Show::Unread, Some("릴리즈")), [one, two]);
    Ok(())
}

#[test]
fn sidebar_activity_includes_an_old_home_and_omitted_results_after_one_hundred_chats()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let profile = tmp.path().join("profile");
    let store = ruca_sessions::Store::at(&profile)?;
    let chats = store.chats()?;
    let register = |name: &str| {
        chats.register_bot(
            tmp.path(),
            Provider::Codex,
            Role {
                name: name.into(),
                purpose: "Review".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )
    };
    let bot = register("Long history")?;
    let another = register("Recent thread")?;
    let home = chats.open_bot_thread(bot, HOME)?;
    let old = chats.open_bot_thread(bot, "Old result")?;
    for n in 0..103 {
        chats.open_bot_thread(bot, &format!("Newer {n}"))?;
    }
    chats.open_bot_thread(another, "Latest creation")?;
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3"))?;
    db.execute(
        "UPDATE bot_threads SET created=CASE WHEN chat=?1 THEN 1 WHEN chat=?2 THEN 2
         WHEN bot=?3 THEN 20 ELSE 30 END",
        rusqlite::params![home.to_string(), old.to_string(), bot.to_string()],
    )?;
    // Keep this fixture within the missing-worker startup grace on slow CI.
    let at = crate::sidebar::now_ms() + 60_000;
    db.execute(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'private','running',?)",
        rusqlite::params![home.to_string(), Uuid::new_v4().to_string(), at],
    )?;
    let first = chats.bot_activity(bot, Filter::All, None, 100)?;
    assert!(first.next_after.is_some());
    // The one at work comes first there, however old it is.
    assert_eq!(first.entries[0].session_id, home);
    assert!(!first.entries.iter().any(|e| e.session_id == old));

    let mut view = Catalog::default();
    let visible = |view: &Catalog, show, sort| {
        let prefs = Preferences {
            show,
            sort,
            ..Default::default()
        };
        view.filtered(&prefs, &[], None)
            .into_iter()
            .map(|i| view.rows[i].bot.id)
            .collect::<Vec<_>>()
    };
    view.rows = catalog::read(&store)?;
    let row = view.rows.iter().find(|row| row.bot.id == bot).unwrap();
    assert!(row.more && row.entries.len() == 100);
    assert_eq!(row.status(), Some("Working"));
    assert_eq!(row.latest(), Some(at));
    assert_eq!(row.recent().next().unwrap().session_id, home);
    assert_eq!(visible(&view, Show::Working, Sort::Recent), [bot]);
    assert_eq!(visible(&view, Show::All, Sort::Recent), [bot, another]);

    db.execute(
        "UPDATE turns SET state='completed',finished=? WHERE chat=?",
        rusqlite::params![at + 1, home.to_string()],
    )?;
    view.rows = catalog::read(&store)?;
    let row = view.rows.iter().find(|row| row.bot.id == bot).unwrap();
    assert_eq!(row.status(), Some("Unread"));
    assert_eq!(row.latest(), Some(at + 1));
    assert_eq!(visible(&view, Show::Unread, Sort::Activity), [bot]);
    assert!(visible(&view, Show::Working, Sort::Activity).is_empty());
    let entry = row.recent().next().unwrap();
    assert_eq!(entry.session_id, home);
    chats.mark_bot_chat_seen(bot, home, &entry.version)?;
    view.rows = catalog::read(&store)?;
    assert!(visible(&view, Show::Awake, Sort::Activity).is_empty());

    // A still older failure must affect the badge even outside the bounded preview.
    db.execute(
        "INSERT INTO turns(chat,session,prompt,state,created,finished)
        VALUES(?,?,'private','failed',3,4)",
        [old.to_string(), Uuid::new_v4().to_string()],
    )?;
    view.rows = catalog::read(&store)?;
    let row = view.rows.iter().find(|row| row.bot.id == bot).unwrap();
    assert_eq!(row.entries.len(), 100);
    assert!(!row.entries.iter().any(|e| e.session_id == old));
    assert_eq!(row.status(), Some("Needs attention"));
    for show in [Show::Attention, Show::Unread, Show::Awake] {
        assert_eq!(visible(&view, show, Sort::Activity), [bot]);
    }

    // So must a question that has been open since before all of those.
    db.execute(
        "UPDATE bot_threads SET created=?1 WHERE chat NOT IN (?2,?3)",
        rusqlite::params![at + 10, home.to_string(), old.to_string()],
    )?;
    let asks = Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'private','running',?)",
        rusqlite::params![old.to_string(), asks, at],
    )?;
    db.execute(
        "INSERT INTO chat_asks(item,chat,session,created,label,state) VALUES('i',?,?,1,'Bash','pending')",
        [old.to_string(), asks],
    )?;
    view.rows = catalog::read(&store)?;
    let row = view.rows.iter().find(|row| row.bot.id == bot).unwrap();
    assert!(!row.entries.iter().any(|e| e.session_id == old));
    let asking: Vec<_> = row.asking().map(|e| e.session_id).collect();
    assert_eq!((row.needs, asking), (1, vec![old]));
    assert!(store.list()?.is_empty());
    Ok(())
}

#[test]
fn jump_opens_one_pinned_home_keeps_the_same_draft_and_survives_restart() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    h.state_mut().sidebar_open = false;
    h.state_mut().palette = Some("zebr".into());
    h.run_steps(4);
    h.get_by_label("Bots");
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    let app = h.state_mut();
    assert_eq!(app.page, Page::Workbench);
    let chat = app.sessions.chats()?.open_bot_thread(one, HOME)?;
    assert!(matches!(app.front_tab(),Some(Tab::Conversation(id,_)) if *id==chat));
    assert_eq!(app.benches[&a].pinned, 1);
    app.conversations
        .get_mut(&chat)
        .unwrap()
        .add_to_composer("draft");
    app.request_bot(Visit::home(one, a.canonicalize()?));
    h.run_steps(4);
    assert_eq!(h.state().conversations[&chat].composer(), "draft");
    // A bot's chat with its composer, and the panels beside it.
    h.state_mut().right_sidebar_open = true;
    use crate::right_sidebar::Activity;
    for activity in [Activity::BotHome, Activity::BotChats] {
        h.state_mut().activity = activity;
        h.run_steps(4);
        assert_eq!(crate::focus::tests::nameless(&h), [""; 0]);
    }
    let tabs = &h.state().benches[&a];
    assert_eq!(tabs.list.len(), 1);
    assert_eq!(tabs.title(tabs.front), "Zebra · Home Chat");
    assert!(
        h.state()
            .sessions
            .chats()?
            .history(chat, None, 1)?
            .is_empty()
    );
    let profile = h.state().store.profile_dir();
    h.state().snapshot(&h.ctx).store(profile)?;
    let mut app = Desktop::new(Store::new(profile.to_owned()))?;
    app.request_bot(Visit::home(one, a.canonicalize()?));
    let tabs = &app.benches[&a];
    assert_eq!((tabs.pinned, tabs.list.len()), (1, 1));
    assert!(matches!(tabs.front(),Some(Tab::Conversation(id,_)) if *id==chat));
    Ok(())
}

#[test]
fn cancellation_leaves_no_chat_or_tab_and_acceptance_uses_the_bots_real_project() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, a, b, _, two) = setup(root.path())?;
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.preview("notes".into())?;
    explorer.documents[0].text.push('!');
    h.get_by_label("Alpine").click();
    h.run_steps(3);
    h.get_by_label("Unsaved Changes");
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    assert_eq!(h.state().workspace.as_ref(), Some(&a));
    assert!(h.state().has_edits());
    assert!(
        h.state()
            .sessions
            .chats()?
            .bot_threads(two, None, 20)?
            .is_empty()
    );
    assert!(!h.state().benches.contains_key(&b));
    h.get_by_label("Alpine").click();
    h.run_steps(3);
    h.get_by_label("Don't Save").click();
    h.run_steps(4);
    assert_eq!(h.state().project.as_ref().unwrap().path, b);
    assert_eq!(h.state().workspace.as_ref(), Some(&b));
    assert_eq!(
        h.state()
            .sessions
            .chats()?
            .bot_threads(two, None, 20)?
            .len(),
        1
    );
    let path = b.join("notes");
    assert_eq!(fs::read_to_string(path)?, "original");
    assert_eq!(fs::read_to_string(a.join("notes"))?, "original");
    Ok(())
}

#[test]
fn an_unregistered_or_archived_folder_never_falls_back_to_the_current_bench() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, b, _, two) = setup(root.path())?;
    let project = h.state().store.get(&b)?;
    h.state().store.set_archived(&project, &b, true)?;
    h.state_mut()
        .request_bot(Visit::home(two, b.canonicalize()?));
    assert!(matches!(h.state().next, Some(Navigation::Bot(_))));
    h.run_steps(4);
    assert_eq!(h.state().workspace.as_ref(), Some(&a));
    assert!(!h.state().benches.contains_key(&b));
    assert!(
        h.state()
            .sessions
            .chats()?
            .bot_threads(two, None, 20)?
            .is_empty()
    );
    Ok(())
}

#[test]
fn permissions_only_seed_new_sessions_and_history_reads_the_observed_revision() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let home = chats.open_bot_thread(one, HOME)?;
    chats.set_permission(home, Some("ask"))?;
    h.state_mut().settings.bots.permission = Permission::AcceptEdits;
    h.state_mut()
        .request_bot(Visit::home(one, a.canonicalize()?));
    h.run_steps(4);
    assert_eq!(
        chats.options(home, None, None)?.permission.as_deref(),
        Some("ask")
    );
    h.state_mut()
        .request_bot(Visit::new_chat(one, a.canonicalize()?));
    h.run_steps(4);
    let new = match h.state().front_tab() {
        Some(Tab::Conversation(id, _)) => *id,
        _ => panic!(),
    };
    assert_ne!(new, home);
    assert_eq!(
        chats.options(new, None, None)?.permission.as_deref(),
        Some("accept-edits")
    );
    assert_eq!(h.state().benches[&a].pinned, 1);
    // Both sidebars can list the same chat behind the dialog.
    h.state_mut().sidebar_open = false;
    h.state_mut().right_sidebar_open = false;
    let target = chats.open_bot_thread(one, "Branch plan")?;
    let ctx = h.ctx.clone();
    h.state_mut().bot_action(&ctx, Ask::History(one));
    wait(&mut h, |h| h.query_by_label("Chat · Branch plan").is_some());
    pressed(&mut h, "Chat · Branch plan");
    assert!(matches!(h.state().front_tab(),Some(Tab::Conversation(id,_)) if *id==target));
    let history = chats.bot_activity(one, Filter::All, None, 100)?;
    assert!(
        !history
            .entries
            .iter()
            .find(|t| t.session_id == target)
            .unwrap()
            .unseen
    );
    assert_eq!(h.state().benches[&a].pinned, 1);
    Ok(())
}

#[test]
fn hidden_bots_are_manageable_from_settings_and_the_choice_survives_reload() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, one, _) = setup(root.path())?;
    h.get_by_label("Zebra").click_secondary();
    h.run_steps(3);
    h.get_by_label("Hide from sidebar").click();
    h.run_steps(3);
    assert!(h.query_by_label("Zebra").is_none());
    assert_eq!(h.state().settings.hidden_bots, [one.to_string()]);
    let ctx = h.ctx.clone();
    h.state_mut()
        .open_settings(&ctx, Some(crate::settings::Pane::Bots));
    h.run_steps(4);
    h.get_by_label("Show in sidebar").click();
    h.run_steps(3);
    assert!(h.state().settings.hidden_bots.is_empty());
    h.get_by_label("Place bots above Projects").click();
    h.run_steps(3);
    h.get_by_label("Show bots").click();
    h.run_steps(3);
    assert!(!h.state().settings.bots.enabled);
    assert!(h.state().settings.bots.above_projects);
    h.state_mut().close_settings(&ctx);
    h.run_steps(3);
    assert!(h.query_by_label("Bot options").is_none());
    let profile = h.state().store.profile_dir();
    h.state().snapshot(&h.ctx).store(profile)?;
    let (saved, ignored) = crate::state::Saved::load(profile);
    assert!(!ignored);
    assert_eq!(saved.settings.bots, h.state().settings.bots);
    Ok(())
}

#[test]
fn manual_drag_reorders_bot_ids_without_moving_the_workspaces_or_opening_a_chat() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, _, _, one, two) = setup(root.path())?;
    let before = h.state().card_order.clone();
    let prefs = &mut h.state_mut().settings.bots;
    prefs.sort = Sort::Manual;
    prefs.order = vec![one, two];
    h.run_steps(3);
    let from = h.get_by_label("Zebra").rect().center();
    let to = h.get_by_label("Alpine").rect().center_bottom() - egui::vec2(0., 2.);
    for (pos, pressed) in [(from, Some(true)), (to, None), (to, Some(false))] {
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        if let Some(pressed) = pressed {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        h.run_steps(2);
    }
    assert_eq!(h.state().settings.bots.order, [two, one]);
    assert_eq!(h.state().card_order, before);
    assert!(h.state().sessions.chats()?.list()?.is_empty());
    let profile = h.state().store.profile_dir();
    h.state().snapshot(&h.ctx).store(profile)?;
    assert_eq!(
        crate::state::Saved::load(profile).0.settings.bots.order,
        [two, one]
    );
    Ok(())
}

#[test]
fn a_bot_moves_past_its_neighbour_by_its_menu_without_the_pointer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, one, two) = setup(root.path())?;
    let prefs = &mut h.state_mut().settings.bots;
    prefs.sort = Sort::Manual;
    prefs.order = vec![one, two];
    h.run_steps(3);
    let menu = |h: &mut Window| {
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F10);
        h.run_steps(4);
    };
    h.get_by_label("Zebra").focus();
    h.run_steps(3);
    menu(&mut h);
    let up = h.get_by_label("Move up").accesskit_node().is_disabled();
    assert!(up, "the first one is as high as it can be");
    h.get_by_label("Move down").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert_eq!(h.state().settings.bots.order, [two, one]);
    // The row still has the keyboard.
    menu(&mut h);
    h.get_by_label("Move up").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert_eq!(h.state().settings.bots.order, [one, two]);
    // An order that Ruca makes is not changed by hand.
    h.state_mut().settings.bots.sort = Sort::Name;
    h.run_steps(3);
    menu(&mut h);
    h.get_by_label("Rename…");
    assert!(h.query_by_label("Move up").is_none());
    // In a low window the last item is still within reach.
    h.key_press(egui::Key::Escape);
    h.set_size(egui::vec2(640.0, 320.0));
    h.run_steps(4);
    h.get_by_label("Zebra").focus();
    h.run_steps(4);
    menu(&mut h);
    h.get_by_label("Delete bot…").focus();
    h.run_steps(6);
    let last = h.get_by_label("Delete bot…").rect();
    assert!(h.ctx.screen_rect().contains_rect(last), "{last:?}");
    Ok(())
}

#[test]
fn an_at_pick_only_selects_the_local_bot_and_leaves_an_unsent_draft() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, _, _) = setup(root.path())?;
    h.state_mut()
        .open_chat_draft(a.clone())
        .add_to_composer("Check this @zeb");
    h.run_steps(4);
    h.get_by_label("Bot · Zebra");
    assert!(h.query_by_label("Bot · Alpine").is_none());
    assert!(h.query_by_label("Bot · Automations").is_none());
    // An attached paste does not stop the pick, and goes along with the bot's message.
    let long = "p".repeat(40 * 1024);
    h.input_mut().events.push(egui::Event::Paste(long));
    h.run_steps(3);
    h.get_by_label_contains("Pasted text · ");
    h.get_by_label("Bot · Zebra").click();
    h.run_steps(3);
    h.get_by_label_contains("Pasted text · ");
    let tabs = &h.state().benches[&a];
    let Some(Tab::Draft(id)) = tabs.front() else {
        panic!("expected unsent draft")
    };
    let draft = &tabs.chat_drafts[id];
    assert_eq!(draft.draft_title(), "Zebra Chat");
    assert_eq!(draft.composer().trim_end(), "Check this");
    assert!(!draft.submitting());
    assert!(h.state().sessions.chats()?.list()?.is_empty());
    h.state_mut().settings.bots.enabled = false;
    h.state_mut().open_chat_draft(a).add_to_composer("@zeb");
    h.run_steps(4);
    assert!(h.query_by_label("Bot · Zebra").is_none());
    Ok(())
}

#[test]
fn older_and_future_view_preferences_do_not_overwrite_unrelated_settings() -> io::Result<()> {
    let state: crate::state::Settings =
        serde_json::from_str(r#"{"bots_folded":true,"hidden_bots":["a"]}"#)?;
    assert!(state.bots_folded && state.bots.enabled);
    assert_eq!(state.hidden_bots, ["a"]);
    let restored: crate::state::Settings = serde_json::from_str(
        r#"{"bots_folded":true,"bots":{"sort":"later","show":"future","provider":"unavailable","permission":"future"}}"#,
    )?;
    assert!(restored.bots_folded);
    assert_eq!(restored.bots, Preferences::default());
    Ok(())
}

pub(super) fn needs_item(
    chats: &ruca_sessions::chat::Chats,
    one: Uuid,
) -> io::Result<ruca_sessions::chat::items::Receipt> {
    use ruca_sessions::chat::items::{Change, Status};
    let new = chats.change_item(
        one,
        Uuid::new_v4(),
        None,
        Change::Add {
            chat: None,
            title: "Confirm platform".into(),
            description: "Which platform should ship?".into(),
            done_means: "Choose a platform.".into(),
            status: Status::Planned,
        },
    )?;
    let number = new.number;
    let ask = chats.change_item(
        one,
        Uuid::new_v4(),
        Some(new.revision),
        Change::Set {
            number,
            title: None,
            description: None,
            done_means: None,
            status: Some(Status::NeedsYou),
            note: Some("Choose one.".into()),
            reason: None,
        },
    )?;
    Ok(ask)
}

/// A running turn of this chat that waits for an answer.
pub(super) fn question(root: &Path, chat: Uuid) -> io::Result<rusqlite::Connection> {
    let db = rusqlite::Connection::open(root.join("profile/sessions/chats.sqlite3"))
        .map_err(io::Error::other)?;
    let (chat, turn) = (chat.to_string(), Uuid::new_v4().to_string());
    // Keep it within the missing-worker startup grace on slow CI.
    db.execute(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'Go','running',?)",
        rusqlite::params![chat, turn, crate::sidebar::now_ms() + 60_000],
    )
    .map_err(io::Error::other)?;
    db.execute(
        "INSERT INTO chat_asks(item,chat,session,created,label,state) VALUES('i',?,?,1,?,'pending')",
        rusqlite::params![chat, turn, "Which\n\u{202e}platform?"],
    )
    .map_err(io::Error::other)?;
    Ok(db)
}

#[test]
fn a_question_shows_wherever_the_owner_looks_until_it_is_answered() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let ship = chats.open_bot_thread(one, "Ship it")?;
    needs_item(&chats, one)?;
    let db = question(root.path(), ship)?;
    h.state_mut().bot_list.invalidate();
    // The item and the question.
    wait(&mut h, |h| h.query_by_label("Needs you · 2").is_some());
    assert_eq!(
        h.state()
            .bot_list
            .rows
            .iter()
            .find(|row| row.bot.id == one)
            .unwrap()
            .status(),
        Some("Needs attention")
    );
    let line = h.get_by_label("Chat · Ship it");
    let said = line.accesskit_node().description().unwrap();
    assert!(said.starts_with("Needs you"), "{said}");
    h.get_by_label("Activity").click();
    h.run_steps(3);
    h.get_by_label("Zebra · 2").click();
    // Its words stay on one line, and what hides in them is seen.
    let label = "Ship it waits for you · Which ⟨U+202E⟩platform?";
    wait(&mut h, |h| {
        h.query_by_label("#1 · Confirm platform").is_some() && h.query_by_label(label).is_some()
    });
    pressed(&mut h, label);
    wait(
        &mut h,
        |h| matches!(h.state().front_tab(), Some(Tab::Conversation(id, _)) if *id == ship),
    );
    assert!(h.state().bot_list.needs.is_none());
    // Beside the chat, on the bot's Home.
    h.state_mut().right_sidebar_open = true;
    h.state_mut().activity = crate::right_sidebar::Activity::BotHome;
    wait(&mut h, |h| h.query_by_label(label).is_some());
    db.execute("UPDATE chat_asks SET state='answered'", [])
        .map_err(io::Error::other)?;
    h.state_mut().bot_list.invalidate();
    // Only the item is left, in the sidebar and on Home.
    let counts = |h: &Window, label| h.query_all_by_label(label).next().is_some();
    wait(&mut h, |h| {
        counts(h, "Needs you · 1") && !counts(h, "Needs you · 2") && !counts(h, label)
    });
    Ok(())
}

#[test]
fn the_sidebar_request_and_its_reply_are_reachable_with_real_pointer_presses() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let item = needs_item(&chats, one)?;
    h.state_mut().bot_list.invalidate();
    wait(&mut h, |h| h.query_by_label("Needs you · 1").is_some());
    pressed(&mut h, "Needs you · 1");
    wait(&mut h, |h| {
        h.query_by_role_and_label(egui::accesskit::Role::Button, "#1 · Confirm platform")
            .is_some()
    });
    let click = |h: &mut Window, label: &str| {
        // Inspect and click the final measured box after the async load.
        let entry = h.get_by_role_and_label(egui::accesskit::Role::Button, label);
        entry.hover();
        h.run_steps(4);
        let button = h.get_by_role_and_label(egui::accesskit::Role::Button, label);
        let rect = button.rect();
        assert!(h.ctx.screen_rect().contains_rect(rect) && rect.is_positive());
        // egui_kittest::Node::click emits primary PointerButton events.
        button.click();
        h.run_steps(3);
    };
    click(&mut h, "#1 · Confirm platform");
    wait(&mut h, |h| {
        h.query_by_role(egui::accesskit::Role::MultilineTextInput)
            .is_some()
    });
    h.get_by_role(egui::accesskit::Role::MultilineTextInput)
        .click();
    h.run_steps(2);
    h.input_mut()
        .events
        .push(egui::Event::Text("Release on Friday".into()));
    h.run_steps(3);
    let text = h
        .get_by_role(egui::accesskit::Role::MultilineTextInput)
        .value();
    assert_eq!(text.as_deref(), Some("Release on Friday"));
    assert_eq!(
        chats.item_detail(one, item.number, 0, 12)?.item.revision,
        item.revision
    );
    click(&mut h, "Save reply");
    wait(&mut h, |h| h.state().bot_list.needs.is_none());
    let detail = chats.item_detail(one, item.number, 0, 12)?;
    assert_eq!(detail.item.revision, item.revision + 1);
    assert_eq!(
        detail.events.last().unwrap().operation["change"]["text"],
        "Release on Friday"
    );
    assert_eq!(detail.item.status, "needs_you");
    Ok(())
}

#[test]
fn activity_requires_an_explicit_local_reply_and_rechecks_the_selected_revision() -> io::Result<()>
{
    use ruca_sessions::chat::items::Change;
    // A pending read initially leaves the popover at spinner height. Use
    // the enabled, visible button's accessibility action so the event does
    // not target its old screen coordinates while the reply area expands.
    let activate = |h: &mut Window, label: &str| {
        let button = h.get_by_role_and_label(egui::accesskit::Role::Button, label);
        assert!(button.rect().is_positive() && h.ctx.screen_rect().contains_rect(button.rect()));
        button.click_accesskit();
        h.run_steps(3);
    };
    let root = tempfile::tempdir()?;
    let (mut h, _, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let ask = needs_item(&chats, one)?;
    let number = ask.number;
    h.state_mut().bot_list.invalidate();
    wait(&mut h, |h| h.query_by_label("Needs you · 1").is_some());
    h.get_by_label("Activity").click();
    h.run_steps(3);
    h.get_by_label("Zebra · 1").click();
    wait(&mut h, |h| {
        h.query_by_role_and_label(egui::accesskit::Role::Button, "#1 · Confirm platform")
            .is_some()
    });
    activate(&mut h, "#1 · Confirm platform");
    wait(&mut h, |h| {
        h.query_by_role(egui::accesskit::Role::MultilineTextInput)
            .is_some()
    });
    let input = h.get_by_role(egui::accesskit::Role::MultilineTextInput);
    input.focus();
    h.run_steps(2);
    h.input_mut()
        .events
        .push(egui::Event::Text("먼저 macOS".into()));
    h.run_steps(3);
    assert_eq!(
        chats.item_detail(one, number, 0, 20)?.item.revision,
        ask.revision
    );
    let change = chats.change_item(
        one,
        Uuid::new_v4(),
        Some(ask.revision),
        Change::Comment {
            number,
            text: "Windows is ready too.".into(),
        },
    )?;
    activate(&mut h, "Save reply");
    wait(&mut h, |h| {
        h.query_by_label("Item revision changed").is_some()
    });
    assert_eq!(
        chats.item_detail(one, number, 0, 20)?.item.revision,
        change.revision
    );
    activate(&mut h, "Reload item");
    wait(&mut h, |h| {
        h.query_by_label("Windows is ready too.").is_some()
    });
    assert_eq!(
        h.get_by_role(egui::accesskit::Role::MultilineTextInput)
            .value()
            .as_deref(),
        Some("먼저 macOS")
    );
    activate(&mut h, "Save reply");
    wait(&mut h, |h| h.state().bot_list.needs.is_none());
    let detail = chats.item_detail(one, number, 0, 20)?;
    assert_eq!(detail.item.revision, change.revision + 1);
    assert_eq!(detail.item.status, "needs_you");
    let reply = &detail.events.last().unwrap().operation["change"];
    assert_eq!(reply["kind"], "owner_comment");
    assert_eq!(reply["text"], "먼저 macOS");
    let home = chats.open_bot_thread(one, HOME)?;
    assert_eq!(detail.item.chat, home.to_string());
    assert!(chats.history(home, None, 1)?.is_empty());
    Ok(())
}

#[test]
fn skipping_the_first_bot_card_keeps_the_header_and_the_installed_agent_choice() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    h.state_mut().settings.bots.provider = Some(Provider::Gemini);
    wait(&mut h, |h| h.query_by_label("New Gemini bot").is_some());
    h.get_by_label("Skip").click();
    h.run_steps(3);
    assert!(h.query_by_label("New Gemini bot").is_none());
    assert!(h.state().settings.bots.skip_intro);
    h.get_by_label("New bot or group").click();
    h.run_steps(3);
    h.get_by_label("New bot").click();
    h.run_steps(3);
    h.get_by_label("Code reviewer").click();
    h.run_steps(3);
    h.get_by_label("Bot agent · Gemini");
    assert_eq!(crate::focus::tests::nameless(&h), [""; 0]);
    pressed(&mut h, "Cancel");
    assert!(h.state().new_bot.is_none());
    assert!(h.state().sessions.chats()?.bots()?.is_empty());
    Ok(())
}

#[test]
fn profile_updates_use_the_reviewed_role_and_leave_a_conflicting_edit_open() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    let ctx = h.ctx.clone();
    let chats = h.state().sessions.chats()?;
    h.state_mut().bot_action(&ctx, Ask::Edit(one));
    h.run_steps(4);
    assert!(asked(&h).is_empty(), "nothing is changed");
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Watches")
        .focus();
    h.run_steps(2);
    h.input_mut()
        .events
        .push(egui::Event::Text("Local changes".into()));
    h.run_steps(2);
    let bot = &chats.bot(one)?.role.name;
    assert_eq!(asked(&h), [format!("Bot: {bot}")]);
    pressed(&mut h, "Save");
    assert_eq!(
        chats.bot(one)?.role.watches.as_deref(),
        Some("Local changes")
    );
    assert_eq!(chats.bot(one)?.cwd, a.canonicalize()?);
    h.state_mut().bot_action(&ctx, Ask::Edit(one));
    h.run_steps(4);
    chats.rename_bot(one, "Elsewhere")?;
    pressed(&mut h, "Save");
    h.get_by_label_contains("changed elsewhere since you opened it");
    assert!(h.state().new_bot.is_some());
    assert_eq!(chats.bot(one)?.role.name, "Elsewhere");
    assert_eq!(
        chats.bot(one)?.role.watches.as_deref(),
        Some("Local changes")
    );
    pressed(&mut h, "Cancel");
    assert!(h.state().new_bot.is_none() && chats.list()?.is_empty());
    Ok(())
}

#[test]
fn a_custom_tab_title_survives_bot_renames_and_reopening_the_same_home() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    h.state_mut()
        .request_bot(Visit::home(one, a.canonicalize()?));
    let chat = h.state().sessions.chats()?.open_bot_thread(one, HOME)?;
    wait(&mut h, |h| {
        h.state()
            .bot_list
            .rows
            .iter()
            .any(|row| row.bot.id == one && row.entries.iter().any(|e| e.session_id == chat))
    });
    let ctx = h.ctx.clone();
    h.state_mut()
        .bot_action(&ctx, Ask::Rename(one, "Renamed".into()));
    h.run_steps(3);
    assert_eq!(h.state().benches[&a].title(0), "Renamed · Home Chat");
    let key = h.state().benches[&a].list[0].key();
    h.state_mut()
        .benches
        .get_mut(&a)
        .unwrap()
        .titles
        .insert(key, "My pinned work".into());
    h.state_mut()
        .bot_action(&ctx, Ask::Rename(one, "Again".into()));
    h.state_mut()
        .request_bot(Visit::home(one, a.canonicalize()?));
    h.run_steps(4);
    let tabs = &h.state().benches[&a];
    assert_eq!(tabs.list.len(), 1);
    assert_eq!(tabs.title(0), "My pinned work");
    assert_eq!(
        h.state()
            .sessions
            .chats()?
            .bot_threads(one, None, 10)?
            .len(),
        1
    );
    Ok(())
}

#[test]
fn a_bot_is_paused_and_resumed_from_its_menu_and_its_row_says_so() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    use egui_kittest::kittest::NodeT;
    let row = |h: &Window| h.get_by_label("Zebra").accesskit_node().description();
    for (label, paused) in [("Pause bot", true), ("Resume bot", false)] {
        h.get_by_label("Zebra").click_secondary();
        h.run_steps(3);
        h.get_by_label(label).click();
        wait(&mut h, |h| row(h).unwrap().contains("Paused") == paused);
        assert_eq!(chats.bot(one)?.paused, paused);
        // The next read from the profile agrees.
        wait(&mut h, |h| h.state().bot_list.rows.len() == 2);
        assert_eq!(row(&h).unwrap().contains("Paused"), paused);
    }
    Ok(())
}

#[test]
fn the_editor_sets_what_a_bots_new_chats_start_with() -> io::Result<()> {
    use egui::accesskit::Role::ComboBox;
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    let ctx = h.ctx.clone();
    let chats = h.state().sessions.chats()?;
    h.state_mut().settings.bots.permission = Permission::FullAccess;
    h.state_mut().bot_action(&ctx, Ask::Edit(one));
    h.run_steps(4);
    h.get_by_label("Role details").click();
    h.run_steps(20);
    for (picker, choice) in [
        ("Bot model", "GPT-5.6 Terra"),
        ("Reasoning effort", "High"),
        ("Bot permissions", "Accept edits"),
    ] {
        h.get_by_role_and_label(ComboBox, picker).click();
        h.run_steps(3);
        h.get_by_label(choice).click();
        h.run_steps(3);
    }
    h.get_by_label_contains("The permission is for chats you open");
    pressed(&mut h, "Save");
    assert!(h.state().new_bot.is_none());
    let settings = chats.bot(one)?.settings;
    assert_eq!(settings.model.as_deref(), Some("gpt-5.6-terra"));
    assert_eq!(settings.effort.as_deref(), Some("high"));
    assert_eq!(settings.permission.as_deref(), Some("accept-edits"));

    // Its own mode wins over the one for every bot.
    let folder = a.canonicalize()?;
    h.state_mut().request_bot(Visit::new_chat(one, folder));
    h.run_steps(3);
    let chat = chats.list()?.remove(0).id;
    let options = chats.options(chat, None, None)?;
    assert_eq!(options.model.as_deref(), Some("gpt-5.6-terra"));
    assert_eq!(options.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(options.permission.as_deref(), Some("accept-edits"));

    // Another model takes its own effort levels.
    h.state_mut().bot_action(&ctx, Ask::Edit(one));
    h.run_steps(4);
    h.get_by_label("Role details").click();
    h.run_steps(20);
    h.get_by_role_and_label(ComboBox, "Bot model").click();
    h.run_steps(3);
    h.get_by_label("Default model").click();
    h.run_steps(3);
    pressed(&mut h, "Save");
    let settings = chats.bot(one)?.settings;
    assert_eq!((settings.model, settings.effort), (None, None));
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_claude_bot_s_effort_and_fast_mode_are_for_its_model() -> io::Result<()> {
    use crate::chat::{claude_choice::tests::claude, model_lists::stand_in};
    use egui::accesskit::Role::{CheckBox, ComboBox};
    use egui_kittest::kittest::NodeT;
    let root = tempfile::tempdir()?;
    let (mut h, a, ..) = setup(root.path())?;
    let claude = claude(&root.path().join("claude"))?;
    h.ctx.data_mut(|d| d.insert_temp(stand_in(), claude));
    let ctx = h.ctx.clone();
    let chats = h.state().sessions.chats()?;
    let role = Role {
        name: "Writer".into(),
        purpose: "Write".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let bot = chats.register_bot(&a, Provider::Claude, role)?;
    let open = |h: &mut Window, picker: &str| {
        h.get_by_role_and_label(ComboBox, picker).click();
        h.run_steps(3);
    };
    h.state_mut().bot_action(&ctx, Ask::Edit(bot));
    h.run_steps(4);
    h.get_by_label("Role details").click();
    h.run_steps(20);
    open(&mut h, "Bot model");
    h.get_by_label("Fable").click();
    h.run_steps(3);
    open(&mut h, "Reasoning effort");
    wait(&mut h, |h| {
        let fast = h.get_by_role_and_label(CheckBox, "Fast mode");
        !fast.accesskit_node().is_disabled()
    });
    h.get_by_label("Fast mode").click();
    h.run_steps(3);
    open(&mut h, "Reasoning effort");
    h.get_by_label("Max").click();
    h.run_steps(3);
    pressed(&mut h, "Save");
    let saved = || io::Result::Ok(chats.bot(bot)?.settings);
    let settings = saved()?;
    assert_eq!(settings.model.as_deref(), Some("fable"));
    assert_eq!(
        (settings.effort.as_deref(), settings.fast),
        (Some("max"), true)
    );

    h.state_mut().bot_action(&ctx, Ask::Edit(bot));
    h.run_steps(4);
    h.get_by_label("Role details").click();
    h.run_steps(20);
    open(&mut h, "Bot model");
    h.get_by_label("Opus").click();
    h.run_steps(3);
    pressed(&mut h, "Save");
    let settings = saved()?;
    assert_eq!(settings.model.as_deref(), Some("opus"));
    assert_eq!((settings.effort, settings.fast), (None, false));
    Ok(())
}

#[test]
fn bots_stay_under_the_pointer_and_move_once_it_leaves() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, one, two) = setup(root.path())?;
    let top = |h: &Window, name: &str| h.get_by_label(name).rect().top();
    let chats = h.state().sessions.chats()?;
    chats.open_bot_thread(one, "First")?;
    let read = |h: &mut Window, bot| {
        h.state_mut().bot_list.invalidate();
        wait(h, |h| {
            let rows = &h.state().bot_list.rows;
            rows.iter()
                .any(|row| row.bot.id == bot && !row.entries.is_empty())
        });
    };
    read(&mut h, one);
    assert!(top(&h, "Zebra") < top(&h, "Alpine"));
    let at = h.get_by_label("Zebra").rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.run_steps(2);
    std::thread::sleep(Duration::from_millis(5));
    chats.open_bot_thread(two, "Second")?;
    read(&mut h, two);
    assert_eq!(h.get_by_label("Zebra").rect().center().y, at.y);
    h.input_mut().events.push(egui::Event::PointerGone);
    h.run_steps(2);
    assert!(top(&h, "Alpine") < top(&h, "Zebra"));
    Ok(())
}
