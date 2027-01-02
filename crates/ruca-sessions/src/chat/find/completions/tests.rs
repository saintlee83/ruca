use super::*;
use crate::Store;

fn add(chats: &Chats, chat: Uuid, state: &str, finished: Option<u64>) -> io::Result<u64> {
    chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,prompt,answer,error,created,state,finished)
         VALUES(?,?,'private prompt','private answer','private error',1,?,?)",
            params![
                chat.to_string(),
                Uuid::new_v4().to_string(),
                state,
                finished
            ],
        )
        .map_err(db_err)?;
    Ok(chats.db.last_insert_rowid() as u64)
}

#[test]
fn completions_follow_workers_across_polls_without_replaying_the_baseline() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let chats = Store::at(&tmp.path().join("profile"))?.chats()?;
    let id = chats.create(tmp.path(), Provider::Codex)?;
    let other = chats.create(tmp.path(), Provider::Claude)?;
    let target = Target::capture(&chats, id)?;
    let mut cursor = Cursor::default();
    let poll = |c: &mut Cursor| c.poll(&chats, &[&target]);
    add(&chats, id, "completed", Some(1000))?;
    let running = add(&chats, id, "running", None)?;
    assert!(poll(&mut cursor)?.is_empty());
    assert!(poll(&mut cursor)?.is_empty());
    let failed = add(&chats, id, "failed", Some(1000))?;
    add(&chats, other, "completed", Some(1000))?;
    let done = add(&chats, id, "completed", Some(1000))?;
    add(&chats, id, "interrupted", Some(1000))?;
    add(&chats, id, "failed", None)?;
    let rows = poll(&mut cursor)?;
    assert_eq!(rows.len(), 2);
    assert_eq!((rows[0].number, rows[0].outcome), (failed, "failure"));
    assert_eq!((rows[1].number, rows[1].outcome), (done, "success"));
    for row in &rows {
        row.validate(&chats, &target)?;
    }
    // A worker can commit its earlier timestamp after a newer turn was read.
    chats
        .db
        .execute(
            "UPDATE turns SET state='interrupted',finished=999,error=? WHERE number=?",
            params![OWNER_STOPPED, running],
        )
        .map_err(db_err)?;
    let rows = poll(&mut cursor)?;
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].number, rows[0].outcome), (running, "cancellation"));
    assert!(poll(&mut cursor)?.is_empty());
    assert!(poll(&mut Cursor::default())?.is_empty());
    chats
        .db
        .execute(
            "UPDATE turns SET session=? WHERE number=?",
            params![Uuid::new_v4().to_string(), running],
        )
        .map_err(db_err)?;
    assert!(rows[0].validate(&chats, &target).is_err());
    Ok(())
}

#[test]
fn completions_reject_replaced_workers_and_unreviewed_targets() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let chats = Store::at(&tmp.path().join("profile"))?.chats()?;
    let id = chats.create(tmp.path(), Provider::Codex)?;
    let target = Target::capture(&chats, id)?;
    let mut cursor = Cursor::default();
    let pending = add(&chats, id, "queued", None)?;
    assert!(cursor.poll(&chats, &[&target])?.is_empty());
    chats
        .db
        .execute(
            "UPDATE turns SET session=?, state='completed', finished=12 WHERE number=?",
            params![Uuid::new_v4().to_string(), pending],
        )
        .map_err(db_err)?;
    assert_eq!(
        cursor.poll(&chats, &[&target]).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    let mut fresh = Cursor::default();
    fresh.poll(&chats, &[&target])?;
    chats
        .db
        .execute(
            "INSERT INTO scheduled_work VALUES('schedule',1,?)",
            [id.to_string()],
        )
        .map_err(db_err)?;
    assert_eq!(
        fresh.poll(&chats, &[&target]).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    Ok(())
}

#[test]
fn a_burst_beyond_the_feed_limit_is_not_reported_as_a_partial_success() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let chats = Store::at(&tmp.path().join("profile"))?.chats()?;
    let id = chats.create(tmp.path(), Provider::Codex)?;
    let target = Target::capture(&chats, id)?;
    let mut cursor = Cursor::default();
    cursor.poll(&chats, &[&target])?;
    let tx = chats.db.unchecked_transaction().map_err(db_err)?;
    for _ in 0..=MAX_BATCH {
        add(&chats, id, "completed", Some(42))?;
    }
    tx.commit().map_err(db_err)?;
    assert_eq!(
        cursor.poll(&chats, &[&target]).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert!(Cursor::default().poll(&chats, &[&target])?.is_empty());
    Ok(())
}

#[test]
fn deleting_an_import_can_reuse_numbers_without_hiding_a_new_completion() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let chats = Store::at(&tmp.path().join("profile"))?.chats()?;
    let id = chats.create(tmp.path(), Provider::Codex)?;
    let second = chats.create(tmp.path(), Provider::Claude)?;
    let imported = Uuid::new_v4();
    let a = Target::capture(&chats, id)?;
    let b = Target::capture(&chats, second)?;
    let mut cursor = Cursor::default();
    add(&chats, id, "completed", Some(1000))?;
    let reused = add(&chats, imported, "imported", Some(1000))?;
    add(&chats, imported, "imported", Some(1000))?;
    assert!(cursor.poll(&chats, &[&a, &b])?.is_empty());
    chats
        .db
        .execute(
            "DELETE FROM turns WHERE chat=? AND state='imported'",
            [imported.to_string()],
        )
        .map_err(db_err)?;
    assert_eq!(add(&chats, id, "completed", Some(1000))?, reused);
    add(&chats, second, "failed", Some(1000))?;
    let events = cursor.poll(&chats, &[&a, &b])?;
    assert_eq!(events.len(), 2);
    assert_eq!((events[0].chat, events[0].number), (id, reused));
    assert_eq!(events[1].chat, second);
    assert!(cursor.poll(&chats, &[&a, &b])?.is_empty());
    Ok(())
}

#[test]
fn undo_does_not_announce_a_turn_hidden_at_subscription() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let chats = Store::at(&tmp.path().join("profile"))?.chats()?;
    let id = chats.create(tmp.path(), Provider::Codex)?;
    let target = Target::capture(&chats, id)?;
    let away = Uuid::new_v4();
    add(&chats, id, "completed", Some(10))?;
    add(&chats, away, "completed", Some(20))?;
    chats
        .db
        .execute(
            "INSERT INTO chat_rewind_undos(of_chat,away,at) VALUES(?,?,1)",
            params![id.to_string(), away.to_string()],
        )
        .map_err(db_err)?;
    let mut cursor = Cursor::default();
    assert!(cursor.poll(&chats, &[&target])?.is_empty());
    chats
        .db
        .execute(
            "UPDATE turns SET chat=? WHERE chat=?",
            params![id.to_string(), away.to_string()],
        )
        .map_err(db_err)?;
    chats
        .db
        .execute(
            "DELETE FROM chat_rewind_undos WHERE of_chat=?",
            [id.to_string()],
        )
        .map_err(db_err)?;
    let new = add(&chats, id, "completed", Some(30))?;
    let events = cursor.poll(&chats, &[&target])?;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].number, new);
    Ok(())
}
