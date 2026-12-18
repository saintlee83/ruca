use ruca_sessions::{Store, Uuid, chat::Provider};
use std::io;
#[test]
fn moves_invalidate_old_head_and_admission_retries_never_resurrect_deleted_prompts()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let chats = store.chats()?;
    let chat = chats.create(root.path(), Provider::Codex)?;
    let other = chats.create(root.path(), Provider::Codex)?;
    let first = chats.queue_add(chat, "first".into())?;
    let second = chats.queue_add(chat, "second".into())?;
    let request = Uuid::new_v4();
    let third = chats.queue_once(chat, request, "third".into(), &[])?;
    let foreign = chats.queue_add(other, "foreign".into())?;
    assert!(chats.queue_move(chat, third, 1, Some(foreign.id)).is_err());
    assert_eq!(chats.queue_move(chat, third, 1, Some(first.id))?, 2);
    assert!(chats.queue_edit(chat, first.id, 1, None).is_err());
    assert!(chats.queue_move(chat, third, 1, None).is_err());
    assert_eq!(chats.queue_move(chat, third, 2, Some(first.id))?, 2);
    let queue = chats.queue_list(chat)?;
    assert_eq!(
        queue.iter().map(|q| q.id).collect::<Vec<_>>(),
        [third, first.id, second.id]
    );
    assert_eq!(chats.queue_move(chat, third, 2, None)?, 3);
    assert_eq!(chats.queue_list(chat)?[0].id, first.id);
    chats.queue_edit(chat, third, 3, None)?;
    let reopened = store.chats()?;
    assert_eq!(
        reopened.queue_once(chat, request, "third".into(), &[])?,
        third
    );
    assert!(
        reopened
            .queue_once(chat, request, "other".into(), &[])
            .is_err()
    );
    assert_eq!(reopened.queue_list(chat)?.len(), 2);
    Ok(())
}

#[test]
fn concurrent_retries_share_one_receipt() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let chats = Store::at(&profile)?.chats()?;
    let chat = chats.create(root.path(), Provider::Codex)?;
    let request = Uuid::new_v4();
    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    let db = Store::at(&profile)?.chats()?;
                    barrier.wait();
                    db.queue_once(chat, request, "동시 요청".into(), &[])
                })
            })
            .collect();
        let ids = handles
            .into_iter()
            .map(|h| h.join().unwrap().unwrap())
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(ids.len(), 1);
    });
    assert_eq!(chats.queue_list(chat)?.len(), 1);
    Ok(())
}
