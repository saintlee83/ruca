use super::*;
use crate::{Store, chat::queue::Action};
use ruca_sessions::chat::Provider;
use std::io;

#[test]
fn a_chat_left_with_an_edit_or_a_refused_message_keeps_its_queue() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = Desktop::new(Store::new(root.path().join("app")))?;
    app.sessions = ruca_sessions::Store::at(&root.path().join("profile"))?;
    let chats = app.sessions.chats()?;
    let id = chats.create(root.path(), Provider::Codex)?;
    chats.queue_add(id, "next".into())?;
    let waits = |app: &Desktop| app.waiting_queues().collect::<Vec<_>>();
    let mut chat = Chat::of(id);
    chat.load(&app.sessions, root.path())?;
    app.conversations.insert(id, chat);
    assert!(waits(&app).is_empty());

    // Its hold on the message runs out while nobody looks, the text in the editor does not.
    let ctx = egui::Context::default();
    let sessions = app.sessions.clone();
    let chat = app.conversations.get_mut(&id).unwrap();
    chat.queue_action(&ctx, &sessions, Action::Edit(0))?;
    assert_eq!(waits(&app), [id]);
    let chat = app.conversations.get_mut(&id).unwrap();
    chat.queue_action(&ctx, &sessions, Action::Cancel)?;
    chat.stalled = true;
    assert_eq!(waits(&app), [id]);
    let chat = app.conversations.get_mut(&id).unwrap();
    chat.stalled = false;
    chat.hold_queue();
    assert_eq!(waits(&app), [id]);

    // The pane went on to another chat before the answer came.
    let other = chats.create(root.path(), Provider::Codex)?;
    let chat = app.conversations.get_mut(&id).unwrap();
    chat.open(other);
    assert!(waits(&app).is_empty());
    let chat = app.conversations.get_mut(&id).unwrap();
    chat.send_failed(&ctx, Some(id), "refused".into());
    assert_eq!(waits(&app), [id]);
    Ok(())
}

#[test]
fn news_of_the_chats_has_the_queues_looked_at_at_once_and_a_look_is_no_news() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = Desktop::new(Store::new(root.path().join("app")))?;
    app.sessions = ruca_sessions::Store::at(&root.path().join("profile"))?;
    let chats = app.sessions.chats()?;
    let id = chats.create(root.path(), Provider::Codex)?;
    chats.queue_add(id, "next".into())?;
    app.reader = Some(Default::default());
    app.queues.looked = Some(Instant::now());
    let ctx = egui::Context::default();
    let limit = Instant::now() + Duration::from_secs(30);
    while app.queues.looked.is_some() {
        assert!(Instant::now() < limit);
        std::thread::sleep(Duration::from_millis(5));
        let _ = ctx.run(Default::default(), |ctx| app.poll_sessions(ctx));
    }
    // Or one look would bring the next one for ever.
    let before = app.sessions.chats_stamp();
    assert!(before[0].is_some());
    let look = app.sessions.chats()?.attended();
    look.continue_queues(root.path(), 0, &[id].into(), || Ok(Default::default()))?;
    drop(look);
    assert!(app.sessions.chats_stamp() == before);
    Ok(())
}
