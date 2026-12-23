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
    h.get_by_label("Planned · 1");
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
fn a_bot_whose_agent_has_no_read_only_mode_says_why_it_cannot_look() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, ..) = setup(root.path())?;
    let bot = h.state().sessions.chats()?.register_bot(
        &a,
        Provider::Claude,
        Role {
            name: "Claudia".into(),
            purpose: "Review".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    h.state_mut().bot_list.invalidate();
    visit(&mut h, bot, &a)?;
    h.get_by_label_contains("Not available for Claude bots.");
    assert!(h.query_by_label("Look now").is_none());
    Ok(())
}
