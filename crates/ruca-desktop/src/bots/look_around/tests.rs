//! Look around in the real window, on scratch profiles. Look now is never clicked: it starts an agent.
use crate::bots::{
    Visit,
    tests::{Window, pressed, setup, wait},
};
use egui_kittest::kittest::Queryable;
use ruca_sessions::{
    Uuid,
    chat::{Provider, bots::Role, schedule::look_around::Every},
};
use std::io;

/// A suggestion as a look leaves it.
fn suggest(root: &std::path::Path, bot: Uuid, title: &str, links: &[&str]) -> Uuid {
    let id = Uuid::new_v4();
    let db = rusqlite::Connection::open(root.join("profile/sessions/chats.sqlite3")).unwrap();
    db.execute(
        "INSERT INTO bot_look_suggestions(id,bot,key,title,why,ask,created) VALUES(?,?,?,?,'It fails.','Fix it.',1)",
        rusqlite::params![id.to_string(), bot.to_string(), title, title],
    )
    .unwrap();
    db.execute(
        "INSERT INTO bot_look_links(suggestion,links) VALUES(?,?)",
        rusqlite::params![id.to_string(), serde_json::to_string(links).unwrap()],
    )
    .unwrap();
    id
}

fn visit(h: &mut Window, bot: Uuid, folder: &std::path::Path) -> io::Result<()> {
    h.state_mut().right_sidebar_open = true;
    h.state_mut()
        .request_bot(Visit::home(bot, folder.canonicalize()?));
    wait(h, |h| h.query_by_label("Look around").is_some());
    Ok(())
}

#[test]
fn a_bot_looks_only_once_turned_on_and_its_suggestion_becomes_an_item() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, bot, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    visit(&mut h, bot, &a)?;
    h.get_by_label_contains("Each look starts Codex");
    assert!(h.query_by_label("Look now").is_none());
    assert!(chats.look_around(bot)?.schedule.is_none());

    pressed(&mut h, "Look around");
    wait(&mut h, |h| h.query_by_label("Look now").is_some());
    let look = chats.look_around(bot)?;
    assert_eq!(look.every, Some(Every::WhenAsked));
    assert!(look.last.is_none(), "turning it on starts nothing");
    // Not an automation of its own.
    h.get_by_label("No automations yet.");

    let db = rusqlite::Connection::open(root.path().join("profile/sessions/chats.sqlite3"))
        .map_err(io::Error::other)?;
    for (n, title) in ["Fix the test", "Tidy"].iter().enumerate() {
        db.execute(
            "INSERT INTO bot_look_suggestions(id,bot,key,title,why,ask,created) VALUES(?,?,?,?,'It fails.','Fix it.',?)",
            rusqlite::params![Uuid::new_v4().to_string(), bot.to_string(), title, title, 9 - n],
        )
        .map_err(io::Error::other)?;
    }
    wait(&mut h, |h| h.query_by_label("Suggestions · 2").is_some());
    let click = |h: &mut Window, label: &str| {
        h.get_all_by_label(label).next().unwrap().click_accesskit();
        h.run_steps(3);
    };
    click(&mut h, "Add as item");
    wait(&mut h, |h| h.query_by_label("Suggestions · 1").is_some());
    h.get_by_label("Added to Planned as #1.");
    // Items and suggestions are read one after the other.
    wait(&mut h, |h| h.query_by_label("Planned · 1").is_some());
    assert_eq!(chats.item_detail(bot, 1, 0, 5)?.item.title, "Fix the test");
    click(&mut h, "Dismiss");
    wait(&mut h, |h| h.query_by_label("Suggestions · 1").is_none());
    assert_eq!(chats.items(bot, None, None, true, None, 5)?.items.len(), 1);

    pressed(&mut h, "Look around");
    wait(&mut h, |h| h.query_by_label("Look now").is_none());
    assert!(chats.look_around(bot)?.schedule.is_none());
    Ok(())
}

#[test]
fn the_setting_says_what_a_look_of_the_bot_s_agent_may_do() -> io::Result<()> {
    for (provider, says, can) in [
        (Provider::Claude, "uses your Claude plan", true),
        (Provider::Gemini, "Not available for Gemini bots.", false),
    ] {
        let root = tempfile::tempdir()?;
        let (mut h, a, ..) = setup(root.path())?;
        let chats = h.state().sessions.chats()?;
        let bot = chats.register_bot(
            &a,
            provider,
            Role {
                name: "Ada".into(),
                purpose: "Review".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )?;
        h.state_mut().bot_list.invalidate();
        visit(&mut h, bot, &a)?;
        h.get_by_label_contains(says);
        assert!(h.query_by_label("Look now").is_none());
        if can {
            pressed(&mut h, "Look around");
            wait(&mut h, |h| h.query_by_label("Look now").is_some());
            assert_eq!(chats.look_around(bot)?.every, Some(Every::WhenAsked));
        }
    }
    Ok(())
}

#[test]
fn a_new_suggestion_is_marked_until_it_is_on_show_and_its_links_open_only_when_clicked()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, bot, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    h.state_mut().settings.links_in_ruca = Some(false);
    const PAGE: &str = "https://example.invalid/pull/1";
    let long = format!("https://github.com.{}.invalid/", "a".repeat(200));
    std::fs::write(a.join("a%20b#1.md"), "one\ntwo")?;
    std::fs::write(a.join("a b"), "another file")?;
    let links = ["a%20b#1.md:2", PAGE, "../b", &long];
    suggest(root.path(), bot, "Fix the test", &links);
    h.state_mut().bot_list.invalidate();
    // The sidebar tells of it, and reading the list for that does not count as seeing it.
    wait(&mut h, |h| h.query_by_label("1 new suggestion").is_some());
    assert_eq!(chats.unseen_look_suggestions(bot)?, 1);
    let opens = |h: &Window| {
        let output = &h.output().platform_output.commands;
        output.iter().any(
            |command| matches!(command, eframe::egui::OutputCommand::OpenUrl(open) if open.url == PAGE),
        )
    };

    // It leads to the list, also from another of the bot's tabs and with its sidebar closed before.
    h.state_mut().right_sidebar_open = false;
    h.state_mut().bot_list.panel.closed.insert(bot);
    h.get_by_label("1 new suggestion").click_accesskit();
    wait(&mut h, |h| h.query_by_label("Suggestions · 1").is_some());
    wait(&mut h, |h| h.query_by_label("1 new suggestion").is_none());
    assert_eq!(chats.unseen_look_suggestions(bot)?, 0);
    h.run_steps(4);
    assert!(h.state().right_sidebar_open);
    // Its mark stays while the list does.
    h.get_by_label("New");
    // The end of a long host is what counts, so it is never cut.
    let height = |label: &str| h.get_by_label(label).rect().height();
    assert!(height(&long) > 3. * height(PAGE));
    assert!(h.state().next.is_none() && !opens(&h));

    let link = |h: &mut Window, label: &str| {
        h.get_by_label(label).click_accesskit();
        h.run_steps(1);
    };
    link(&mut h, PAGE);
    assert!(opens(&h));
    link(&mut h, "../b");
    wait(&mut h, |h| h.state().error.is_some());
    let error = h.state_mut().error.take().unwrap();
    assert!(error.contains("does not identify a file"), "{error}");
    link(&mut h, "a%20b#1.md:2");
    wait(&mut h, |h| {
        let tabs = &h.state().benches[&a];
        tabs.title(tabs.front) == "a%20b#1.md"
    });

    // Seen before, it carries no mark when the list shows again.
    visit(&mut h, bot, &a)?;
    wait(&mut h, |h| h.query_by_label("Suggestions · 1").is_some());
    assert!(h.query_by_label("New").is_none());
    Ok(())
}

#[test]
fn what_to_look_for_is_saved_on_leaving_the_field() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, bot, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    chats.set_look_around(bot, Some(Every::WhenAsked))?;
    visit(&mut h, bot, &a)?;
    let field = |h: &Window| {
        h.get_by_role_and_label(eframe::egui::accesskit::Role::TextInput, "Look for")
            .value()
            .unwrap_or_default()
    };
    wait(&mut h, |h| h.query_by_label("Look now").is_some());
    h.get_by_role_and_label(eframe::egui::accesskit::Role::TextInput, "Look for")
        .focus();
    h.run_steps(2);
    let typed = eframe::egui::Event::Text("Failing checks ".into());
    h.input_mut().events.push(typed);
    h.run_steps(3);
    assert_eq!(chats.look_around(bot)?.focus, "", "not while typing");
    h.key_press(eframe::egui::Key::Enter);
    wait(&mut h, |_| {
        chats.look_around(bot).unwrap().focus == "Failing checks"
    });
    // What is stored shows, and follows a change made elsewhere.
    wait(&mut h, |h| field(h) == "Failing checks");
    chats.set_look_focus(bot, "Open questions")?;
    wait(&mut h, |h| field(h) == "Open questions");

    // Typed and not left when the page goes, and when Ruca does.
    let typed = |h: &mut Window, text: &str| {
        h.get_by_role_and_label(eframe::egui::accesskit::Role::TextInput, "Look for")
            .focus();
        h.run_steps(2);
        let typed = eframe::egui::Event::Text(text.into());
        h.input_mut().events.push(typed);
        h.run_steps(3);
    };
    typed(&mut h, " and builds");
    h.state_mut().activity = crate::right_sidebar::Activity::BotChats;
    wait(&mut h, |_| {
        chats.look_around(bot).unwrap().focus == "Open questions and builds"
    });
    h.state_mut().activity = crate::right_sidebar::Activity::BotHome;
    wait(&mut h, |h| h.query_by_label("Look now").is_some());
    typed(&mut h, " today");
    h.state().finish_look_focus();
    assert_eq!(
        chats.look_around(bot)?.focus,
        "Open questions and builds today"
    );
    Ok(())
}

#[test]
fn an_older_save_does_not_come_after_the_one_on_closing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (h, _, _, bot, _) = setup(root.path())?;
    let sessions = h.state().sessions.clone();
    let store = sessions.clone();
    let looking = super::Looking {
        focus: Some("Newer".into()),
        keeping: Some(crate::job::Job::start(&h.ctx, move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            store.chats()?.set_look_focus(bot, "Older")
        })),
        ..Default::default()
    };
    looking.finish_focus(&sessions, bot)?;
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(sessions.chats()?.look_around(bot)?.focus, "Newer");
    Ok(())
}

#[test]
fn look_now_starts_after_every_save_of_what_to_look_for() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (h, _, _, bot, _) = setup(root.path())?;
    let sessions = h.state().sessions.clone();
    let store = sessions.clone();
    let mut looking = super::Looking {
        focus: Some("Newer".into()),
        keeping: Some(crate::job::Job::start(&h.ctx, move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            store.chats()?.set_look_focus(bot, "Older")
        })),
        look_next: true,
        ..Default::default()
    };
    // Look around is off, so the look itself is refused and no agent starts.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while looking.error.is_none() {
        assert!(std::time::Instant::now() < deadline);
        looking.keep_focus(&h.ctx, &sessions, bot);
        looking.poll(&h.ctx);
        if looking.writing.is_some() {
            assert_eq!(sessions.chats()?.look_around(bot)?.focus, "Newer");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(looking.error.unwrap().contains("Turn on Look around"));
    assert_eq!(sessions.chats()?.look_around(bot)?.focus, "Newer");
    Ok(())
}

#[test]
fn what_was_typed_back_is_kept_until_an_older_save_has_ended() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (h, _, _, bot, _) = setup(root.path())?;
    let sessions = h.state().sessions.clone();
    sessions.chats()?.set_look_focus(bot, "First")?;
    let look = sessions.chats()?.look_around(bot)?;
    let store = sessions.clone();
    let mut looking = super::Looking {
        focus: Some("First".into()),
        keeping: Some(crate::job::Job::start(&h.ctx, move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            store.chats()?.set_look_focus(bot, "Older")
        })),
        ..Default::default()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while looking.focus.is_some() {
        assert!(std::time::Instant::now() < deadline);
        looking.keep_focus(&h.ctx, &sessions, bot);
        let shown = std::cell::RefCell::new(&mut looking);
        eframe::egui::__run_test_ui(|ui| shown.borrow_mut().focus_field(ui, bot, &look));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(looking.keeping.is_none());
    assert_eq!(sessions.chats()?.look_around(bot)?.focus, "First");
    Ok(())
}
