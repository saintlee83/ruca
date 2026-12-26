//! The group's tabs and marks in the real window, on scratch profiles. No agent starts:
//! answers are written straight into the store.
use super::*;
use crate::{
    bots::tests::{Window, needs_item, pressed, setup, wait},
    right_sidebar::Activity,
};
use egui_kittest::kittest::Queryable;
use ruca_sessions::chat::{
    Provider,
    items::{Change, Status},
};
use rusqlite::{Connection, params};

/// A finished answer by `bot` to a new post, and the bot's chat behind the room.
fn answer(
    h: &Window,
    folder: &Path,
    group: Uuid,
    room: Uuid,
    bot: Uuid,
    state: &str,
) -> io::Result<Uuid> {
    let other = |error: rusqlite::Error| io::Error::other(error);
    let chat = h
        .state()
        .sessions
        .chats()?
        .create(folder, Provider::Codex)?;
    let profile = folder.parent().unwrap().join("profile");
    let db = Connection::open(profile.join("sessions/chats.sqlite3")).map_err(other)?;
    let ids = [group, room, bot, chat].map(|id| id.to_string());
    let [group, room, bot, text] = &ids;
    db.execute(
        "INSERT INTO bot_group_chats SELECT ?1,g,bot,generation,?2 FROM bot_group_members WHERE g=?3 AND bot=?4",
        params![room, text, group, bot],
    )
    .map_err(other)?;
    db.execute(
        "INSERT INTO bot_group_posts(request,g,room,revision,audience,body,at) VALUES(?,?,?,1,'\"all\"','Go',1)",
        params![Uuid::new_v4().to_string(), group, room],
    )
    .map_err(other)?;
    let post = db.last_insert_rowid();
    db.execute(
        "INSERT INTO turns(chat,session,prompt,state,answer,created) VALUES(?,?,'x',?,'Done',1)",
        params![text, Uuid::new_v4().to_string(), state],
    )
    .map_err(other)?;
    db.execute(
        "INSERT INTO bot_group_deliveries VALUES(?,?,?,?)",
        params![post, bot, text, db.last_insert_rowid()],
    )
    .map_err(other)?;
    Ok(chat)
}

fn open(h: &mut Window, group: Uuid, room: Uuid) {
    let ctx = h.ctx.clone();
    let title = "Crew".into();
    h.state_mut()
        .group_action(&ctx, Ask::Open { group, room, title });
    h.run_steps(3);
}

fn marked(h: &Window, group: Uuid) -> Vec<Uuid> {
    let row = h.state().bot_list.groups.row(group).unwrap();
    row.unseen.iter().map(|answer| answer.room).collect()
}

#[test]
fn an_answer_marks_its_room_until_it_is_shown_in_the_window_in_use() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, zebra, alpine) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let group = id(&chats.create_group("Crew", &[zebra, alpine])?.id)?;
    let thread = chats.new_group_room(group, "Side")?;
    answer(&h, &a, group, group, zebra, "completed")?;
    answer(&h, &a, group, thread, alpine, "failed")?;
    h.state_mut().bot_list.invalidate();
    wait(&mut h, |h| h.state().bot_list.groups.row(group).is_some());
    assert_eq!(marked(&h, group), [group, thread]);
    let shown = |h: &Window, show| {
        let prefs = Preferences {
            show,
            ..Default::default()
        };
        h.state().bot_list.shown_groups(&prefs, &[], None).len()
    };
    for show in [Show::Unread, Show::Attention, Show::Awake] {
        assert_eq!(shown(&h, show), 1);
    }
    assert_eq!(shown(&h, Show::Working), 0);

    // Behind another application's window nobody reads it.
    h.input_mut().focused = false;
    open(&mut h, group, thread);
    wait(&mut h, |h| h.query_by_label("Failed").is_some());
    h.run_steps(5);
    assert_eq!(chats.unseen_group_answers(group)?.len(), 2);
    h.input_mut().focused = true;
    wait(&mut h, |h| marked(h, group) == [group]);
    assert_eq!(shown(&h, Show::Attention), 0);
    open(&mut h, group, group);
    wait(&mut h, |h| marked(h, group).is_empty());
    assert_eq!(shown(&h, Show::Unread), 0);
    assert!(chats.unseen_group_answers(group)?.is_empty());
    Ok(())
}

#[test]
fn a_room_brings_its_groups_members_items_and_threads_beside_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, zebra, alpine) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let group = id(&chats.create_group("Crew", &[zebra, alpine])?.id)?;
    let thread = chats.new_group_room(group, "Release plan")?;
    let chat = answer(&h, &a, group, group, alpine, "completed")?;
    let elsewhere = needs_item(&chats, zebra)?.number;
    let notes = chats.change_item(
        alpine,
        Uuid::new_v4(),
        None,
        Change::Add {
            chat: Some(chat),
            title: "Write notes".into(),
            description: "For the release.".into(),
            done_means: "They are written.".into(),
            status: Status::Working,
        },
    )?;
    h.state_mut().bot_list.invalidate();
    wait(&mut h, |h| h.state().bot_list.groups.row(group).is_some());
    h.state_mut().right_sidebar_open = true;
    h.state_mut().activity = Activity::Ports;
    open(&mut h, group, group);
    wait(&mut h, |h| h.state().bot_list.panel.shown() == Some(group));
    assert!(h.state().activity == Activity::BotHome);
    assert_eq!(h.state().bot_needs(), 1);
    h.get_by_label("Zebra · 1 need you");
    let notes = format!("#{} · Write notes · Alpine", notes.number);
    let elsewhere = format!("#{elsewhere} · Confirm platform · Zebra");
    // Only what the group took on, until every item is asked for.
    wait(&mut h, |h| h.query_by_label(&notes).is_some());
    assert!(h.query_by_label(&elsewhere).is_none());
    pressed(&mut h, "Everywhere");
    pressed(&mut h, &elsewhere);
    wait(&mut h, |h| h.query_by_label("Your reply").is_some());
    pressed(&mut h, "Back");
    h.get_by_label(&notes);
    // By what waits for the owner, and by bot.
    pressed(&mut h, "Needs you only · 1");
    h.get_by_label(&elsewhere);
    assert!(h.query_by_label(&notes).is_none());
    pressed(&mut h, "All bots");
    pressed(&mut h, "Alpine · 1");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    h.get_by_label("1 bot");
    h.get_by_label("No items match.");
    pressed(&mut h, "Clear filters");
    h.get_by_label("All bots");
    h.get_by_label(&elsewhere);
    h.get_by_label(&notes);

    pressed(&mut h, "Chats");
    assert!(h.state().activity == Activity::BotChats);
    let row = |h: &Window| {
        let rows = h.query_all_by_label("Release plan");
        rows.map(|row| row.rect())
            .max_by(|a, b| a.left().total_cmp(&b.left()))
            .unwrap()
    };
    let at = row(&h).center();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerMoved(at));
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    wait(&mut h, |h| h.state().front_room() == Some(thread));
    // The panel stays on the group, and leaves with its rooms.
    assert!(h.state().activity == Activity::BotChats);
    let tabs = h.state_mut().benches.get_mut(&a).unwrap();
    let plain = chats.create(&a, Provider::Codex)?;
    tabs.reveal(Tab::Conversation(plain, "Plain".into()));
    wait(&mut h, |h| !h.state().bot_shown());
    assert!(h.state().activity == Activity::Ports);
    Ok(())
}
