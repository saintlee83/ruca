use super::*;
use crate::bots::{
    HOME, Visit,
    groups::tests::secondary,
    tests::{Window, pressed, setup, wait},
};
use egui::accesskit::Role;
use egui_kittest::kittest::{By, Queryable};
use std::{io, path::Path};

pub(in crate::bots) fn turn(root: &Path, chat: Uuid, state: &str) -> io::Result<()> {
    let db = rusqlite::Connection::open(root.join("profile/sessions/chats.sqlite3"))
        .map_err(io::Error::other)?;
    db.execute(
        "INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,'Go','All built',?,?)",
        rusqlite::params![
            chat.to_string(),
            Uuid::new_v4().to_string(),
            state,
            crate::sidebar::now_ms() + 60_000
        ],
    )
    .map_err(io::Error::other)?;
    Ok(())
}

pub(in crate::bots) fn says(h: &Window, text: &'static str) -> bool {
    h.query_all(
        By::new().predicate(move |node| node.value().is_some_and(|value| value.contains(text))),
    )
    .next()
    .is_some()
}

fn ask(h: &mut Window, bot: &str) {
    secondary(h, bot);
    pressed(h, "Delete bot…");
}

#[test]
fn a_bot_is_deleted_from_its_row_after_one_question_and_its_open_chat_goes_on() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, zebra, alpine) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let home = chats.open_bot_thread(zebra, HOME)?;
    let blank = chats.open_bot_thread(zebra, "Blank")?;
    turn(root.path(), home, "completed")?;
    chats.edit_memory(zebra, None, Some("Likes tests"), None)?;
    let team: Uuid = chats
        .create_group("Team", &[zebra, alpine])?
        .id
        .parse()
        .unwrap();
    let cwd = chats.bot(zebra)?.cwd;
    h.state_mut()
        .request_bot(Visit::recorded(zebra, cwd.clone(), blank, "Blank".into()));
    h.state_mut().request_bot(Visit::home(zebra, cwd));
    let replies = &mut h.state_mut().settings.bots.group_replies;
    replies.insert(team, Replies::Bot(zebra));
    h.state_mut().settings.bots.order = vec![zebra, alpine];
    h.state_mut().bot_list.invalidate();
    wait(&mut h, |h| h.state().bot_list.groups.row(team).is_some());
    assert_eq!(h.state().benches[&a].list.len(), 2);

    ask(&mut h, "Zebra");
    wait(&mut h, |h| {
        says(
            h,
            "This deletes its settings and 1 memory. It also leaves 1 group.",
        )
    });
    assert!(says(&h, "Delete Zebra?"));
    assert!(says(
        &h,
        "The files in its folder are not touched. Its 1 chat stays as an ordinary chat."
    ));
    pressed(&mut h, "Cancel");
    assert!(h.state().bot_list.deleting.is_none());
    assert_eq!(chats.memory_facts(zebra, None, 9)?.len(), 1);
    assert_eq!(h.state().benches[&a].list.len(), 2);

    // What was added since the question is not deleted unseen.
    ask(&mut h, "Zebra");
    wait(&mut h, |h| says(h, "1 memory"));
    chats.edit_memory(zebra, None, Some("Likes docs"), None)?;
    pressed(&mut h, "Delete bot");
    wait(&mut h, |h| {
        says(h, "was not deleted") && says(h, "2 memories")
    });
    let deleting = h.state_mut().bot_list.deleting.as_mut().unwrap();
    deleting.error = Some("Zebra was not deleted. ".repeat(20));
    crate::controls::dialog_tests::fits_small(&mut h, "Cancel");
    chats.bot(zebra)?;
    pressed(&mut h, "Delete bot");
    wait(&mut h, |h| h.state().bot_list.deleting.is_none());
    assert!(chats.bot(zebra).is_err());
    wait(&mut h, |h| h.query_all_by_label("Zebra").next().is_none());
    h.get_by_label("Alpine");
    let app = h.state();
    let tabs = &app.benches[&a];
    assert!(matches!(tabs.list.as_slice(), [Tab::Conversation(id, _)] if *id == home));
    assert!(app.settings.bots.group_replies.is_empty());
    assert_eq!(app.settings.bots.order, [alpine]);
    assert_eq!(app.error, None);
    // The chat in front is an ordinary one now.
    h.run_steps(5);
    wait(&mut h, |h| h.state().bot_list.panel.shown().is_none());
    assert_eq!(chats.history(home, None, 9)?.len(), 1);
    assert_eq!(h.state().error, None);
    Ok(())
}

#[test]
fn a_bot_at_work_is_kept_and_the_dialog_says_why() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, zebra, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let home = chats.open_bot_thread(zebra, HOME)?;
    turn(root.path(), home, "running")?;
    ask(&mut h, "Zebra");
    wait(&mut h, |h| says(h, "This bot is working."));
    pressed(&mut h, "Delete bot");
    assert!(
        h.state()
            .bot_list
            .deleting
            .as_ref()
            .unwrap()
            .delete
            .is_none()
    );
    pressed(&mut h, "Cancel");
    chats.bot(zebra)?;
    Ok(())
}

#[test]
fn several_bots_go_after_a_question_that_names_each_and_one_that_changed_stays() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, zebra, alpine) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let role = |name: &str| ruca_sessions::chat::bots::Role {
        name: name.into(),
        purpose: "Review".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let codex = ruca_sessions::chat::Provider::Codex;
    let middle = chats.register_bot(&a, codex, role("Middle"))?;
    let busy = chats.register_bot(&a, codex, role("Busy"))?;
    chats.edit_memory(zebra, None, Some("Likes tests"), None)?;
    let home = chats.open_bot_thread(middle, HOME)?;
    turn(root.path(), chats.open_bot_thread(busy, HOME)?, "running")?;
    h.state_mut().bot_list.invalidate();
    wait(&mut h, |h| h.state().bot_list.rows.len() == 4);
    let ctx = h.ctx.clone();
    h.state_mut().bot_action(
        &ctx,
        crate::bots::Ask::Delete(vec![zebra, middle, alpine, busy]),
    );
    // The name it has when it is looked at counts, not the one the list still shows.
    chats.rename_bot(alpine, "Alp")?;
    h.state_mut().bot_list.deleting.as_mut().unwrap().look(
        &ctx,
        &ruca_sessions::Store::at(&root.path().join("profile"))?,
    );
    wait(&mut h, |h| says(h, "This bot is working."));
    for text in [
        "Delete 4 bots?",
        "Zebra",
        "Middle",
        "Alp",
        "Busy",
        "This deletes its settings and 1 memory.",
        "The files in its folder are not touched.",
    ] {
        assert!(says(&h, text), "{text}");
    }
    assert_eq!(chats.bots()?.len(), 5);

    // One starts to work between the question and the answer.
    turn(root.path(), home, "running")?;
    pressed(&mut h, "Delete 3 bots");
    wait(&mut h, |h| says(h, "Deleted Zebra and Alp."));
    assert!(chats.bot(zebra).is_err() && chats.bot(alpine).is_err());
    chats.bot(middle)?;
    chats.bot(busy)?;
    assert!(says(&h, "Delete 2 bots?"));
    wait(&mut h, |h| {
        // The runs of its text repeat what a label says.
        let working = By::new().role(Role::Label).predicate(|node| {
            node.value()
                .is_some_and(|value| value.starts_with("This bot is working."))
        });
        h.query_all(working).count() == 2
    });
    pressed(&mut h, "Delete bots");
    assert!(
        h.state()
            .bot_list
            .deleting
            .as_ref()
            .unwrap()
            .delete
            .is_none()
    );

    // It is asked about again as it is now, and what cannot go is told once more.
    let db = rusqlite::Connection::open(root.path().join("profile/sessions/chats.sqlite3"))
        .map_err(io::Error::other)?;
    let ends = "UPDATE turns SET state='completed',finished=9 WHERE chat=?";
    db.execute(ends, [home.to_string()])
        .map_err(io::Error::other)?;
    pressed(&mut h, "Close");
    assert!(h.state().bot_list.deleting.is_none());
    h.state_mut()
        .bot_action(&ctx, crate::bots::Ask::Delete(vec![middle, busy]));
    wait(&mut h, |h| says(h, "Its 1 chat stays as an ordinary chat."));
    pressed(&mut h, "Delete 1 bot");
    // Busy was said to stay, and nothing that was agreed to failed.
    wait(&mut h, |h| h.state().bot_list.deleting.is_none());
    assert!(chats.bot(middle).is_err());
    chats.bot(busy)?;
    assert_eq!(chats.history(home, None, 9)?.len(), 1);
    assert_eq!(h.state().error, None);
    Ok(())
}

#[test]
fn a_group_keeps_the_last_of_its_bots_and_the_question_says_so() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, zebra, alpine) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let team: Uuid = chats
        .create_group("Team", &[zebra, alpine])?
        .id
        .parse()
        .unwrap();
    let ctx = h.ctx.clone();
    h.state_mut()
        .bot_action(&ctx, crate::bots::Ask::Delete(vec![zebra, alpine]));
    wait(&mut h, |h| {
        says(h, "Without it, the group “Team” would have no bot left.")
    });
    pressed(&mut h, "Delete 1 bot");
    wait(&mut h, |h| h.state().bot_list.deleting.is_none());
    assert!(chats.bot(zebra).is_err());
    assert_eq!(chats.group(team)?.members, [alpine.to_string()]);
    Ok(())
}

#[test]
fn only_the_bot_a_group_would_be_empty_without_is_told_to_stay() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (h, a, _, zebra, alpine) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let role = ruca_sessions::chat::bots::Role {
        name: "Middle".into(),
        purpose: "Review".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let middle = chats.register_bot(&a, ruca_sessions::chat::Provider::Codex, role)?;
    // The group of the last two comes first.
    let last = chats.create_group("Last", &[middle, alpine])?;
    chats.reorder_group(last.id.parse().unwrap(), last.revision, 0)?;
    chats.create_group("First", &[zebra, middle])?;
    let ids = [zebra, middle, alpine];
    let review = |id: &Uuid| chats.review_bot_deletion(*id).map(Contents::Bot);
    let reviews: io::Result<Vec<_>> = ids.iter().map(review).collect();
    let mut found: Vec<_> = reviews?.into_iter().map(Ok).collect();
    last_of_groups(&chats, &ids, &mut found);
    // As the store has it when they are deleted one after another.
    for (id, found) in ids.iter().zip(&found) {
        let shown = chats.review_bot_deletion(*id);
        let gone = shown.and_then(|shown| chats.delete_bot(*id, &shown));
        assert_eq!(gone.is_err(), *id == middle);
        assert_eq!(found.is_err(), *id == middle);
    }
    let Err(why) = &found[1] else {
        unreachable!();
    };
    assert!(why.contains("“First”"), "{why}");
    Ok(())
}

#[test]
fn a_deletion_that_was_agreed_to_ends_before_ruca_quits() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, zebra, alpine) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    h.state_mut().settings.bots.order = vec![zebra, alpine];
    let (ctx, store) = (h.ctx.clone(), h.state().sessions.clone());
    h.state_mut()
        .bot_action(&ctx, crate::bots::Ask::Delete(vec![zebra, alpine]));
    wait(&mut h, |h| h.query_by_label("Delete 2 bots").is_some());
    // Another writer keeps it waiting for a while.
    let db = rusqlite::Connection::open(root.path().join("profile/sessions/chats.sqlite3"))
        .map_err(io::Error::other)?;
    db.execute_batch("BEGIN IMMEDIATE")
        .map_err(io::Error::other)?;
    let deleting = h.state_mut().bot_list.deleting.as_mut().unwrap();
    deleting.start(&ctx, &store);
    let other = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(400));
        db.execute_batch("COMMIT").unwrap();
    });
    eframe::App::on_exit(h.state_mut(), None);
    assert!(chats.bot(zebra).is_err() && chats.bot(alpine).is_err());
    assert!(h.state().settings.bots.order.is_empty());
    other.join().unwrap();
    Ok(())
}

#[test]
fn deleting_from_the_editor_keeps_typed_changes_until_the_bot_is_gone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, zebra, _) = setup(root.path())?;
    let ctx = h.ctx.clone();
    h.state_mut()
        .bot_action(&ctx, crate::bots::Ask::Edit(zebra));
    h.run_steps(3);
    pressed(&mut h, "Delete bot…");
    wait(&mut h, |h| says(h, "This deletes its settings."));
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().bot_list.deleting.is_none());
    assert!(h.state().new_bot.is_some());
    pressed(&mut h, "Delete bot…");
    wait(&mut h, |h| says(h, "This deletes its settings."));
    pressed(&mut h, "Delete bot");
    wait(&mut h, |h| h.state().bot_list.deleting.is_none());
    assert!(h.state().new_bot.is_none());
    assert!(h.state().sessions.chats()?.bot(zebra).is_err());
    Ok(())
}

#[test]
fn a_group_with_messages_goes_with_its_open_rooms() -> io::Result<()> {
    group_goes(false)
}

#[test]
fn a_group_goes_with_the_unsent_words_of_a_room_that_is_not_open() -> io::Result<()> {
    group_goes(true)
}

fn group_goes(closed: bool) -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, zebra, alpine) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let team: Uuid = chats
        .create_group("Team", &[zebra, alpine])?
        .id
        .parse()
        .unwrap();
    chats.new_group_room(team, "Side")?;
    chats.post_group(
        ruca_sessions::chat::groups::Message {
            group: team,
            room: Some(team),
            revision: 1,
            request: Uuid::new_v4(),
            text: "Only a note".into(),
            audience: ruca_sessions::chat::groups::Audience::OwnerNote,
            reply_to: None,
        },
        Path::new(""),
    )?;
    h.state_mut().bot_list.invalidate();
    wait(&mut h, |h| h.state().bot_list.groups.row(team).is_some());
    pressed(&mut h, "Team");
    assert_eq!(h.state().benches[&a].list.len(), 1);
    secondary(&mut h, "Side");
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    let ctx = h.ctx.clone();
    let drafts = root.path().join("profile/chat-drafts/text.sqlite3");
    let kept = || {
        let bytes = std::fs::read(&drafts).unwrap_or_default();
        String::from_utf8_lossy(&bytes).contains("not posted yet")
    };
    let room = h.state_mut().bot_list.rooms.get_mut(&team).unwrap();
    room.focus_composer();
    // Not before a worker has read the room.
    wait(&mut h, |h| h.ctx.wants_keyboard_input());
    let words = egui::Event::Text("not posted yet".into());
    h.input_mut().events.push(words);
    wait(&mut h, |_| kept());
    if closed {
        // As after a start of Ruca, if its tab was closed before.
        let app = h.state_mut();
        app.bot_list.rooms.clear();
        app.benches.get_mut(&a).unwrap().list.clear();
        h.run_steps(3);
        assert!(h.state().bot_list.rooms.is_empty());
    }
    h.state_mut()
        .group_action(&ctx, crate::bots::groups::Ask::Delete(team));
    wait(&mut h, |h| {
        says(h, "This deletes 2 threads with 1 message.")
    });
    assert!(says(&h, "Its bots are not deleted."));
    pressed(&mut h, "Cancel");
    chats.group(team)?;
    h.state_mut()
        .group_action(&ctx, crate::bots::groups::Ask::Delete(team));
    wait(&mut h, |h| says(h, "with 1 message."));
    pressed(&mut h, "Delete group");
    wait(&mut h, |h| h.state().bot_list.groups.row(team).is_none());
    assert!(chats.group(team).is_err());
    wait(&mut h, |_| !kept());
    assert!(h.state().benches[&a].list.is_empty());
    assert_eq!(chats.bots()?.len(), 3);
    Ok(())
}

#[test]
fn a_bot_takes_the_unsent_words_of_its_silent_chats_along_and_leaves_those_of_a_new_chat()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, zebra, _) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    let provider = chats.bot(zebra)?.provider;
    chats.add_account(provider, "work", None)?;
    let threads = [
        (
            chats.open_bot_thread(zebra, "Plain")?,
            "words of a plain chat",
        ),
        (
            chats.open_bot_thread(zebra, "Bound")?,
            "words of a bound chat",
        ),
    ];
    rusqlite::Connection::open(root.path().join("profile/sessions/chats.sqlite3"))
        .and_then(|db| {
            let bind = "INSERT INTO chat_provider_accounts(chat,account) SELECT ?,id FROM provider_accounts";
            db.execute(bind, [threads[1].0.to_string()])
        })
        .map_err(io::Error::other)?;
    let drafts = root.path().join("profile/chat-drafts/text.sqlite3");
    let kept = |words: &str| {
        let bytes = std::fs::read(&drafts).unwrap_or_default();
        String::from_utf8_lossy(&bytes).contains(words)
    };
    let cwd = chats.bot(zebra)?.cwd;
    for (chat, words) in threads {
        let visit = Visit::recorded(zebra, cwd.clone(), chat, "Silent".into());
        h.state_mut().request_bot(visit);
        wait(&mut h, |h| {
            let chat = h.state().conversations.get(&chat);
            chat.is_some_and(|chat| chat.title().is_some() || chat.composer_input.is_some())
        });
        let chat = h.state_mut().conversations.get_mut(&chat).unwrap();
        chat.add_to_composer(words);
        wait(&mut h, |_| kept(words));
    }
    // As after a start of Ruca, if their tabs were closed before.
    let app = h.state_mut();
    app.conversations.clear();
    app.benches.get_mut(&a).unwrap().list.clear();
    let chat = app.open_chat_draft(a.clone());
    chat.start_with_bot(zebra);
    chat.add_to_composer("words of a new chat");
    let id = zebra.to_string();
    wait(&mut h, |_| kept("words of a new chat") && kept(&id));

    ask(&mut h, "Zebra");
    wait(&mut h, |h| says(h, "This deletes its settings"));
    assert!(says(
        &h,
        "2 chats without a message are deleted, with anything you wrote there and did not send."
    ));
    pressed(&mut h, "Delete bot");
    wait(&mut h, |h| h.state().bot_list.deleting.is_none());
    assert!(chats.bot(zebra).is_err());
    wait(&mut h, |_| threads.iter().all(|(_, words)| !kept(words)));
    assert!(kept("words of a new chat"));
    let shown = |h: &Window| {
        h.state().benches[&a]
            .new_chats()
            .next()
            .unwrap()
            .draft_title()
    };
    wait(&mut h, |h| !shown(h).contains("Zebra"));
    // The agent that would get them now asks, whatever the bot was allowed.
    wait(&mut h, |_| !kept(&id) && kept(r#""permission":"ask""#));
    h.get_by_label_contains("is not available. Check the agent");
    assert!(kept("words of a new chat"));
    assert_eq!(h.state().error, None);
    Ok(())
}

#[test]
fn paused_bots_can_be_hidden_and_say_so_when_they_would_be_found() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, zebra, alpine) = setup(root.path())?;
    let chats = h.state().sessions.chats()?;
    chats.pause_bot(zebra, true)?;
    h.state_mut().bot_list.invalidate();
    wait(&mut h, |h| {
        h.state().bot_list.rows.iter().any(|row| row.bot.paused)
    });
    h.get_by_label("Zebra");
    pressed(&mut h, "Bot options");
    pressed(&mut h, "Hide paused bots");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Zebra").is_none());
    h.get_by_label("Alpine");
    assert!(!says(&h, "Paused bots are hidden."));
    let saved = serde_json::to_string(&h.state().settings.bots)?;
    let saved: crate::bots::Preferences = serde_json::from_str(&saved)?;
    assert!(saved.hide_paused);
    assert!(!serde_json::from_str::<crate::bots::Preferences>("{}")?.hide_paused);
    // It still counts where bots that need the owner are counted.
    let app = h.state();
    assert_eq!(app.bot_list.visible(&app.settings).count(), 2);

    h.state_mut().bot_list.search = Some("zeb".into());
    h.run_steps(3);
    assert!(says(&h, "1 paused match"));
    assert!(!says(&h, "No matching bots."));
    h.state_mut().bot_list.search = Some("nothing like it".into());
    h.run_steps(3);
    assert!(says(&h, "No matching bots."));
    h.state_mut().bot_list.search = None;

    chats.pause_bot(alpine, true)?;
    h.state_mut().bot_list.invalidate();
    wait(&mut h, |h| says(h, "Paused bots are hidden."));
    assert!(!says(&h, "No matching bots."));
    pressed(&mut h, "Show paused bots");
    h.get_by_label("Zebra");
    h.get_by_label("Alpine");
    assert!(!h.state().settings.bots.hide_paused);
    Ok(())
}

#[test]
fn a_hidden_memory_draft_stays_until_the_owner_finishes_editing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, zebra, _) = setup(root.path())?;
    h.state_mut()
        .bot_list
        .panel
        .memories
        .entry(zebra)
        .or_default()
        .type_draft("still working");
    ask(&mut h, "Zebra");
    wait(&mut h, |h| says(h, "Finish editing Zebra first"));
    assert!(h.state().bot_list.panel.editing(zebra));
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert!(h.state().sessions.chats()?.bot(zebra).is_ok());
    assert!(h.state().bot_list.panel.editing(zebra));
    Ok(())
}
