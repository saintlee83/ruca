//! Every send in these transaction tests uses a paused queue and a nonexistent
//! worker. The paired integration tests exercise actual offline worker dispatch.
use super::*;
use crate::{
    Store,
    chat::{Provider, bots::Role},
};
use std::sync::Barrier;

fn fixture() -> io::Result<(tempfile::TempDir, Chats, Uuid, Target)> {
    let temp = tempfile::tempdir()?;
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let chat = chats.create(temp.path(), Provider::Claude)?;
    let target = Target::capture(&chats, chat)?;
    let version = chats.queue_review(chat)?.delivery.version;
    chats.set_queue_paused(chat, true, &version)?;
    Ok((temp, chats, chat, target))
}

fn access(chat: Uuid, target: &Target) -> Access<'_> {
    Access {
        chat,
        target,
        runtime: "test-runtime",
        registration: "registered-project",
    }
}

fn send(
    chats: &Chats,
    chat: Uuid,
    target: &Target,
    request: Uuid,
    text: &str,
) -> io::Result<Value> {
    chats.send_agent_message(access(chat, target), request, text, Path::new("no-worker"))
}

#[test]
fn queued_send_is_bound_to_the_request_owner_registration_and_original_message() -> io::Result<()> {
    let (temp, chats, chat, target) = fixture()?;
    let request = Uuid::new_v4();
    let body = "  x 🦀\n PRIVATE_PROMPT ";
    let first = send(&chats, chat, &target, request, body)?;
    assert_eq!(first["status"], "accepted");
    assert_eq!(first["receipt"]["delivery"], "admitted_queued");
    assert_eq!(first["receipt"]["requestId"], json!(request));
    assert!(first.get("notice").is_some());
    assert!(!first.to_string().contains("PRIVATE"));
    let row = chats.queue_list(chat)?.remove(0);
    assert_eq!(row.prompt, body);
    assert_eq!(first["receipt"]["chat"]["operationId"], json!(row.id));
    assert!(chats.agent_send_chat("test-runtime", row.id).is_err());
    assert!(chats.agent_send_chat("another-runtime", request).is_err());
    assert_eq!(
        send(&chats, chat, &target, request, "changed")
            .unwrap_err()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    let other = chats.create(temp.path(), Provider::Claude)?;
    let other_target = Target::capture(&chats, other)?;
    assert_eq!(
        send(&chats, other, &other_target, request, body)
            .unwrap_err()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    assert!(chats.queue_list(other)?.is_empty());
    let replaced = || Access {
        registration: "new-registration",
        ..access(chat, &target)
    };
    assert!(chats.observe_agent_send(replaced(), request).is_err());
    assert!(
        chats
            .send_agent_message(replaced(), request, body, Path::new("missing"))
            .is_err()
    );
    drop(chats);
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let target = Target::capture(&chats, chat)?;
    assert_eq!(send(&chats, chat, &target, request, body)?, first);
    assert_eq!(chats.queue_list(chat)?.len(), 1);
    let sample = || chats.observe_agent_send(access(chat, &target), request);
    assert_eq!(sample()?["stage"], "queued");
    chats.queue_edit(chat, row.id, 1, Some("edited".into()))?;
    assert_eq!(sample()?["reason"], "edited");
    chats.queue_edit(chat, row.id, 2, None)?;
    assert_eq!(sample()?["reason"], "removed");
    assert_eq!(send(&chats, chat, &target, request, body)?, first);
    assert!(chats.queue_list(chat)?.is_empty());
    assert!(chats.history(chat, None, 1)?.is_empty());
    Ok(())
}

#[test]
fn competing_clients_keep_one_card_and_receipt_and_failed_storage_rolls_back() -> io::Result<()> {
    let (temp, chats, chat, _) = fixture()?;
    let request = Uuid::new_v4();
    let sync = Barrier::new(2);
    let try_send = |client: Chats| -> io::Result<Value> {
        let target = Target::capture(&client, chat)?;
        sync.wait();
        send(&client, chat, &target, request, "same")
    };
    let a = Store::at(&temp.path().join("profile"))?.chats()?;
    let b = Store::at(&temp.path().join("profile"))?.chats()?;
    let (left, right) = std::thread::scope(|scope| {
        let first = scope.spawn(|| try_send(a));
        let second = scope.spawn(|| try_send(b));
        (first.join().unwrap(), second.join().unwrap())
    });
    assert_eq!(left?, right?);
    assert_eq!(chats.queue_list(chat)?.len(), 1);
    chats
        .db
        .execute_batch(
            "CREATE TEMP TRIGGER reject_receipt BEFORE INSERT ON chat_agent_sends
         BEGIN SELECT RAISE(ABORT,'test receipt write failure'); END;",
        )
        .map_err(db_err)?;
    let new = Uuid::new_v4();
    let target = Target::capture(&chats, chat)?;
    assert!(send(&chats, chat, &target, new, "next").is_err());
    assert!(chats.agent_send_chat("test-runtime", new).is_err());
    assert_eq!(chats.queue_list(chat)?.len(), 1);
    Ok(())
}

#[test]
fn wait_uses_the_accepting_turn_only_and_context_clear_fences_old_evidence() -> io::Result<()> {
    let (_temp, chats, chat, target) = fixture()?;
    let request = Uuid::new_v4();
    let receipt = send(&chats, chat, &target, request, "original")?;
    let operation = receipt["receipt"]["chat"]["operationId"].as_str().unwrap();
    let view = chats.queue_review(chat)?;
    chats.set_queue_paused(chat, false, &view.delivery.version)?;
    for (id, state, text) in [
        (operation.to_owned(), "canceled", "original"),
        (Uuid::new_v4().to_string(), "completed", "later"),
    ] {
        chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,prompt,state,created,answer,error)
             VALUES(?,?,?,?,?,'PRIVATE_OUTPUT','PRIVATE_DIAGNOSTIC')",
                params![chat.to_string(), id, text, state, now()],
            )
            .map_err(db_err)?;
    }
    let status = chats.observe_agent_send(access(chat, &target), request)?;
    assert_eq!(status["status"], "done");
    assert_eq!(status["turn"], "own");
    assert_eq!(status["outcome"], "cancellation");
    assert!(!status.to_string().contains("PRIVATE"));
    chats
        .db
        .execute(
            "UPDATE chats SET thread=? WHERE id=?",
            params![Uuid::new_v4().to_string(), chat.to_string()],
        )
        .map_err(db_err)?;
    let version = chats.chat_context(chat)?.version.unwrap();
    chats.clear_chat_context(chat, &version, Uuid::new_v4())?;
    let fenced = chats.observe_agent_send(access(chat, &target), request)?;
    assert_eq!(fenced["status"], "fenced");
    assert_eq!(fenced["reason"], "context_replaced");
    assert_eq!(send(&chats, chat, &target, request, "original")?, receipt);
    assert_eq!(chats.history(chat, None, 10)?.len(), 2);
    Ok(())
}

#[test]
fn invalid_inputs_and_repurposed_chats_never_open_a_receipt() -> io::Result<()> {
    let (temp, chats, chat, target) = fixture()?;
    for text in [
        "",
        "  ",
        "\u{feff} /clear",
        "/compact",
        "\0",
        "!tool",
        &"x".repeat(PROMPT_LIMIT + 1),
    ] {
        let key = Uuid::new_v4();
        assert!(send(&chats, chat, &target, key, text).is_err());
        assert!(chats.agent_send_chat("test-runtime", key).is_err());
    }
    assert!(send(&chats, chat, &target, Uuid::nil(), "x").is_err());
    let bot = chats.register_bot(
        temp.path(),
        Provider::Claude,
        Role {
            name: "bot".into(),
            purpose: "private".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    let key = Uuid::new_v4();
    send(&chats, chat, &target, key, "before change")?;
    chats
        .db
        .execute(
            "INSERT INTO bot_threads(bot,name,chat,created) VALUES(?,'private',?,?)",
            params![bot.to_string(), chat.to_string(), now()],
        )
        .map_err(db_err)?;
    assert!(
        chats
            .observe_agent_send(access(chat, &target), key)
            .is_err()
    );
    assert!(send(&chats, chat, &target, Uuid::new_v4(), "other").is_err());
    assert_eq!(chats.queue_list(chat)?.len(), 1);
    Ok(())
}
