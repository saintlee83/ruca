//! The rows in the real window, on scratch profiles. No agent starts.
use crate::{
    bots::{
        Visit,
        tests::{Window, needs_item, pressed, setup, wait},
    },
    right_sidebar::Activity,
    tabs::Tab,
};
use egui_kittest::kittest::Queryable;
use ruca_sessions::Uuid;
use rusqlite::{Connection, params};
use std::io;

fn chat_shown(h: &Window, chat: Uuid) -> bool {
    matches!(h.state().front_tab(), Some(Tab::Conversation(id, _)) if *id == chat)
}

#[test]
fn a_bot_s_changes_show_in_its_chat_and_open_the_item() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    needs_item(&chats, one)?;
    h.state_mut()
        .request_bot(Visit::home(one, a.canonicalize()?));
    let added = "Added #1 Confirm platform";
    let moved = "Moved #1 Confirm platform to Needs you: Choose one.";
    wait(&mut h, |h| {
        h.query_by_label(added).is_some() && h.state().bot_list.panel.shows(one)
    });
    assert!(h.get_by_label(added).rect().top() < h.get_by_label(moved).rect().top());
    assert!(h.query_by_label("Choose one.").is_none());
    pressed(&mut h, moved);
    h.get_by_label("Choose one.");

    h.state_mut().right_sidebar_open = false;
    h.state_mut().activity = Activity::BotChats;
    h.run_steps(3);
    h.query_all_by_label("Open item").next().unwrap().click();
    wait(&mut h, |h| h.query_by_label("Your reply").is_some());
    assert!(h.state().right_sidebar_open);
    assert!(h.state().activity == Activity::BotHome);
    Ok(())
}

#[test]
fn a_handoff_leads_to_the_other_bot_s_chat_and_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, b, one, two) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let parent = chats.open_bot_thread(one, "home")?;
    let child = chats.open_bot_thread(two, "Build")?;
    let profile = h.state().store.profile_dir();
    let db = Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
    for (chat, prompt, at) in [(parent, "Plan it", 100), (child, "Build it", 200)] {
        db.execute(
            "INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,?,'All built','completed',?)",
            params![chat.to_string(), Uuid::new_v4().to_string(), prompt, at],
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO bot_handoffs(id,sender,target,grant_generation,parent,child,turn,saved)
         VALUES('request',?,?,'grant',?,?,last_insert_rowid(),'build')",
        [one, two, parent, child].map(|id| id.to_string()),
    )
    .unwrap();

    h.state_mut()
        .request_bot(Visit::home(one, a.canonicalize()?));
    let sent = "Handed off to Alpine · build · Done";
    wait(&mut h, |h| h.query_by_label(sent).is_some());
    let prompt = h.get_by_label("Plan it").rect();
    assert!(prompt.top() < h.get_by_label(sent).rect().top());
    pressed(&mut h, "Open chat");
    wait(&mut h, |h| chat_shown(h, child));
    assert_eq!(h.state().workspace.as_deref(), Some(b.as_path()));
    let taken = "Task from Zebra · build";
    wait(&mut h, |h| h.query_by_label(taken).is_some());
    let prompt = h.get_by_label("Build it").rect();
    assert!(h.get_by_label(taken).rect().top() < prompt.top());
    pressed(&mut h, "Open chat");
    wait(&mut h, |h| chat_shown(h, parent));
    Ok(())
}

#[test]
fn an_automation_made_in_a_bot_s_chat_opens_from_its_row() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, one, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let home = chats.open_bot_thread(one, "home")?;
    chats.save_prompt(one, "nightly", "Check it")?;
    let id = chats.propose_bot_schedule(&Default::default(), |chats| {
        let id = chats.schedule(one, "nightly", 3600, false, false)?;
        chats.record_schedule_chat(id, home)?;
        Ok(id)
    })?;
    chats.edit_memory_in(Some(home), one, None, Some("Use tabs"), None)?;
    h.state_mut()
        .request_bot(Visit::home(one, a.canonicalize()?));
    wait(&mut h, |h| {
        h.query_by_label("Automation created · nightly").is_some()
            && h.query_by_label("Remembered: Use tabs").is_some()
    });
    pressed(&mut h, "Open automation");
    assert_eq!(h.state().page, crate::Page::Automations);
    wait(&mut h, |h| h.query_by_label("Switch on").is_some());
    assert!(h.query_all_by_label("Not switched on").next().is_some());
    assert!(h.query_all_by_label("Check it").next().is_some());
    h.get_by_label_contains("Review them in Bots");
    assert!(!chats.schedule_by_id(id)?.enabled);
    h.get_by_label("Switch on").scroll_to_me();
    h.run_steps(4);
    pressed(&mut h, "Switch on");
    wait(&mut h, |_| chats.schedule_by_id(id).unwrap().enabled);
    Ok(())
}
