use super::*;
use crate::Store;
use serde_json::json;

fn request() -> Value {
    json!({
        "sessionId": "native",
        "toolCall": {"toolCallId":"tool-9","title":"Edit draft","rawInput":{"private":"secret"}},
        "options": [
            {"optionId":"yes","kind":"allow_once","name":"Reject this operation"},
            {"optionId":"persist","kind":"allow_always","name":"Always"},
            {"optionId":"no","kind":"reject_once","name":"Reject this operation"},
            {"optionId":"deny","kind":"reject_always","name":"Never"},
            {"optionId":"other","kind":"unknown","name":"Unknown"}
        ]
    })
}

#[test]
fn only_bounded_unambiguous_one_time_intents_are_offered() {
    let body = request();
    let (title, choices) = options::parse("native", &body).unwrap();
    assert_eq!(title, "Edit draft");
    assert_eq!(choices.len(), 2);
    assert_eq!(choices[0].name, "Allow once");
    assert_eq!(choices[0].option_id, "yes");
    assert_eq!(choices[1].name, "Reject once");
    assert_eq!(choices[1].option_id, "no");
    assert!(!serde_json::to_string(&choices).unwrap().contains("secret"));
    assert!(options::parse("another", &body).is_none());

    for (field, value) in [
        ("/toolCall/title", json!("a".repeat(1025))),
        ("/toolCall/title", json!("invisible\u{202e}text")),
        ("/toolCall/toolCallId", json!("")),
        ("/options/0/optionId", json!("persist")),
        ("/options/0/optionId", json!("a".repeat(129))),
        ("/options/0/name", json!("")),
        ("/options/2/kind", json!("allow_once")),
        (
            "/options",
            json!([{"optionId":"all","kind":"allow_always","name":"Always"}]),
        ),
        ("/options", json!([])),
    ] {
        let mut invalid = body.clone();
        *invalid.pointer_mut(field).unwrap() = value;
        assert!(options::parse("native", &invalid).is_none(), "{field}");
    }
}

#[test]
fn enablement_requires_a_new_personal_gemini_image_turn_in_default_or_ask_mode() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let image = serde_json::to_string(&[(); 10].map(|()| Uuid::new_v4()))?;
    let insert = |chat: Uuid, images: &str| -> io::Result<Uuid> {
        let sid = Uuid::new_v4();
        chats.db.execute(
            "INSERT INTO turns(chat,session,prompt,state,created,image_ids) VALUES(?,?,'test','queued',?,?)",
            params![chat.to_string(),sid.to_string(),now(),images],
        ).map_err(db_err)?;
        Ok(sid)
    };
    let tx = chats.db.unchecked_transaction().map_err(db_err)?;
    for (provider, permission, images) in [
        (Provider::Claude, None, image.as_str()),
        (Provider::Gemini, None, "[]"),
        (Provider::Gemini, Some("full-access"), image.as_str()),
        (Provider::Gemini, Some("accept-edits"), image.as_str()),
    ] {
        let chat = chats.create(temp.path(), provider)?;
        chats.set_permission(chat, permission)?;
        let sid = insert(chat, images)?;
        assert!(chats.enable_turn_approvals(chat, sid).is_err());
        assert!(!chats.turn_approvals_enabled(sid)?);
    }
    let bot = chats.register_bot(
        temp.path(),
        Provider::Gemini,
        crate::chat::bots::Role {
            name: "Notes".into(),
            purpose: "Review notes".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    let work = chats.insert_task(&chats.bot(bot)?, "Scheduled task")?;
    let sid = insert(work, &image)?;
    chats
        .db
        .execute(
            "INSERT INTO scheduled_work(schedule,slot,chat) VALUES(?,?,?)",
            params![Uuid::new_v4().to_string(), now(), work.to_string()],
        )
        .map_err(db_err)?;
    assert!(chats.enable_turn_approvals(work, sid).is_err());
    assert!(!chats.turn_approvals_enabled(sid)?);
    let chat = chats.create(temp.path(), Provider::Gemini)?;
    chats.set_permission(chat, Some("ask"))?;
    let active = insert(chat, &image)?;
    chats.enable_turn_approvals(chat, active)?;
    assert!(chats.turn_approvals_enabled(active)?);
    assert!(!chats.turn_approvals_enabled(sid)?);
    tx.commit().map_err(db_err)?;
    assert!(
        chats
            .offer_approval(chat, active, "native", &request())?
            .is_none()
    );
    Ok(())
}

#[test]
fn an_ended_worker_never_recreates_pending_requests_or_claims_delivery() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let chat = chats.create(temp.path(), Provider::Gemini)?;
    let sid = Uuid::new_v4();
    let tx = chats.db.unchecked_transaction().map_err(db_err)?;
    tx.execute(
        "INSERT INTO turns(chat,session,prompt,state,created,image_ids) VALUES(?,?,'test','queued',?,?)",
        params![chat.to_string(),sid.to_string(),now(),serde_json::to_string(&[Uuid::new_v4()])?],
    ).map_err(db_err)?;
    chats.enable_turn_approvals(chat, sid)?;
    let selected = Uuid::new_v4();
    let request = Uuid::new_v4();
    tx.execute(
        "INSERT INTO chat_tool_approvals(item,chat,session,expires,status,choice,request)
         VALUES(?,?,?,?,'writing','once',?)",
        params![
            selected.to_string(),
            chat.to_string(),
            sid.to_string(),
            now() + 1000,
            request.to_string()
        ],
    )
    .map_err(db_err)?;
    tx.execute(
        "UPDATE turns SET state='interrupted' WHERE session=?",
        [sid.to_string()],
    )
    .map_err(db_err)?;
    tx.commit().map_err(db_err)?;
    drop(chats);
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    assert!(!chats.turn_approvals_enabled(sid)?);
    assert!(chats.pending_approvals(chat)?.is_empty());
    let result = chats.respond_to_approval(chat, sid, selected, 1, "once", request)?;
    assert_eq!(result.status, "unconfirmed");
    assert!(result.replayed);
    assert!(
        chats
            .respond_to_approval(chat, sid, selected, 1, "reject", request)
            .is_err()
    );
    Ok(())
}
