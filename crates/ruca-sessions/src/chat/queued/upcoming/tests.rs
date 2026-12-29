use super::*;
use crate::{Store, chat::Provider};

const SINCE: u64 = 1_000;

#[test]
fn a_turn_that_did_not_end_well_holds_the_queue_and_says_why() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let chat = chats.create(root.path(), Provider::Codex)?;
    let set = |sql: &str| chats.db.execute_batch(sql).unwrap();
    assert_eq!(chats.queue_upcoming(chat, SINCE)?, Upcoming::default());
    let old = chats.queue_add(chat, "old".into())?.id;
    let late = chats.queue_add(chat, "late".into())?.id;
    set(&format!(
        "UPDATE chat_prompts SET created=iif(id='{old}',1600,1800)"
    ));
    let is = |next: Option<Uuid>, held: Option<&str>, when: &str| {
        let upcoming = chats.queue_upcoming(chat, SINCE).unwrap();
        assert_eq!(upcoming.next.map(|next| next.id), next, "{when}");
        assert_eq!(upcoming.held, held, "{when}");
    };
    is(Some(old), None, "a chat never used");

    let session = Uuid::new_v4();
    set(&format!(
        "INSERT INTO turns(chat,session,prompt,state,created,finished)
         VALUES('{chat}','{session}','work','running',1500,NULL)"
    ));
    is(None, None, "it runs");
    let end = |state: &str, error: &str| {
        set(&format!(
            "UPDATE turns SET state='{state}',error='{error}',finished=2000"
        ))
    };
    end("completed", "");
    is(Some(old), None, "completed");
    end("failed", "no");
    is(None, Some(FAILED), "failed");
    set(&format!(
        "CREATE TABLE chat_usage_limits(session TEXT); INSERT INTO chat_usage_limits VALUES('{session}')"
    ));
    is(None, Some(LIMITED), "usage limit");
    set(&format!(
        "DELETE FROM chat_usage_limits; CREATE TABLE chat_signed_out(session TEXT);
         INSERT INTO chat_signed_out VALUES('{session}')"
    ));
    is(None, Some(SIGNED_OUT), "signed out");
    end("interrupted", WORKER_DIED);
    is(None, Some(DIED), "killed");
    end("interrupted", "Session stopped by owner");
    is(None, Some(STOPPED), "stopped by something else");

    // Only what was queued before the user's stop waits, also if the turn completed by then.
    stop_asked(&chats.db, session)?;
    set("UPDATE chat_stops SET asked=1700");
    is(Some(late), Some(STOPPED), "stopped");
    end("completed", "");
    is(Some(late), Some(STOPPED), "stopped too late");
    // Another order does not make the message from after the stop an older one.
    chats.queue_move(chat, late, 1, Some(old))?;
    is(Some(late), None, "moved to the front");
    chats.queue_move(chat, late, 2, None)?;
    is(Some(late), Some(STOPPED), "moved back");
    set(&format!(
        "UPDATE turns SET state='interrupted';
         CREATE TABLE chat_send_now(session TEXT, asked INTEGER);
         INSERT INTO chat_send_now VALUES('{session}',1650)"
    ));
    is(Some(late), Some(STOPPED), "a stop after Send now");
    set("UPDATE chat_send_now SET asked=1750");
    is(Some(old), None, "Send now after a stop");

    // The next turn, whoever sent it, has the queue go on.
    set(&format!(
        "INSERT INTO turns(chat,session,prompt,state,created,finished)
         VALUES('{chat}','{}','more','completed',2100,2200)",
        Uuid::new_v4()
    ));
    is(Some(old), None, "another turn");
    Ok(())
}

#[test]
fn messages_from_before_a_restart_wait_and_newer_ones_go() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let chat = chats.create(root.path(), Provider::Codex)?;
    let set = |sql: &str| chats.db.execute_batch(sql).unwrap();
    let old = chats.queue_add(chat, "old".into())?.id;
    set("UPDATE chat_prompts SET created=600");
    let is = |next: Option<Uuid>, held: Option<&str>, when: &str| {
        let upcoming = chats.queue_upcoming(chat, SINCE).unwrap();
        assert_eq!(upcoming.next.map(|next| next.id), next, "{when}");
        assert_eq!(upcoming.held, held, "{when}");
    };
    is(None, Some(RESTARTED), "never used");
    set(&format!(
        "INSERT INTO turns(chat,session,prompt,state,created,finished)
         VALUES('{chat}','{}','work','completed',500,700)",
        Uuid::new_v4()
    ));
    is(None, Some(RESTARTED), "ended before");
    set("UPDATE turns SET finished=2000");
    is(None, Some(RESTARTED), "ended since");
    let new = chats.queue_add(chat, "new".into())?.id;
    is(Some(new), Some(RESTARTED), "queued since");
    set("UPDATE turns SET state='failed'");
    is(None, Some(FAILED), "failed since");
    set("UPDATE turns SET state='completed',created=1500");
    is(Some(old), None, "used since");
    Ok(())
}
