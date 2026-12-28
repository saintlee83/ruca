use super::*;
use crate::{
    Store,
    chat::{asks::Answer, queued::EditAction},
};

struct Profile {
    _root: tempfile::TempDir,
    store: Store,
    chat: Uuid,
    session: Uuid,
}

/// A chat whose turn runs and takes messages.
fn running(plan: bool) -> io::Result<Profile> {
    let root = tempfile::tempdir()?;
    let store = Store::at(root.path())?;
    let chats = store.chats()?;
    let chat = chats.create(root.path(), Provider::Claude)?;
    let session = Uuid::new_v4();
    chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,'go','한글 ok','running',?)",
            params![chat.to_string(), session.to_string(), crate::now()],
        )
        .map_err(db_err)?;
    chats.open_steers(session, plan)?;
    Ok(Profile {
        _root: root,
        store,
        chat,
        session,
    })
}

impl Profile {
    fn chats(&self) -> Chats {
        self.store.chats().unwrap().attended()
    }

    fn end(&self) {
        self.chats()
            .db
            .execute("UPDATE turns SET state='completed'", [])
            .unwrap();
    }

    fn queue(&self) -> Vec<(String, u32)> {
        let queue = self.chats().queue_list(self.chat).unwrap();
        queue.into_iter().map(|q| (q.prompt, q.revision)).collect()
    }
}

#[test]
fn of_two_clicks_or_windows_one_steers() -> io::Result<()> {
    let f = running(false)?;
    let (one, two) = (f.chats(), f.chats());
    let message = one.queue_add(f.chat, "a".into())?;
    assert!(one.steer(f.chat, message.id, 1, f.session)?);
    assert!(!one.steer(f.chat, message.id, 1, f.session)?);
    assert!(!two.steer(f.chat, message.id, 1, f.session)?);
    assert_eq!(two.steers(f.chat)?.len(), 1);
    assert!(two.take_steer(f.session)?.is_some());
    assert!(one.take_steer(f.session)?.is_none());
    Ok(())
}

#[test]
fn a_message_that_cannot_go_in_stays_queued() -> io::Result<()> {
    let f = running(false)?;
    let chats = f.chats();
    let command = chats.queue_add(f.chat, "/context".into())?;
    assert!(chats.steer(f.chat, command.id, 1, f.session).is_err());
    let held = chats.queue_add(f.chat, "held".into())?;
    let editor = Uuid::new_v4();
    chats.queue_hold(f.chat, held.id, 1, editor, EditAction::Acquire)?;
    assert!(crate::chat::queued::is_edit_held(
        &chats.steer(f.chat, held.id, 1, f.session).unwrap_err()
    ));
    chats.set_plan_mode(f.chat, true)?;
    let planned = chats.queue_add(f.chat, "planned".into())?;
    assert!(chats.steer(f.chat, planned.id, 1, f.session).is_err());
    chats.open_steers(f.session, true)?;
    // Another turn runs by now, or this one has ended.
    assert!(!chats.steer(f.chat, planned.id, 1, Uuid::new_v4())?);
    chats.close_steers(f.session)?;
    assert!(!chats.steer(f.chat, planned.id, 1, f.session)?);
    chats.open_steers(f.session, true)?;
    // Another window has just held back what is queued.
    let hold = |paused| -> io::Result<()> {
        let seen = chats.queue_review(f.chat)?.delivery.version;
        chats.set_queue_paused(f.chat, paused, &seen).map(drop)
    };
    hold(true)?;
    assert!(!chats.steer(f.chat, planned.id, 1, f.session)?);
    hold(false)?;
    assert!(chats.steerable(f.chat)?.is_some());
    f.end();
    assert!(!chats.steer(f.chat, planned.id, 1, f.session)?);
    chats.open_steers(f.session, true)?;
    assert!(chats.steerable(f.chat)?.is_none());
    assert_eq!(f.queue().len(), 3);
    assert!(chats.steers(f.chat)?.is_empty());
    Ok(())
}

#[test]
fn the_end_of_the_turn_queues_what_was_not_written_and_shows_what_was() -> io::Result<()> {
    let f = running(true)?;
    let chats = f.chats();
    chats.set_plan_mode(f.chat, true)?;
    let first = chats.queue_add(f.chat, "first".into())?;
    let written = chats.queue_add(f.chat, "written".into())?;
    chats.queue_add(f.chat, "stayed".into())?;
    let image = Uuid::new_v4().to_string();
    for message in [&written, &first] {
        chats
            .db
            .execute(
                "UPDATE chat_prompts SET image_ids=json_array(?) WHERE id=?",
                [&image, &message.id.to_string()],
            )
            .map_err(db_err)?;
        assert!(chats.steer(f.chat, message.id, 1, f.session)?);
    }
    assert_eq!(chats.take_steer(f.session)?.unwrap().id, written.id);
    f.end();
    // In its old place, with its images and in Plan mode; an old view of it does nothing.
    assert_eq!(f.queue(), [("first".into(), 2), ("stayed".into(), 1)]);
    let back = &chats.queue_list(f.chat)?[0];
    assert!(back.plan && back.image_attachments[0].to_string() == image);
    let steps = chats.history(f.chat, None, 1)?.pop().unwrap().steps;
    assert_eq!(steps.len(), 1);
    assert_eq!((&*steps[0].target, steps[0].failed), ("written", true));
    let steer = steps[0].steer.as_ref().unwrap();
    assert_eq!((steer.after, steer.images.len()), ("한글 ok".len(), 1));
    assert!(chats.steers(f.chat)?.is_empty());
    Ok(())
}

#[test]
fn an_unread_message_comes_back_before_one_queued_after_it() -> io::Result<()> {
    let f = running(false)?;
    let chats = f.chats();
    let first = chats.queue_add(f.chat, "first".into())?;
    // Both in one moment, or the clock was set back between them.
    let ahead = "UPDATE chat_prompts SET created=created+60000";
    chats.db.execute(ahead, []).map_err(db_err)?;
    assert!(chats.steer(f.chat, first.id, 1, f.session)?);
    chats.queue_add(f.chat, "later".into())?;
    f.end();
    assert_eq!(f.queue(), [("first".into(), 2), ("later".into(), 1)]);
    Ok(())
}

#[test]
fn an_unread_message_keeps_its_place_when_the_others_change_theirs() -> io::Result<()> {
    let f = running(false)?;
    let chats = f.chats();
    let add = |text: &str| chats.queue_add(f.chat, text.into()).unwrap();
    let (first, unread) = (add("first"), add("unread"));
    assert!(chats.steer(f.chat, unread.id, 1, f.session)?);
    let (second, third) = (add("second"), add("third"));
    assert_eq!(chats.queue_move(f.chat, first.id, 1, Some(second.id))?, 1);
    assert_eq!(chats.queue_move(f.chat, first.id, 1, None)?, 2);
    assert_eq!(chats.queue_move(f.chat, third.id, 2, Some(second.id))?, 3);
    // It was written after the user stopped the turn, so it goes in any order.
    let written: u64 = chats
        .db
        .query_row(
            "SELECT written FROM chat_prompt_times WHERE id=?",
            [unread.id.to_string()],
            |row| row.get(0),
        )
        .map_err(db_err)?;
    super::super::upcoming::stop_asked(&chats.db, f.session)?;
    chats
        .db
        .execute("UPDATE chat_stops SET asked=?", [written - 1])
        .map_err(db_err)?;
    f.end();
    let queue: Vec<_> = f.queue().into_iter().map(|row| row.0).collect();
    assert_eq!(queue, ["unread", "third", "second", "first"]);
    let next = chats.queue_upcoming(f.chat, 1)?.next.unwrap();
    assert_eq!(next.id, unread.id);
    Ok(())
}

#[test]
fn a_read_message_is_kept_past_the_step_limit_and_found() -> io::Result<()> {
    let f = running(false)?;
    let chats = f.chats();
    // The index is there before the message is.
    assert!(chats.search("zebra", None, None, None, 5)?.hits.is_empty());
    let message = chats.queue_add(f.chat, "paint the zebra \"steer\"".into())?;
    chats.steer(f.chat, message.id, 1, f.session)?;
    chats.take_steer(f.session)?;
    let mut steps = vec![Step::default(); crate::chat::steps::LIMIT];
    let id = message.id.to_string();
    let event = |state: &str| json!({"command_uuid":id,"state":state});
    chats.steer_reported(f.session, &event("queued"), &mut steps, 3)?;
    assert_eq!(chats.steers(f.chat)?.len(), 1);
    chats.steer_reported(f.session, &event("started"), &mut steps, 3)?;
    // Reported again, or for a message of another turn, it says nothing new.
    chats.steer_reported(f.session, &event("started"), &mut steps, 3)?;
    f.end();
    let kept = chats.history(f.chat, None, 1)?.pop().unwrap().steps;
    assert_eq!(kept, steps);
    assert_eq!(kept.iter().filter(|step| step.steer.is_some()).count(), 1);
    assert!(f.queue().is_empty());
    assert_eq!(chats.search("zebra", None, None, None, 5)?.hits.len(), 1);
    chats.clear_search_index()?;
    assert_eq!(chats.search("zebra", None, None, None, 5)?.hits.len(), 1);
    let mut said = vec![];
    chats.visit_messages(f.chat, |_, _, steers, _| {
        said.extend(steers.iter().map(|step| step.target.clone()));
        true
    })?;
    assert_eq!(said, ["paint the zebra \"steer\""]);
    let handoff = chats.handoff_snapshot(f.chat, crate::chat::vault::HandoffScope::Full)?;
    let snapshot: Value = serde_json::from_slice(&std::fs::read(handoff.snapshot)?)?;
    let messages = snapshot["turns"][0]["messages"].as_array().unwrap();
    let messages: Vec<_> = messages
        .iter()
        .map(|said| (said["role"].as_str(), said["text"].as_str()))
        .collect();
    let (user, agent) = (Some("user"), Some("assistant"));
    assert_eq!(
        messages,
        [
            (user, Some("go")),
            (agent, Some("한")),
            (user, Some(&*message.prompt)),
            (agent, Some("글 ok")),
        ]
    );
    Ok(())
}

#[test]
fn a_steered_picture_is_written_and_kept() -> io::Result<()> {
    let f = running(false)?;
    let chats = f.chats();
    let mut png = io::Cursor::new(vec![]);
    image::DynamicImage::new_rgb8(2, 2)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    let image = chats
        .attachment_start(f.chat, "a.png", png.len() as u64, None)?
        .id;
    chats.attachment_append(f.chat, image, 0, &png)?;
    chats.attachment_commit(f.chat, image)?;
    let message = chats.queue_add_with_images(f.chat, "this".into(), &[image])?;
    chats.steer(f.chat, message.id, 1, f.session)?;
    let taken = chats.take_steer(f.session)?.unwrap();
    let line: Value = serde_json::from_str(&chats.steer_line(f.chat, &taken)?)?;
    assert_eq!(line["uuid"], message.id.to_string());
    assert_eq!(line["message"]["content"][0]["type"], "image");
    assert_eq!(line["message"]["content"][1]["text"], "this");
    chats.discard_unused_attachment(f.chat, image)?;
    assert!(chats.attachment_preview(f.chat, image, 1 << 20).is_ok());
    let event = json!({"command_uuid":message.id,"state":"started"});
    chats.steer_reported(f.session, &event, &mut vec![], 0)?;
    f.end();
    chats.discard_unused_attachment(f.chat, image)?;
    assert!(chats.attachment_preview(f.chat, image, 1 << 20).is_ok());
    Ok(())
}

#[test]
fn send_now_goes_before_what_the_stopped_turn_did_not_read() -> io::Result<()> {
    let f = running(false)?;
    let chats = f.chats();
    let steer = chats.queue_add(f.chat, "steer".into())?;
    let next = chats.queue_add(f.chat, "next".into())?;
    chats.steer(f.chat, steer.id, 1, f.session)?;
    // Not started yet, so there is no worker to stop.
    chats
        .db
        .execute("UPDATE turns SET state='queued'", [])
        .map_err(db_err)?;
    let version = chats.queue_review(f.chat)?.delivery.version;
    chats.queue_send_next(f.chat, &version, next.id, f.session)?;
    assert_eq!(f.queue(), [("next".into(), 1), ("steer".into(), 2)]);
    Ok(())
}

/// A request that Codex waits with, and what it is answered with.
fn asked(chats: &Chats, f: &Profile) -> Uuid {
    let item = Uuid::new_v4();
    let request =
        json!({"method":"item/commandExecution/requestApproval","params":{"command":"ls"}});
    chats
        .db
        .execute(
            "INSERT INTO chat_asks(item,chat,session,created,label,request,state)
             VALUES(?,?,?,1,'this command',?,'pending')",
            params![
                item.to_string(),
                f.chat.to_string(),
                f.session.to_string(),
                request.to_string()
            ],
        )
        .unwrap();
    item
}

fn no(words: &str) -> Answer {
    Answer::Deny(Some(words.into()))
}

#[test]
fn words_with_a_no_go_into_the_turn_or_before_the_queue_and_once() -> io::Result<()> {
    let f = running(false)?;
    let chats = f.chats();
    let edited = chats.queue_add(f.chat, "edited".into())?;
    chats.queue_hold(f.chat, edited.id, 1, Uuid::new_v4(), EditAction::Acquire)?;
    let hold = chats.queue_review(f.chat)?.delivery.version;
    chats.set_queue_paused(f.chat, true, &hold)?;
    let item = asked(&chats, &f);
    assert!(chats.answer_ask(f.chat, item, &no("In the turn"))?);
    assert!(!chats.answer_ask(f.chat, item, &no("Again"))?);
    assert!(chats.answer_ask(f.chat, asked(&chats, &f), &no("Too"))?);
    let steers = chats.steers(f.chat)?;
    let words: Vec<_> = steers.iter().map(|steer| &*steer.prompt).collect();
    assert_eq!(words, ["In the turn", "Too"]);
    let row = chats.asks(f.chat, Some(1..=1))?.remove(0);
    assert_eq!(row.said, "You denied this command");
    // It does not read these, and takes no more. What was said first stays first.
    chats.close_steers(f.session)?;
    for words in ["First", "Second"] {
        assert!(chats.answer_ask(f.chat, asked(&chats, &f), &no(words))?);
    }
    let queue = [
        ("In the turn", 2),
        ("Too", 2),
        ("First", 1),
        ("Second", 1),
        ("edited", 1),
    ];
    let queue = queue.map(|(words, revision)| (words.to_owned(), revision));
    assert_eq!(f.queue(), queue);
    let late = asked(&chats, &f);
    f.end();
    assert!(!chats.answer_ask(f.chat, late, &no("Late"))?);
    assert_eq!(f.queue(), queue);
    Ok(())
}

#[test]
fn words_with_a_no_go_before_a_queue_that_the_user_put_in_order() -> io::Result<()> {
    let f = running(false)?;
    let chats = f.chats();
    chats.close_steers(f.session)?;
    let say = |words| chats.answer_ask(f.chat, asked(&chats, &f), &no(words));
    let first = chats.queue_add(f.chat, "first".into())?;
    assert!(say("behind")?);
    let behind = chats.queue_list(f.chat)?.remove(0).id;
    chats.queue_move(f.chat, first.id, 1, Some(behind))?;
    assert!(say("one")? && say("two")?);
    let queue = f.queue().into_iter().map(|(words, _)| words);
    assert_eq!(queue.collect::<Vec<_>>(), ["one", "two", "first", "behind"]);
    Ok(())
}

#[test]
fn a_no_whose_words_find_no_room_is_no_answer() -> io::Result<()> {
    let f = running(false)?;
    let chats = f.chats();
    chats.close_steers(f.session)?;
    let tx = immediate(&chats.db)?;
    for _ in 0..128 {
        chats.insert_queued(f.chat, "x".into(), &[])?;
    }
    tx.commit().map_err(db_err)?;
    let item = asked(&chats, &f);
    for words in ["One more", "", &"x".repeat(crate::chat::PROMPT_LIMIT + 1)] {
        assert!(chats.answer_ask(f.chat, item, &no(words)).is_err());
    }
    assert!(chats.asks(f.chat, None)?[0].waiting.is_some());
    assert_eq!(f.queue().len(), 128);
    assert!(chats.answer_ask(f.chat, item, &Answer::Deny(None))?);
    Ok(())
}

#[test]
fn words_with_a_no_go_by_themselves_before_messages_from_before_a_restart() -> io::Result<()> {
    let f = running(false)?;
    let chats = f.chats();
    chats.close_steers(f.session)?;
    chats.queue_add(f.chat, "old".into())?;
    std::thread::sleep(std::time::Duration::from_millis(5));
    let since = crate::now();
    let item = asked(&chats, &f);
    assert!(chats.answer_ask(f.chat, item, &no("New"))?);
    f.end();
    let next = chats.queue_upcoming(f.chat, since)?.next.unwrap();
    assert_eq!(next.id, item);
    assert_eq!(chats.queue_list(f.chat)?[0].id, item);
    Ok(())
}
