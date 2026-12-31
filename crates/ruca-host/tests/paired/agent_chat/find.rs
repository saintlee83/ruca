use super::*;
use ruca_remote::agent_chat::FindRange;
use rusqlite::{Connection, params};

const FIND: &str = "agentSession.find";

fn turn(db: &Connection, chat: Uuid, prompt: &str, answer: &str) -> Result<u64> {
    db.execute(
        "INSERT INTO turns(chat,session,prompt,answer,state,created) VALUES(?,?,?,?,'completed',1)",
        params![chat.to_string(), Uuid::new_v4().to_string(), prompt, answer],
    )?;
    Ok(db.last_insert_rowid() as u64)
}

#[tokio::test]
async fn a_message_is_read_without_the_lines_on_what_it_mentions() -> Result<()> {
    use ruca_sessions::chat::mentions::{Mention, Target, notes};
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("work");
    fs::create_dir(&root)?;
    Store::new(home.clone()).add_as(&root, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&home)?.chats()?;
    let chat = chats.create(&root, Provider::Claude)?;
    let db = Connection::open(home.join("sessions/chats.sqlite3"))?;
    let mention = Mention::new("Parser", Target::Chat(chat), "ruca-session").unwrap();
    let body = "Ask @\"Parser\"";
    let sent = format!("{body}{}", notes(&[mention]));
    let file = chats.attachment_start(chat, "a.pdf", 1, None)?.id;
    chats.attachment_append(chat, file, 0, b"a")?;
    chats.attachment_commit(chat, file)?;
    let file = ruca_sessions::chat::files::notes(&[chats.lay_file(chat, file)?]);
    let sent = sent + &file;
    turn(&db, chat, &file, "Done")?;
    let number = turn(&db, chat, &sent, "Done")?;
    chats.queue_add(chat, sent)?;
    let link = home.join("runtime");
    let shared = chat.to_string();
    let share = [("--share-agent-chat", Path::new(&shared))];
    let _host = start(&home, "127.0.0.1:0", &link, None, false, &share)?;
    let mut peer = Peer::open(&link).await?;
    let history = json!({"sessionId":chat,"limit":2});
    let history = result(&mut peer, "agentSession.history", history).await?;
    let item = json!({"sessionId":chat,"turn":number,"part":"prompt","offset":0});
    let item = result(&mut peer, "agentSession.item", item).await?;
    let queue = json!({"sessionId":chat});
    let queue = result(&mut peer, "ruca.agentSession.queue", queue).await?;
    let query = json!({"sessionId":chat,"query":"newest last"});
    let found = result(&mut peer, FIND, query).await?;
    let query = json!({"sessionId":chat,"query":"own tools"});
    let told = result(&mut peer, FIND, query).await?;
    let turns = history["turns"].as_array().unwrap();
    let first = turns.iter().find(|turn| turn["turn"] == number).unwrap();
    // One of only a file has its name.
    let other = turns.iter().find(|turn| turn["turn"] != number).unwrap();
    assert_eq!(
        (&other["prompt"], &told["totalMatches"]),
        (&json!("a.pdf"), &json!(0))
    );
    assert_eq!(
        json!([
            first["prompt"],
            first["promptBytes"],
            item["text"],
            queue["queue"][0]["prompt"],
            found["totalMatches"]
        ]),
        json!([body, body.len(), body, body, 0])
    );
    Ok(())
}

#[tokio::test]
async fn chat_find_navigates_to_an_old_hit_without_returning_bodies_or_private_fields() -> Result<()>
{
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("work");
    fs::create_dir(&root)?;
    let catalog = Store::new(home.clone());
    catalog.add_as(&root, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&home)?;
    let chats = sessions.chats()?;
    let chat = chats.create(&root, Provider::Claude)?;
    let other = chats.create(&root, Provider::Claude)?;
    let approval_only = chats.create(&root, Provider::Gemini)?;
    let db = Connection::open(home.join("sessions/chats.sqlite3"))?;
    let prefix = format!("{}🙂 **", "x".repeat(80 * 1024));
    let old = turn(
        &db,
        chat,
        "unshared-prompt-674f",
        &format!("{prefix}정답** case-answer-c671"),
    )?;
    turn(&db, other, "정답", "정답")?;
    let middle = turn(&db, chat, "another", "[shown](not-indexed-98fd)")?;
    let newest = turn(&db, chat, "정답", "it’s")?;
    chats.queue_add(chat, "정답 draft-secret-3ce4".into())?;
    let link = home.join("runtime");
    let mobile = home.join("mobile");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--share-agent-chat", Path::new(&chat.to_string())),
            (
                "--answer-agent-approval",
                Path::new(&approval_only.to_string()),
            ),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let query = json!({"sessionId":chat,"query":"정답"});
    for denied in [other, approval_only] {
        assert_eq!(
            peer.call(FIND, json!({"sessionId":denied,"query":"정답"}))
                .await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        phone.call(FIND, query.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let request = RuntimeRequest::Chat(Box::new(Request {
        chat,
        command: Chat::Find {
            query: "정답".into(),
            range: Some(FindRange {
                from: 0,
                to: newest,
            }),
            limit: Some(2),
            anchor: Some(newest),
            index: Some(0),
            first_only: false,
            fold_search_variants: true,
            before: None,
        },
    }));
    let first = inspect(Offer::read_file(&link)?, request).await?["result"].clone();
    assert_eq!(first["totalMatches"], 2, "{first}");
    assert_eq!(first["complete"], true);
    assert_eq!(first["nextBefore"], middle);
    assert_eq!(first["before"], 1);
    assert_eq!(first["covered"][0]["turn"], middle);
    for secret in [
        "정답",
        "unshared-prompt-674f",
        "case-answer-c671",
        "draft-secret-3ce4",
        "not-indexed-98fd",
    ] {
        assert!(!first.to_string().contains(secret));
    }
    let hit = &first["match"];
    assert_eq!(hit["part"], "answer");
    assert_eq!(hit["turn"], old);
    assert_eq!(hit["offset"], prefix.len());
    assert_eq!(hit["startUtf16"], prefix.encode_utf16().count());
    let history = result(
        &mut peer,
        "agentSession.history",
        json!({"sessionId":chat,"before":hit["historyBefore"],"limit":1}),
    )
    .await?;
    assert_eq!(history["turns"][0]["answerItemId"], hit["itemId"]);
    assert!(
        !history["turns"][0]["answer"]
            .as_str()
            .unwrap()
            .contains("정답")
    );
    let item = result(
        &mut peer,
        "agentSession.item",
        json!({"sessionId":chat,"turn":hit["turn"],"part":hit["part"],"offset":hit["offset"]}),
    )
    .await?;
    assert!(item["text"].as_str().unwrap().starts_with("정답"));
    let previous = result(
        &mut peer,
        FIND,
        json!({"sessionId":chat,"query":"정답","before":first["nextBefore"],"limit":2}),
    )
    .await?;
    assert_eq!(previous["covered"][1]["itemId"], hit["itemId"]);
    assert!(previous["nextBefore"].is_null());
    let fast = result(
        &mut peer,
        FIND,
        json!({"sessionId":chat,"query":"정답","anchor":middle,"firstOnly":true}),
    )
    .await?;
    assert_eq!(fast["match"]["turn"], newest);
    assert_eq!(fast["match"]["index"], -1);
    assert_eq!(fast["complete"], false);
    let variant = result(
        &mut peer,
        FIND,
        json!({"sessionId":chat,"query":"it's","foldSearchVariants":true}),
    )
    .await?;
    assert_eq!(variant["totalMatches"], 1);
    for bad in [
        json!({"query":""}),
        json!({"query":"가".repeat(683)}),
        json!({"limit":0}),
        json!({"limit":101}),
        json!({"index":-1}),
        json!({"before":0}),
        json!({"firstOnly":false}),
        json!({"anchor":null}),
        json!({"range":{"from":5,"to":2}}),
        json!({"range":{"from":0,"to":9,"extra":true}}),
        json!({"includeSteps":true}),
        json!({"sessionIds":[other]}),
    ] {
        let mut params = query.clone();
        params
            .as_object_mut()
            .unwrap()
            .extend(bad.as_object().unwrap().clone());
        assert_eq!(
            peer.call(FIND, params.clone()).await?["error"]["code"],
            "invalid_params",
            "{params}"
        );
    }
    assert!(sessions.list()?.is_empty());
    assert_eq!(chats.queue_list(chat)?.len(), 1);
    catalog.remove(&root)?;
    catalog.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(FIND, query).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn chat_find_rechecks_account_and_chat_identity_and_fails_closed_on_read_errors() -> Result<()>
{
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("work");
    fs::create_dir(&root)?;
    Store::new(home.clone()).add_as(&root, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&home)?.chats()?;
    chats.add_account(Provider::Codex, "approved", None)?;
    let named = chats.create_with_account(&root, Provider::Codex, Some("approved"))?;
    let other = chats.create(&root, Provider::Codex)?;
    let db = Connection::open(home.join("sessions/chats.sqlite3"))?;
    turn(&db, named, "account-note", "")?;
    let n = turn(&db, other, "account-note", "")?;
    let runtime = home.join("runtime");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &runtime,
        None,
        false,
        &[
            ("--share-agent-chat", Path::new(&named.to_string())),
            ("--share-agent-chat", Path::new(&other.to_string())),
        ],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let params = |id| json!({"sessionId":id,"query":"account-note"});
    assert_eq!(
        result(&mut peer, FIND, params(named)).await?["totalMatches"],
        1
    );
    let mut continuation = result(
        &mut peer,
        "agentSession.commands",
        json!({"sessionId":named}),
    )
    .await?["continuation"]
        .clone();
    continuation["sessionId"] = json!(named);
    assert_eq!(
        result(
            &mut peer,
            "agentSession.continuationContext",
            continuation.clone()
        )
        .await?["status"],
        "current"
    );
    chats.remove_account(Provider::Codex, "approved")?;
    chats.add_account(Provider::Codex, "approved", None)?;
    db.execute("UPDATE chat_provider_accounts SET account=(SELECT max(id) FROM provider_accounts) WHERE chat=?",[named.to_string()])?;
    assert_eq!(
        peer.call(FIND, params(named)).await?["error"]["code"],
        "permission_denied"
    );
    for (method, body) in [
        ("agentSession.continuationContext", continuation),
        (
            "agentSession.earlierOperations",
            json!({"sessionId":named,"operationIds":[Uuid::new_v4()],"beforeSequence":100}),
        ),
        (
            "agentSession.sendRecorded",
            json!({"sessionId":named,"clientMessageId":Uuid::new_v4()}),
        ),
    ] {
        assert_eq!(
            peer.call(method, body).await?["error"]["code"],
            "permission_denied",
            "{method}"
        );
    }
    db.execute(
        "UPDATE turns SET prompt=CAST(X'ff' AS TEXT) WHERE number=?",
        [n],
    )?;
    let failure = peer.call(FIND, params(other)).await?;
    assert_eq!(failure["error"]["code"], "chat_unavailable");
    assert!(failure.get("result").is_none_or(Value::is_null));
    db.execute(
        "UPDATE chats SET created=created+1 WHERE id=?",
        [other.to_string()],
    )?;
    assert_eq!(
        peer.call(FIND, params(other)).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
