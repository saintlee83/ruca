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

#[test]
fn edits_reserve_an_exact_revision_across_old_and_new_clients()
-> Result<(), Box<dyn std::error::Error>> {
    use ruca_sessions::chat::queued::{EditAction::*, is_edit_held};
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let store = Store::at(&profile)?;
    let chats = store.chats()?;
    let old = store.chats()?;
    let chat = chats.create(root.path(), Provider::Codex)?;
    let second_chat = chats.create(root.path(), Provider::Codex)?;
    let first = chats.queue_add(chat, "A".into())?;
    let second = chats.queue_add(chat, "B".into())?;
    let editor = Uuid::new_v4();
    let other = Uuid::new_v4();
    let legacy = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let version = || legacy.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0));
    let previous = version()?;
    assert!(old.queue_holds(chat)?.is_empty());
    assert!(
        chats
            .queue_hold(chat, first.id, 1, Uuid::nil(), Acquire)
            .is_err()
    );
    assert!(
        chats
            .queue_hold(second_chat, first.id, 1, editor, Acquire)
            .is_err()
    );
    assert!(
        chats
            .queue_hold(chat, first.id, 2, editor, Acquire)
            .is_err()
    );
    let hold = chats
        .queue_hold(chat, first.id, 1, editor, Acquire)?
        .unwrap();
    assert_eq!(hold.id, first.id);
    assert!(
        store
            .chats()?
            .queue_hold(chat, first.id, 1, editor, Renew)?
            .unwrap()
            .expires_ms
            >= hold.expires_ms
    );
    let all = old.queue_holds(chat)?;
    assert_eq!(all.len(), 1);
    assert!(!serde_json::to_string(&all)?.contains(&editor.to_string()));
    for action in [Acquire, Renew, Release] {
        assert!(old.queue_hold(chat, first.id, 1, other, action).is_err());
    }
    assert!(!is_edit_held(&io::ErrorKind::WouldBlock.into()));
    assert!(is_edit_held(
        &old.queue_edit(chat, first.id, 1, None).unwrap_err()
    ));
    assert!(is_edit_held(
        &old.queue_edit(chat, first.id, 1, Some("wrong".into()))
            .unwrap_err()
    ));
    assert!(is_edit_held(
        &old.queue_move(chat, second.id, 1, Some(first.id))
            .unwrap_err()
    ));
    assert!(is_edit_held(
        &old.queue_send(chat, first.id, 1, &std::env::current_exe()?)
            .unwrap_err()
    ));
    // Simulate a process which already read the old queue and is at SQL admission.
    let insert = || {
        legacy.execute("INSERT INTO turns(chat,session,prompt,state,created) SELECT chat,id,prompt,'queued',1 FROM chat_prompts WHERE id=?1",[first.id.to_string()])
    };
    assert_eq!(insert()?, 0);
    assert_eq!(
        old.queue_list(chat)?
            .iter()
            .map(|x| (x.id, x.revision))
            .collect::<Vec<_>>(),
        [(first.id, 1), (second.id, 1)]
    );
    assert!(
        old.queue_edit_held(chat, first.id, 1, other, Some("wrong".into()))
            .is_err()
    );
    assert!(
        old.queue_edit_held(chat, first.id, 1, editor, Some(" ".into()))
            .is_err()
    );
    assert_eq!(chats.queue_holds(chat)?.len(), 1);
    old.queue_edit_held(chat, first.id, 1, editor, Some("reserved".into()))?;
    assert_eq!(chats.queue_list(chat)?[0].prompt, "reserved");
    assert!(chats.queue_holds(chat)?.is_empty());
    assert!(chats.queue_hold(chat, first.id, 2, editor, Renew).is_err());
    old.queue_hold(chat, first.id, 2, other, Acquire)?;
    legacy.execute("UPDATE chat_edit_holds SET expires=0", [])?;
    assert!(chats.queue_holds(chat)?.is_empty());
    assert!(old.queue_hold(chat, first.id, 2, other, Renew).is_err());
    assert!(old.queue_edit_held(chat, first.id, 2, other, None).is_err());
    chats.queue_hold(chat, first.id, 2, editor, Acquire)?;
    assert!(
        chats
            .queue_hold(chat, first.id, 2, editor, Release)?
            .is_none()
    );
    assert_eq!(insert()?, 1);
    assert_eq!(chats.queue_list(chat)?[0].id, second.id);
    assert_eq!(version()?, previous);
    Ok(())
}

#[test]
fn only_one_of_two_simultaneous_editors_can_claim_the_same_queue_item() -> io::Result<()> {
    use ruca_sessions::chat::queued::EditAction;
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let chats = Store::at(&profile)?.chats()?;
    let chat = chats.create(root.path(), Provider::Codex)?;
    let item = chats.queue_add(chat, "same".into())?;
    let gate = std::sync::Barrier::new(2);
    let editors = std::thread::scope(|s| {
        let handles = (0..2)
            .map(|_| {
                s.spawn(|| {
                    let c = Store::at(&profile).unwrap().chats().unwrap();
                    let id = Uuid::new_v4();
                    gate.wait();
                    c.queue_hold(chat, item.id, 1, id, EditAction::Acquire)
                        .ok()
                        .map(|_| id)
                })
            })
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .filter_map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(editors.len(), 1);
    chats.queue_edit_held(chat, item.id, 1, editors[0], None)?;
    assert!(chats.queue_list(chat)?.is_empty());
    assert!(chats.queue_holds(chat)?.is_empty());
    Ok(())
}
