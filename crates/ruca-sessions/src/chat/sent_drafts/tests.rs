use super::*;
use crate::chat::queued::EditAction;

fn sent(chats: &Chats, draft: Uuid) -> bool {
    chats.draft_sent(draft).unwrap()
}

#[test]
fn a_kept_message_goes_into_the_queue_once_and_a_refused_one_stays_unsent() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let plain = store.chats()?;
    let chat = plain.create(root.path(), Provider::Claude)?;
    let (now, before) = (Uuid::new_v4(), Uuid::new_v4());
    let add = |draft: &[Uuid], text: &str| {
        let chats = store.chats()?.of_draft(draft.to_vec());
        chats.queue_add(chat, text.to_owned())
    };
    assert!(!sent(&plain, now));
    add(&[now, before], "one")?;
    assert!(sent(&plain, now) && sent(&plain, before));
    // Another window still shows it, as it is or as it was read.
    for draft in [now, before] {
        let error = add(&[draft], "one").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    }
    // It was changed there since.
    add(&[Uuid::new_v4(), before], "one and more")?;
    assert_eq!(plain.queue_list(chat)?.len(), 2);

    let empty = Uuid::new_v4();
    assert!(add(&[empty], " ").is_err());
    assert!(!sent(&plain, empty));
    for number in 2..128 {
        plain.queue_add(chat, number.to_string())?;
    }
    let late = Uuid::new_v4();
    assert!(add(&[late], "one too many").is_err());
    assert!(!sent(&plain, late));
    Ok(())
}

#[test]
fn a_kept_edit_is_saved_to_the_queue_once() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let chats = store.chats()?;
    let chat = chats.create(root.path(), Provider::Claude)?;
    let queued = chats.queue_add(chat, "one".into())?;
    let (editor, draft) = (Uuid::new_v4(), Uuid::new_v4());
    let save = |revision| {
        let chats = store.chats()?.of_draft(vec![draft]);
        chats.queue_edit_held(
            chat,
            queued.id,
            revision,
            editor,
            Some("one, better".into()),
        )
    };
    assert!(save(1).is_err());
    assert!(!sent(&chats, draft));
    chats.queue_hold(chat, queued.id, 1, editor, EditAction::Acquire)?;
    save(1)?;
    assert!(sent(&chats, draft));
    chats.queue_hold(chat, queued.id, 2, editor, EditAction::Acquire)?;
    assert!(save(2).is_err());
    assert_eq!(chats.queue_list(chat)?[0].revision, 2);
    Ok(())
}

#[test]
fn what_was_sent_long_ago_is_forgotten() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let chats = store.chats()?;
    let chat = chats.create(root.path(), Provider::Claude)?;
    let old = Uuid::new_v4();
    store
        .chats()?
        .of_draft(vec![old])
        .queue_add(chat, "old".into())?;
    let ago = "UPDATE chat_sent_drafts SET at=at-?";
    chats.db.execute(ago, [KEEP_MS + 60_000]).map_err(db_err)?;
    assert!(sent(&chats, old));
    let new = vec![Uuid::new_v4()];
    store.chats()?.of_draft(new).queue_add(chat, "new".into())?;
    assert!(!sent(&chats, old));
    Ok(())
}
