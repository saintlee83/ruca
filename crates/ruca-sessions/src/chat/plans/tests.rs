use super::*;
use crate::{Store, chat::queued::BatchItem};

#[test]
fn a_queued_message_keeps_the_mode_it_was_written_in() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::at(&temp.path().join("profile"))?;
    let desk = store.chats()?.attended();
    let chat = desk.create(temp.path(), Provider::Claude)?;
    assert_eq!(desk.plan_mode(chat)?, Some(false));
    desk.set_plan_mode(chat, true)?;
    desk.set_plan_mode(chat, true)?;
    // Another window, or Ruca after a restart.
    assert_eq!(store.chats()?.plan_mode(chat)?, Some(true));
    desk.queue_add(chat, "plan it".into())?;
    // A phone or an automation writes with nobody there to approve a plan.
    store.chats()?.queue_add(chat, "from afar".into())?;
    desk.set_plan_mode(chat, false)?;
    let plain = desk.queue_add(chat, "do it".into())?;
    let queue = desk.queue_list(chat)?;
    assert_eq!(
        queue.iter().map(|q| q.plan).collect::<Vec<_>>(),
        [true, false, false]
    );
    assert!(!plain.plan);
    // Sent together, one approval would cover messages that never asked for a plan.
    let review = desk.queue_review(chat)?;
    let items: Vec<_> = review
        .queue
        .iter()
        .map(|row| BatchItem {
            id: row.id,
            revision: row.revision,
        })
        .collect();
    let worker = std::path::Path::new("missing");
    let sent = desk.queue_send_all(chat, &review.batch_version, &items, Uuid::new_v4(), worker);
    assert!(sent.unwrap_err().to_string().contains("one at a time"));
    // Moved and edited, it is the same message.
    desk.queue_move(chat, queue[0].id, queue[0].revision, None)?;
    let last = desk.queue_list(chat)?.pop().unwrap();
    desk.queue_edit(chat, last.id, last.revision, Some("plan that".into()))?;
    let last = desk.queue_list(chat)?.pop().unwrap();
    assert!(last.plan && last.prompt == "plan that");
    Ok(())
}

#[test]
fn only_the_users_own_claude_chats_have_plan_mode() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let chats = Store::at(&temp.path().join("profile"))?.chats()?.attended();
    for provider in [Provider::Codex, Provider::Gemini, Provider::Copilot] {
        let chat = chats.create(temp.path(), provider)?;
        assert_eq!(chats.plan_mode(chat)?, None);
        assert!(chats.set_plan_mode(chat, true).is_err());
    }
    let task = chats.create(temp.path(), Provider::Claude)?;
    chats
        .db
        .execute(
            "INSERT INTO bot_work(chat,bot,title,created) VALUES(?,'b','t',1)",
            [task.to_string()],
        )
        .map_err(db_err)?;
    assert_eq!(chats.plan_mode(task)?, None);
    assert!(chats.set_plan_mode(task, true).is_err());
    Ok(())
}
