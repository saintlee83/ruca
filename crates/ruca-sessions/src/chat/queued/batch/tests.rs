//! Transaction and stale-reader tests. No provider or real worker is started.
use super::*;
use crate::{
    Store,
    chat::{
        Provider,
        queued::{EditAction, QueueReview, is_delivery_paused, is_edit_held},
    },
};

fn fixture() -> io::Result<(tempfile::TempDir, Chats, Uuid)> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let chat = chats.create(root.path(), Provider::Claude)?;
    chats.queue_add(chat, "first 🦀\n\n---\n\nQueued #2\n\nliteral".into())?;
    chats.queue_add(chat, "  second\n".into())?;
    Ok((root, chats, chat))
}

fn items(review: &QueueReview) -> Vec<BatchItem> {
    review
        .queue
        .iter()
        .map(|row| BatchItem {
            id: row.id,
            revision: row.revision,
        })
        .collect()
}

fn reserve(chats: &Chats, chat: Uuid, request: Uuid) -> io::Result<(Uuid, BatchReceipt)> {
    let review = chats.queue_review(chat)?;
    let signature = digest(
        &SHA256,
        &serde_json::to_vec(&(chat, &review.batch_version, items(&review)))?,
    );
    let tx =
        Transaction::new_unchecked(&chats.db, TransactionBehavior::Immediate).map_err(db_err)?;
    let batch = storage::reserve(
        &tx,
        chat,
        request,
        signature.as_ref(),
        &chats.batch_target(chat)?,
        &review.queue,
        &body::compose(&review.queue, None)?,
    )?;
    tx.commit().map_err(db_err)?;
    Ok(batch)
}

#[test]
fn chat_receipts_find_a_settled_batch_by_request_or_original_card() -> io::Result<()> {
    let (root, chats, chat) = fixture()?;
    let other = chats.create(root.path(), Provider::Claude)?;
    let request = Uuid::new_v4();
    let single = Uuid::new_v4();
    let item = chats.queue_once(chat, single, "one more".into(), &[])?;
    let target = crate::chat::find::Target::capture(&chats, chat)?;
    let private = crate::chat::find::Target::capture(&chats, other)?;
    assert!(!target.send_recorded(&chats, request)?);
    let (_, batch) = reserve(&chats, chat, request)?;
    assert!(target.send_recorded(&chats, request)?);
    assert!(target.send_recorded(&chats, single)?);
    assert!(!private.send_recorded(&chats, request)?);
    let before = batch.turn + 1;
    assert_eq!(
        target.earlier_operations(&chats, &[item], before, None)?,
        None
    );
    chats
        .db
        .execute(
            "UPDATE turns SET state='completed' WHERE number=?",
            [batch.turn],
        )
        .map_err(db_err)?;
    for id in [request, single, item, batch.message_ids[0]] {
        assert_eq!(
            target.earlier_operations(&chats, &[id], before, None)?,
            Some(batch.turn)
        );
        assert_eq!(
            private.earlier_operations(&chats, &[id], before, None)?,
            None
        );
    }
    Ok(())
}

#[test]
fn the_messages_of_a_batch_come_back_as_they_were_written() -> io::Result<()> {
    let (_root, chats, chat) = fixture()?;
    let cards = chats.queue_list(chat)?;
    reserve(&chats, chat, Uuid::new_v4())?;
    let said = chats.said(chat, Default::default())?.said;
    let said = said.iter().map(|said| &said.text);
    assert!(said.eq(cards.iter().map(|card| &card.prompt)));
    Ok(())
}

#[test]
fn text_body_preserves_literal_boundaries_and_rejects_unsupported_cards_and_budget_overruns()
-> io::Result<()> {
    let (_root, chats, chat) = fixture()?;
    let mut rows = chats.queue_list(chat)?;
    let batch = body::compose(&rows, None)?;
    assert_eq!(
        batch.prompt,
        format!(
            "Queued #1\n\n{}\n\n---\n\nQueued #2\n\n{}",
            rows[0].prompt, rows[1].prompt
        )
    );
    for (row, range) in rows.iter().zip(batch.fragments) {
        assert_eq!(&batch.prompt[range], row.prompt);
    }
    assert_eq!(
        crate::chat::mentions::parts(&batch.prompt).concat(),
        batch.prompt
    );
    for rejected in ["/clear", "   /goal test", "\n!run", "\u{feff}/model", "\0"] {
        rows[1].prompt = rejected.into();
        assert!(body::compose(&rows, None).is_err());
    }
    rows[1].prompt = "x".repeat(crate::chat::PROMPT_LIMIT);
    assert!(body::compose(&rows, None).is_err());
    rows[1].prompt = "x".repeat(crate::chat::PROMPT_LIMIT - 1024);
    assert!(body::compose(&rows, None).is_ok());
    assert!(body::compose(&rows, Some(&"g".repeat(1024))).is_err());
    rows[1].prompt = "\u{1}".repeat(60 * 1024);
    assert!(body::compose(&rows, None).is_err());
    let (line, id) = (
        "\n\n[Ruca file \"a\" (file, 1 B): the user attached it, and a copy is at `/chat-files/ID/ID/a`. Open it with your own tools.]",
        Uuid::nil(),
    );
    rows[1].prompt = line.replace("ID", &id.to_string());
    let refused = body::compose(&rows, None).err().unwrap().to_string();
    assert!(refused.contains("with files separately"), "{refused}");
    rows[1].prompt = "plain".into();
    assert!(body::compose(&rows, None).is_ok());
    rows[0].image_attachments.push(Uuid::new_v4());
    assert!(body::compose(&rows, None).is_err());
    Ok(())
}

#[test]
fn complete_order_revisions_generation_and_chat_options_are_all_required() -> io::Result<()> {
    let (root, chats, chat) = fixture()?;
    let worker = root.path().join("unavailable");
    let before = chats.queue_review(chat)?;
    let selected = items(&before);
    let request = Uuid::new_v4();
    let attempted = |version: &str, ids: &[BatchItem]| {
        chats.queue_send_all(chat, version, ids, request, &worker)
    };
    let reject = |ids: &[BatchItem]| {
        assert_eq!(
            attempted(&before.batch_version, ids).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        )
    };
    reject(&selected[..1]);
    reject(&[selected[0].clone(), selected[0].clone()]);
    reject(&[selected[1].clone(), selected[0].clone()]);
    let mut changed = selected.clone();
    changed[1].revision += 1;
    reject(&changed);
    assert!(attempted(&before.delivery.version, &selected).is_err());
    let held = Uuid::new_v4();
    chats.queue_hold(chat, selected[1].id, 1, held, EditAction::Acquire)?;
    assert!(is_edit_held(
        &attempted(&before.batch_version, &selected).unwrap_err()
    ));
    chats.queue_hold(chat, selected[1].id, 1, held, EditAction::Release)?;
    let pause = chats.set_queue_paused(chat, true, &before.delivery.version)?;
    assert!(is_delivery_paused(
        &attempted(&before.batch_version, &selected).unwrap_err()
    ));
    chats.set_queue_paused(chat, false, &pause.delivery.version)?;
    reject(&selected);
    let resumed = chats.queue_review(chat)?;
    chats.set_permission(chat, Some("ask"))?;
    assert_eq!(
        attempted(&resumed.batch_version, &selected)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    let fresh = chats.queue_review(chat)?;
    chats.queue_edit(chat, selected[1].id, 1, Some("edited".into()))?;
    assert_eq!(
        attempted(&fresh.batch_version, &selected)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    let edited = chats.queue_review(chat)?;
    chats.queue_add(chat, "third".into())?;
    assert_eq!(
        attempted(&edited.batch_version, &items(&edited))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    let full = chats.queue_review(chat)?;
    assert_eq!(
        attempted(&full.batch_version, &items(&edited))
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'active','queued',?)",
            params![chat.to_string(), Uuid::new_v4().to_string(), now()],
        )
        .map_err(db_err)?;
    assert_eq!(
        attempted(&full.batch_version, &items(&full))
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(chats.queue_list(chat)?.len(), 3);
    assert!(!request_used(&chats.db, request)?);
    Ok(())
}

#[test]
fn a_mid_batch_storage_failure_rolls_back_turn_fragments_and_consumption() -> io::Result<()> {
    let (_root, chats, chat) = fixture()?;
    let expected = chats.queue_review(chat)?;
    let tx = chats.db.unchecked_transaction().map_err(db_err)?;
    storage::install(&tx)?;
    tx.commit().map_err(db_err)?;
    chats
        .db
        .execute_batch(
            "CREATE TEMP TRIGGER deny_fragment BEFORE INSERT ON chat_queue_batch_items
         WHEN NEW.position=1 BEGIN SELECT RAISE(ABORT,'fixture failure'); END",
        )
        .map_err(db_err)?;
    let request = Uuid::new_v4();
    assert!(reserve(&chats, chat, request).is_err());
    assert!(!request_used(&chats.db, request)?);
    assert_eq!(
        chats.queue_review(chat)?.batch_version,
        expected.batch_version
    );
    assert!(chats.history(chat, None, 10)?.is_empty());
    let count: u64 = chats
        .db
        .query_row("SELECT count(*) FROM chat_queue_batch_items", [], |r| {
            r.get(0)
        })
        .map_err(db_err)?;
    assert_eq!(count, 0);
    Ok(())
}

#[test]
fn interrupted_batch_reopens_the_originals_paused_and_every_old_receipt_stays_spent()
-> io::Result<()> {
    let (root, chats, chat) = fixture()?;
    let before = chats.queue_review(chat)?;
    let request = Uuid::new_v4();
    let (sid, admitted) = reserve(&chats, chat, request)?;
    assert!(chats.queue_list(chat)?.is_empty());
    let newer = chats.queue_add(chat, "newer".into())?;
    chats
        .db
        .execute(
            "UPDATE turns SET created=1 WHERE session=?",
            [sid.to_string()],
        )
        .map_err(db_err)?;
    drop(chats);
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    assert_eq!(chats.queue_list(chat)?.len(), 3);
    let fresh = chats.queue_review(chat)?;
    assert!(fresh.delivery.paused && fresh.pending_recoveries.is_empty());
    assert_eq!(fresh.queue.len(), 3);
    assert_eq!(fresh.queue[2].id, newer.id);
    let missing = root.path().join("missing-worker");
    for (restored, old) in fresh.queue.iter().zip(&before.queue) {
        assert_eq!(restored.prompt, old.prompt);
        assert_ne!(restored.id, old.id);
        assert!(is_delivery_paused(
            &chats
                .queue_send(chat, restored.id, 1, &missing)
                .unwrap_err()
        ));
        assert_eq!(
            chats.queue_send(chat, old.id, old.revision, &missing)?,
            admitted.turn
        );
    }
    let again = chats.queue_send_all(
        chat,
        &before.batch_version,
        &items(&before),
        request,
        &missing,
    )?;
    assert!(again.replayed && again.recovered && !again.recovery_pending);
    assert_eq!(again.state, "interrupted");
    assert_eq!(again.turn, admitted.turn);
    assert!(
        chats
            .queue_once(chat, request, "different".into(), &[])
            .is_err()
    );
    assert!(
        chats
            .queue_send_all(
                chat,
                &fresh.batch_version,
                &items(&fresh),
                request,
                &missing
            )
            .is_err()
    );
    assert_eq!(chats.history(chat, None, 10)?.len(), 1);
    assert!(chats.queue_review(chat)?.delivery.paused);
    Ok(())
}

#[test]
fn a_full_queue_preserves_new_messages_until_explicit_recovery_into_a_paused_queue()
-> io::Result<()> {
    let (_root, chats, chat) = fixture()?;
    let old = chats.queue_review(chat)?;
    let request = Uuid::new_v4();
    let (sid, _) = reserve(&chats, chat, request)?;
    let tx = chats.db.unchecked_transaction().map_err(db_err)?;
    for i in 0..128 {
        chats.queue_add(chat, format!("new {i}"))?;
    }
    tx.execute(
        "UPDATE turns SET state='failed' WHERE session=?",
        [sid.to_string()],
    )
    .map_err(db_err)?;
    tx.commit().map_err(db_err)?;
    let full = chats.queue_review(chat)?;
    assert_eq!(full.pending_recoveries, [request]);
    assert!(full.delivery.paused);
    assert_eq!(full.queue.len(), 128);
    assert!(
        chats
            .queue_recover_batch(chat, request, &full.delivery.version)
            .is_err()
    );
    for row in &full.queue[..2] {
        chats.queue_edit(chat, row.id, row.revision, None)?;
    }
    assert!(
        chats
            .queue_recover_batch(chat, request, &full.delivery.version)
            .is_err()
    );
    let ready = chats.queue_review(chat)?;
    let receipt = chats.queue_recover_batch(chat, request, &ready.delivery.version)?;
    assert!(receipt.recovered && !receipt.recovery_pending && !receipt.replayed);
    assert!(
        chats
            .queue_recover_batch(chat, request, &ready.delivery.version)?
            .replayed
    );
    let restored = chats.queue_review(chat)?;
    assert!(restored.delivery.paused && restored.pending_recoveries.is_empty());
    assert_eq!(restored.queue.len(), 128);
    assert_eq!(restored.queue[0].prompt, old.queue[0].prompt);
    assert_eq!(restored.queue[1].prompt, old.queue[1].prompt);
    for (a, b) in restored.queue[2..].iter().zip(&full.queue[2..]) {
        assert_eq!(a.id, b.id);
    }
    Ok(())
}

#[test]
fn provider_thread_goal_and_model_changes_fence_old_sends_without_changing_delivery()
-> io::Result<()> {
    let (root, chats, chat) = fixture()?;
    let first = chats.queue_review(chat)?;
    let ids = items(&first);
    let expect_stale = |review: &QueueReview| -> io::Result<QueueReview> {
        let current = chats.queue_review(chat)?;
        assert_eq!(current.delivery.version, review.delivery.version);
        assert_ne!(current.batch_version, review.batch_version);
        let error = chats
            .queue_send_all(
                chat,
                &review.batch_version,
                &ids,
                Uuid::new_v4(),
                &root.path().join("missing"),
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(chats.history(chat, None, 1)?.is_empty());
        Ok(current)
    };
    chats.options(chat, None, Some(Some("Changed goal".into())))?;
    let with_goal = expect_stale(&first)?;
    chats.options(chat, Some(Some("fixture-model".into())), None)?;
    let model = expect_stale(&with_goal)?;
    chats
        .db
        .execute(
            "UPDATE chats SET thread=? WHERE id=?",
            params![Uuid::new_v4().to_string(), chat.to_string()],
        )
        .map_err(db_err)?;
    let thread = expect_stale(&model)?;
    chats
        .db
        .execute(
            "UPDATE chats SET provider='codex' WHERE id=?",
            [chat.to_string()],
        )
        .map_err(db_err)?;
    let switched = expect_stale(&thread)?;
    assert_eq!(items(&switched), ids);
    // Upgraded and fresh stores both accept ordinary workers with no batch tables.
    assert!(!installed(&chats.db)?);
    chats.check_queue_batch_target(
        Uuid::new_v4(),
        &chats.info(chat)?,
        None,
        &Options::default(),
    )?;
    Ok(())
}

#[test]
fn recycled_account_labels_and_managed_chats_cannot_approve_a_new_batch() -> io::Result<()> {
    let (root, chats, _) = fixture()?;
    let home = root.path();
    let provider = Provider::Claude;
    chats.add_account(provider, "work", None)?;
    let chat = chats.create_with_account(home, provider, Some("work"))?;
    let fill = |chat| -> io::Result<QueueReview> {
        chats.queue_add(chat, "hello".into())?;
        chats.queue_add(chat, "world".into())?;
        chats.queue_review(chat)
    };
    let before = fill(chat)?;
    assert!(valid_version(&before.batch_version));
    chats.remove_account(provider, "work")?;
    chats.add_account(provider, "work", None)?;
    let revoked = chats.queue_review(chat)?;
    assert!(revoked.batch_version.is_empty());
    chats.db.execute("UPDATE chat_provider_accounts SET account=(SELECT id FROM provider_accounts WHERE name='work' AND active=1) WHERE chat=?",
        [chat.to_string()]).map_err(db_err)?;
    let rebound = chats.queue_review(chat)?;
    assert!(valid_version(&rebound.batch_version));
    assert_ne!(rebound.batch_version, before.batch_version);
    assert!(
        chats
            .queue_send_all(
                chat,
                &before.batch_version,
                &items(&before),
                Uuid::new_v4(),
                &home.join("missing")
            )
            .is_err()
    );
    let bot = chats.register_bot(
        home,
        provider,
        crate::chat::bots::Role {
            name: "Independent".into(),
            purpose: "A managed task".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    let managed = chats.open_bot_thread(bot, "home")?;
    let ordinary = fill(managed)?;
    assert!(ordinary.batch_version.is_empty());
    assert!(
        chats
            .queue_send_all(
                managed,
                &before.batch_version,
                &items(&ordinary),
                Uuid::new_v4(),
                &home.join("missing")
            )
            .is_err()
    );
    assert_eq!(chats.queue_list(managed)?.len(), 2);
    Ok(())
}

#[test]
fn a_batch_request_cannot_leave_a_paired_file_copy_or_mark_a_draft() -> io::Result<()> {
    let (_temp, chats, chat) = fixture()?;
    let request = Uuid::new_v4();
    let id = chats.attachment_start(chat, "upload.txt", 4, None)?.id;
    chats.attachment_append(chat, id, 0, b"text")?;
    chats.attachment_commit_from_peer(chat, id, None)?;
    reserve(&chats, chat, request)?;
    let refused = chats
        .queue_once_with_files(chat, request, "Again".into(), &[], &[id])
        .unwrap_err();
    assert!(refused.to_string().contains("queued batch"), "{refused}");
    let folder = chats
        .store
        .root
        .join(crate::chat::files::DIRECTORY)
        .join(chat.to_string())
        .join(id.to_string());
    assert!(!folder.exists());
    let drafts: bool = chats
        .db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM chat_unsent_files WHERE id=?)",
            [id.to_string()],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    assert!(!drafts);
    assert_eq!(chats.verified_attachment(chat, id, 4)?.1, b"text");
    Ok(())
}

mod async_questions;
