use super::*;
use rusqlite::{Connection, params};

const RECORDED: &str = "agentSession.sendRecorded";
const EARLIER: &str = "agentSession.earlierOperations";
const CURRENT: &str = "agentSession.currentRequests";

#[tokio::test]
async fn chat_receipts_recover_only_the_selected_native_conversation() -> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let root = temp.path().join("work");
    fs::create_dir(&root)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&root, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&profile)?;
    let chats = sessions.chats()?;
    let chat = chats.create(&root, Provider::Codex)?;
    let other = chats.create(&root, Provider::Codex)?;
    let private = chats.create(&root, Provider::Codex)?;
    let approval = chats.create(&root, Provider::Gemini)?;
    let bot = super::super::bots::register(&chats, &root, "private bot")?;
    let managed = chats.open_bot_thread(bot, "Managed")?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--share-agent-chat", Path::new(&chat.to_string())),
            ("--share-agent-chat", Path::new(&other.to_string())),
            ("--share-agent-chat", Path::new(&managed.to_string())),
            ("--answer-agent-approval", Path::new(&approval.to_string())),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let request = Uuid::new_v4();
    let lookup = |id| json!({"sessionId":id,"clientMessageId":request});
    let locate = |id| json!({"sessionId":id,"operationIds":[request],"beforeSequence":100});
    assert_eq!(
        result(&mut peer, RECORDED, lookup(chat)).await?,
        json!({"recorded":false})
    );
    assert_eq!(
        result(&mut peer, EARLIER, locate(chat)).await?["earliestSequence"],
        Value::Null
    );
    assert!(!db.table_exists(None, "paired_queue_receipts")?);
    assert!(!db.table_exists(None, "chat_queue_batches")?);

    let id = chats.queue_once(chat, request, "private message".into(), &[])?;
    let typed = RuntimeRequest::Chat(Box::new(Request {
        chat,
        command: Chat::SendRecorded {
            client_message_id: request,
        },
    }));
    assert_eq!(
        inspect(Offer::read_file(&link)?, typed).await?["result"],
        json!({"recorded":true})
    );
    assert_eq!(
        result(&mut peer, RECORDED, lookup(other)).await?,
        json!({"recorded":false})
    );
    assert_eq!(
        result(&mut peer, EARLIER, locate(chat)).await?["earliestSequence"],
        Value::Null
    );
    for (method, body) in [(EARLIER, locate(chat)), (RECORDED, lookup(chat))] {
        assert_eq!(
            phone.call(method, body.clone()).await?["error"]["code"],
            "permission_denied"
        );
        for denied in [private, approval, managed] {
            let mut params = body.clone();
            params["sessionId"] = json!(denied);
            assert_eq!(
                peer.call(method, params).await?["error"]["code"],
                "permission_denied"
            );
        }
    }
    let add = |chat: Uuid, session: Uuid| -> Result<u64> {
        db.execute(
            "INSERT INTO turns(chat,session,prompt,answer,state,created,error)
            VALUES(?,?,'hidden prompt','hidden answer','completed',1,'private diagnostic')",
            params![chat.to_string(), session.to_string()],
        )?;
        Ok(db.last_insert_rowid() as u64)
    };
    let foreign = Uuid::new_v4();
    add(other, foreign)?;
    let first = add(chat, id)?;
    let later = Uuid::new_v4();
    let second = add(chat, later)?;
    let cursor = result(
        &mut peer,
        "agentSession.commands",
        json!({"sessionId":chat}),
    )
    .await?;
    let earlier = RuntimeRequest::Chat(Box::new(Request {
        chat,
        command: Chat::EarlierOperations {
            operation_ids: vec![later, foreign, request, id],
            before_sequence: second + 1,
            epoch: Some(
                cursor["continuation"]["expectedCursor"]["epoch"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            ),
        },
    }));
    let found = json!({"earliestSequence":first,"historyBefore":first+1});
    assert_eq!(
        inspect(Offer::read_file(&link)?, earlier).await?["result"],
        found
    );
    assert_eq!(result(&mut peer, EARLIER, locate(chat)).await?, found);
    let page = result(
        &mut peer,
        "agentSession.history",
        json!({"sessionId":chat,"before":found["historyBefore"],"limit":1}),
    )
    .await?;
    assert_eq!(page["turns"][0]["turn"], first);
    for params in [
        locate(other),
        json!({"sessionId":chat,"operationIds":[foreign],"beforeSequence":100}),
        json!({"sessionId":chat,"operationIds":[id],"beforeSequence":first}),
        json!({"sessionId":chat,"operationIds":[id],"beforeSequence":100,"epoch":"1"}),
    ] {
        assert_eq!(
            result(&mut peer, EARLIER, params).await?,
            json!({"earliestSequence":null,"historyBefore":null})
        );
    }
    for (method, params) in [
        (
            EARLIER,
            json!({"sessionId":chat,"operationIds":[],"beforeSequence":100}),
        ),
        (
            EARLIER,
            json!({"sessionId":chat,"operationIds":vec![id;129],"beforeSequence":100}),
        ),
        (
            EARLIER,
            json!({"sessionId":chat,"operationIds":[id],"beforeSequence":9007199254740992u64}),
        ),
        (
            EARLIER,
            json!({"sessionId":chat,"operationIds":[id],"beforeSequence":100,"epoch":null}),
        ),
        (
            RECORDED,
            json!({"sessionId":chat,"clientMessageId":"missing"}),
        ),
        (
            RECORDED,
            json!({"sessionId":chat,"clientMessageId":request,"files":[id]}),
        ),
    ] {
        assert_eq!(
            peer.call(method, params).await?["error"]["code"],
            "invalid_params"
        );
    }
    db.execute(
        "UPDATE chats SET thread=? WHERE id=?",
        params![Uuid::new_v4().to_string(), chat.to_string()],
    )?;
    let version = chats.chat_context(chat)?.version.unwrap();
    chats.clear_chat_context(chat, &version, Uuid::new_v4())?;
    assert_eq!(
        result(&mut peer, EARLIER, locate(chat)).await?["earliestSequence"],
        Value::Null
    );
    assert_eq!(
        result(&mut peer, RECORDED, lookup(chat)).await?["recorded"],
        true
    );
    let new = Uuid::new_v4();
    let current = add(chat, new)?;
    let cursor = result(
        &mut peer,
        "agentSession.commands",
        json!({"sessionId":chat}),
    )
    .await?;
    let in_epoch = json!({"sessionId":chat,"operationIds":[id,new],"beforeSequence":current+1,"epoch":cursor["continuation"]["expectedCursor"]["epoch"]});
    assert_eq!(
        result(&mut peer, EARLIER, in_epoch).await?["earliestSequence"],
        current
    );
    let legacy = chats.queue_once(chat, Uuid::nil(), "legacy".into(), &[])?;
    chats.queue_edit(chat, legacy, 1, None)?;
    let check = json!({"sessionId":chat,"clientMessageId":Uuid::nil()});
    assert_eq!(
        result(&mut peer, RECORDED, check).await?,
        json!({"recorded":true})
    );
    catalog.remove(&root)?;
    catalog.add_as(&root, ProjectKind::Folder)?;
    for (method, params) in [(EARLIER, locate(chat)), (RECORDED, lookup(chat))] {
        assert_eq!(
            peer.call(method, params).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert!(sessions.list()?.is_empty());
    Ok(())
}

#[tokio::test]
async fn current_requests_keep_question_and_approval_grants_separate_from_history() -> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let root = temp.path().join("work");
    fs::create_dir(&root)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&root, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let read = chats.create(&root, Provider::Claude)?;
    let question = chats.create(&root, Provider::Claude)?;
    let approval = chats.create(&root, Provider::Gemini)?;
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--share-agent-chat", Path::new(&read.to_string())),
            ("--answer-agent-question", Path::new(&question.to_string())),
            ("--answer-agent-approval", Path::new(&approval.to_string())),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let body = |chat| json!({"sessionId":chat});
    assert_eq!(
        peer.call(CURRENT, body(read)).await?["error"]["code"],
        "permission_denied"
    );
    let mut previous = json!(Uuid::new_v4());
    for chat in [question, approval] {
        let typed = RuntimeRequest::Chat(Box::new(Request {
            chat,
            command: Chat::CurrentRequests {
                version: None,
                cursor: None,
            },
        }));
        let reply = inspect(Offer::read_file(&link)?, typed).await?;
        let snapshot = &reply["result"];
        assert_eq!(snapshot["items"], json!([]));
        assert_eq!(snapshot["marker"]["sessionId"], json!(chat));
        let version = &snapshot["marker"]["version"];
        let stale = result(
            &mut peer,
            CURRENT,
            json!({"sessionId":chat,"version":previous}),
        )
        .await?;
        assert_eq!(stale["restart"], true);
        assert_eq!(stale["nextCursor"], 0);
        assert_eq!(stale["marker"]["version"], *version);
        assert_eq!(stale["json"], "");
        let valid = result(
            &mut peer,
            CURRENT,
            json!({"sessionId":chat,"version":version,"cursor":0}),
        )
        .await?;
        assert_eq!(valid["json"], "[]");
        assert!(valid["nextCursor"].is_null());
        previous = version.clone();
        for invalid in [
            json!({"sessionId":chat,"cursor":0}),
            json!({"sessionId":chat,"version":version,"cursor":2}),
            json!({"sessionId":chat,"version":null}),
            json!({"sessionId":chat,"includeTools":true}),
        ] {
            assert_eq!(
                peer.call(CURRENT, invalid).await?["error"]["code"],
                "invalid_params"
            );
        }
        assert_eq!(
            peer.call("agentSession.history", body(chat)).await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            phone.call(CURRENT, body(chat)).await?["error"]["code"],
            "permission_denied"
        );
    }
    catalog.remove(&root)?;
    catalog.add_as(&root, ProjectKind::Folder)?;
    for chat in [question, approval] {
        assert_eq!(
            peer.call(CURRENT, body(chat)).await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}

#[tokio::test]
async fn continuation_excerpt_is_bound_to_a_shared_chat_workspace_and_clear_boundary() -> Result<()>
{
    use ruca_remote::agent_chat::ContextCursor;
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let root = tmp.path().join("project");
    fs::create_dir(&root)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&root, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&profile)?;
    let chats = sessions.chats()?;
    let chat = chats.create(&root, Provider::Codex)?;
    let private = chats.create(&root, Provider::Codex)?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let insert = |id: Uuid, prompt: &str, answer: &str| -> Result<u64> {
        db.execute(
            "INSERT INTO turns(chat,session,prompt,answer,state,created,error,steps)
            VALUES(?,?,?,?,'completed',1,'private diagnostic','private tools')",
            params![id.to_string(), Uuid::new_v4().to_string(), prompt, answer],
        )?;
        Ok(db.last_insert_rowid() as u64)
    };
    insert(chat, "private before clear", "private answer")?;
    db.execute(
        "UPDATE chats SET thread=? WHERE id=?",
        params![Uuid::new_v4().to_string(), chat.to_string()],
    )?;
    let version = chats.chat_context(chat)?.version.unwrap();
    chats.clear_chat_context(chat, &version, Uuid::new_v4())?;
    let attached = ruca_sessions::chat::files::Attached {
        name: "hidden.txt".to_owned(),
        about: "file, 2 B".to_owned(),
        id: Uuid::new_v4(),
        path: String::new(),
    };
    let path = format!("/private/chat-files/{chat}/{}/hidden.txt", attached.id);
    let file = ruca_sessions::chat::files::Attached { path, ..attached };
    let notes = ruca_sessions::chat::files::notes(&[file]);
    insert(chat, &format!("Start here{notes}"), "First answer")?;
    insert(private, "private other", "private contents")?;
    chats.queue_add(chat, "private draft".into())?;
    let latest = insert(chat, "What now?", "Last answer")?;
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[("--share-agent-chat", Path::new(&chat.to_string()))],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let route = "agentSession.continuationContext";
    let command = "agentSession.commands";
    let review = result(&mut peer, command, json!({"sessionId":chat})).await?;
    let mut params = review["continuation"].clone();
    let cursor = &params["expectedCursor"];
    assert_eq!(cursor["sequence"], latest);
    assert!(cursor["epoch"].is_string());
    let request = RuntimeRequest::Chat(Box::new(Request {
        chat,
        command: Chat::ContinuationContext {
            workspace_id: params["workspaceId"].as_str().unwrap().to_owned(),
            expected_cursor: serde_json::from_value::<ContextCursor>(cursor.clone())?,
        },
    }));
    let reply = inspect(Offer::read_file(&link)?, request).await?;
    assert_eq!(
        reply["result"],
        json!({"status":"current","capturedText":
        "[user] Start here\n\n[assistant] First answer\n\n[user] What now?\n\n[assistant] Last answer","truncated":false})
    );
    params["sessionId"] = json!(chat);
    assert_eq!(
        phone.call(route, params.clone()).await?["error"]["code"],
        "permission_denied"
    );
    for (key, value) in [
        ("sessionId", json!(private)),
        ("workspaceId", json!("elsewhere")),
    ] {
        let mut wrong = params.clone();
        wrong[key] = value;
        assert_eq!(
            peer.call(route, wrong).await?["error"]["code"],
            "permission_denied"
        );
    }
    let mut changed = params.clone();
    changed["expectedCursor"]["epoch"] = json!("0");
    assert_eq!(
        result(&mut peer, route, changed).await?,
        json!({"status":"superseded"})
    );
    let mut extra = params.clone();
    extra["expectedCursor"]["transcriptPath"] = json!("elsewhere");
    assert_eq!(
        peer.call(route, extra).await?["error"]["code"],
        "invalid_params"
    );
    // The new turn keeps its number when the answer arrives. The projection
    // must nevertheless change, including for a user who already read it.
    db.execute(
        "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'unsettled','queued',?)",
        params![
            chat.to_string(),
            Uuid::new_v4().to_string(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis() as u64
        ],
    )?;
    let number = db.last_insert_rowid();
    let pending = result(&mut peer, command, json!({"sessionId":chat})).await?;
    let mut during = pending["continuation"].clone();
    during["sessionId"] = json!(chat);
    let active = result(&mut peer, route, during.clone()).await?;
    assert_eq!(active["capturedText"], reply["result"]["capturedText"]);
    db.execute(
        "UPDATE turns SET state='completed',answer='visible' WHERE number=?",
        [number],
    )?;
    assert_eq!(
        result(&mut peer, route, during).await?,
        json!({"status":"superseded"})
    );
    let done = result(&mut peer, command, json!({"sessionId":chat})).await?;
    let mut settled = done["continuation"].clone();
    settled["sessionId"] = json!(chat);
    assert_eq!(settled["expectedCursor"]["sequence"], number);
    assert!(
        result(&mut peer, route, settled.clone()).await?["capturedText"]
            .as_str()
            .unwrap()
            .ends_with("visible")
    );
    db.execute(
        "UPDATE turns SET session=? WHERE number=?",
        params![Uuid::new_v4().to_string(), number],
    )?;
    assert_eq!(
        result(&mut peer, route, settled).await?,
        json!({"status":"superseded"})
    );
    for n in 0..22 {
        insert(
            chat,
            &format!("part {n}"),
            &format!("{}end {n}", "한🙂".repeat(2000)),
        )?;
    }
    assert_eq!(
        result(&mut peer, route, params.clone()).await?,
        json!({"status":"superseded"})
    );
    let review = result(&mut peer, command, json!({"sessionId":chat})).await?;
    params["expectedCursor"] = review["continuation"]["expectedCursor"].clone();
    let large = result(&mut peer, route, params.clone()).await?;
    assert_eq!(large["truncated"], true);
    let text = large["capturedText"].as_str().unwrap();
    assert!(text.starts_with("[user] Start here"));
    assert!(text.ends_with("end 21"));
    assert!(text.len() <= 64 * 1024);
    assert!(!text.contains("private"));
    assert!(sessions.list()?.is_empty());
    assert_eq!(chats.queue_list(chat)?.len(), 1);
    catalog.remove(&root)?;
    catalog.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(route, params).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
