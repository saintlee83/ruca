use ruca_sessions::{
    Store, Uuid,
    chat::{
        Provider,
        queued::{EditAction, is_delivery_paused, is_edit_held},
    },
};
use rusqlite::{Connection, params};
use std::{io, path::Path};

#[test]
fn pause_fences_old_clients_without_locking_edits_manual_messages_or_other_chats()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("profile");
    let store = Store::at(&home)?;
    let chats = store.chats()?;
    let old = store.chats()?;
    let first = chats.create(root.path(), Provider::Codex)?;
    let second = chats.create(root.path(), Provider::Codex)?;
    let a = old.queue_add(first, "A".into())?;
    let b = old.queue_add(first, "B".into())?;
    let c = chats.queue_add(second, "C".into())?;
    let legacy = Connection::open(home.join("sessions/chats.sqlite3"))?;
    let version = || legacy.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0));
    let prior_version = version()?;
    let original = chats.queue_review(first)?.delivery;
    assert!(!original.paused && original.pending == 2);
    assert!(
        chats
            .set_queue_paused(second, true, &original.version)
            .is_err()
    );
    let pause = chats.set_queue_paused(first, true, &original.version)?;
    assert!(pause.changed && pause.delivery.paused && !pause.resumed);
    assert!(
        old.set_queue_paused(first, true, &original.version)?
            .replayed
    );
    assert!(store.chats()?.queue_delivery_paused(first)?);
    assert!(!old.queue_delivery_paused(second)?);
    let wait = old
        .queue_send(first, a.id, 1, Path::new("unused"))
        .unwrap_err();
    assert!(is_delivery_paused(&wait) && !is_edit_held(&wait));
    assert!(!is_delivery_paused(&io::ErrorKind::WouldBlock.into()));
    // This connection read the rows before the pause. Execution of
    // the old admission statement still runs the current SQLite trigger.
    let admit = |id: Uuid| {
        legacy.execute(
            "INSERT INTO turns(chat,session,prompt,state,created)
        SELECT chat,id,prompt,'queued',1 FROM chat_prompts WHERE id=?1",
            [id.to_string()],
        )
    };
    assert_eq!(admit(a.id)?, 0);
    assert_eq!(admit(c.id)?, 1);
    assert_eq!(legacy.execute(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'manual','completed',2)",
        params![first.to_string(),Uuid::new_v4().to_string()])?,1);
    let edited = old.queue_add(first, "during pause".into())?;
    assert!(
        chats
            .set_queue_paused(first, false, &pause.delivery.version)
            .is_err()
    );
    let reviewed = chats.queue_review(first)?.delivery;
    old.queue_edit(first, edited.id, 1, Some("changed".into()))?;
    assert!(
        chats
            .set_queue_paused(first, false, &reviewed.version)
            .is_err()
    );
    let reviewed = chats.queue_review(first)?.delivery;
    old.queue_move(first, b.id, 1, Some(a.id))?;
    assert!(
        chats
            .set_queue_paused(first, false, &reviewed.version)
            .is_err()
    );
    let editor = Uuid::new_v4();
    old.queue_hold(first, b.id, 2, editor, EditAction::Acquire)?;
    let reviewed = chats.queue_review(first)?;
    assert_eq!(reviewed.queue[0].id, b.id);
    assert_eq!(reviewed.holds.len(), 1);
    assert!(!serde_json::to_string(&reviewed)?.contains(&editor.to_string()));
    let resumed = old.set_queue_paused(first, false, &reviewed.delivery.version)?;
    assert!(resumed.resumed && !resumed.delivery.paused);
    assert_eq!(admit(b.id)?, 0);
    assert!(is_edit_held(
        &chats
            .queue_send(first, b.id, 2, Path::new("unused"))
            .unwrap_err()
    ));
    let replay = chats.set_queue_paused(first, false, &reviewed.delivery.version)?;
    assert!(replay.replayed && !replay.changed && !replay.resumed);
    let new_pause = old.set_queue_paused(first, true, &resumed.delivery.version)?;
    assert!(
        chats
            .set_queue_paused(first, false, &reviewed.delivery.version)
            .is_err()
    );
    assert!(chats.queue_delivery_paused(first)?);
    old.queue_hold(first, b.id, 2, editor, EditAction::Release)?;
    assert_eq!(admit(b.id)?, 0);
    chats.set_queue_paused(first, false, &new_pause.delivery.version)?;
    assert_eq!(admit(b.id)?, 1);
    assert_eq!(old.queue_review(first)?.delivery.pending, 2);
    assert_eq!(version()?, prior_version);
    Ok(())
}

#[test]
fn simultaneous_resume_has_one_state_change_and_three_replays() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("profile");
    let chats = Store::at(&home)?.chats()?;
    let id = chats.create(root.path(), Provider::Codex)?;
    let delivery = chats.queue_review(id)?.delivery;
    let key = chats
        .set_queue_paused(id, true, &delivery.version)?
        .delivery
        .version;
    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        let workers = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    let db = Store::at(&home)?.chats()?;
                    barrier.wait();
                    db.set_queue_paused(id, false, &key)
                })
            })
            .collect::<Vec<_>>();
        let rows = workers
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect::<io::Result<Vec<_>>>()?;
        assert_eq!(rows.iter().filter(|r| r.resumed && r.changed).count(), 1);
        assert_eq!(rows.iter().filter(|r| r.replayed).count(), 3);
        assert!(
            rows.iter()
                .all(|r| r.delivery.version == rows[0].delivery.version && !r.delivery.paused)
        );
        Ok(())
    })
}
