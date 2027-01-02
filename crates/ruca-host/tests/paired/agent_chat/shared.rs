use super::*;
use ruca_remote::agent_chat::Part;
use rusqlite::{Connection, params};

const LIST: &str = "ruca.agentSession.sharedChats";
const OWNER: &str = "agentSession.handoffStatus";
const MCP: &str = "agentSession.mcp";
const READ: &str = "ruca.agentSession.readTurn";

fn request(chat: Uuid, command: Chat) -> RuntimeRequest {
    RuntimeRequest::Chat(Box::new(Request { chat, command }))
}

#[tokio::test]
async fn shared_chat_status_and_saved_mcp_require_the_exact_original_approvals() -> Result<()> {
    let temp = tempdir()?;
    let root = temp.path().join("work");
    let profile = temp.path().join("profile");
    fs::create_dir(&root)?;
    let store = Store::new(profile.clone());
    store.add_as(&root, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&profile)?;
    let chats = sessions.chats()?;
    let chat = chats.create(&root, Provider::Codex)?;
    let ordinary = chats.create(&root, Provider::Claude)?;
    let hidden = chats.create(&root, Provider::Codex)?;
    let approval = chats.create(&root, Provider::Gemini)?;
    let bot = super::super::bots::register(&chats, &root, "some bot")?;
    let managed = chats.open_bot_thread(bot, "Automated")?;
    chats.change_title(
        chat,
        0,
        ruca_sessions::chat::titles::Change::Rename("Status check".into()),
    )?;
    chats.queue_add(chat, "draft-secret".into())?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let worker = Uuid::new_v4();
    db.execute("INSERT INTO turns(chat,session,prompt,answer,error,state,created) VALUES(?,?,'sensitive request','sensitive response','private diagnostic','running',1)",
        params![chat.to_string(),worker.to_string()])?;
    let turn = db.last_insert_rowid() as u64;
    let runtime = profile.join("runtime");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        false,
        &[
            ("--share-agent-chat", Path::new(&chat.to_string())),
            ("--share-agent-chat", Path::new(&ordinary.to_string())),
            ("--share-agent-chat", Path::new(&managed.to_string())),
            ("--answer-agent-approval", Path::new(&approval.to_string())),
            ("--share-chat-mcp-status", Path::new(&chat.to_string())),
        ],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let read_status = |id| json!({"sessionId":id,"operation":{"action":"status"}});
    let base = json!({"sessionId":chat});
    let revision = || db.query_row("PRAGMA data_version", [], |r| r.get::<_, u64>(0));
    let before = revision()?;
    let list = inspect(Offer::read_file(&runtime)?, RuntimeRequest::ChatList).await?;
    let rows = list["result"]["chats"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let first = rows.iter().find(|r| r["sessionId"] == json!(chat)).unwrap();
    assert_eq!(first["title"], "Status check");
    assert_eq!(first["latest"], json!({"turn":turn,"state":"running"}));
    assert!(
        first["worktreeId"]
            .as_str()
            .unwrap()
            .starts_with("worktree-")
    );
    let status = inspect(
        Offer::read_file(&runtime)?,
        request(chat, Chat::HandoffStatus {}),
    )
    .await?;
    let owner = &status["result"];
    for field in [
        "sessionId",
        "createdMs",
        "worktreeId",
        "latest",
        "title",
        "provider",
    ] {
        assert_eq!(owner[field], first[field]);
    }
    assert_eq!(owner["owner"], "native");
    assert_eq!(owner["phase"], "idle");
    assert_eq!(owner["mcpStatus"], true);
    assert!(owner["turns"][0]["version"].is_null());
    assert_eq!(owner["turns"][0]["answer"], false);
    assert_eq!(
        result(&mut peer, OWNER, json!({"sessionId":ordinary})).await?["mcpStatus"],
        false
    );
    let none = inspect(
        Offer::read_file(&runtime)?,
        request(
            chat,
            Chat::McpStatus {
                operation: Default::default(),
            },
        ),
    )
    .await?;
    assert_eq!(none["result"]["reported"], false);
    assert_eq!(none["result"]["servers"], json!([]));
    for response in [&list, &status, &none] {
        let text = response["result"].to_string();
        for secret in [
            "sensitive",
            "private diagnostic",
            "draft-secret",
            root.to_str().unwrap(),
            &worker.to_string(),
            &hidden.to_string(),
            &managed.to_string(),
        ] {
            assert!(!text.contains(secret));
        }
    }
    // An old, apparently running row without a real PTY would have been
    // reconciled by the old history path. This read cannot settle it.
    assert_eq!(revision()?, before);
    assert!(sessions.list()?.is_empty());
    for (method, body) in [
        (LIST, json!({})),
        (OWNER, base.clone()),
        (MCP, read_status(chat)),
    ] {
        assert_eq!(
            phone.call(method, body).await?["error"]["code"],
            "permission_denied"
        );
    }
    for id in [hidden, managed, approval] {
        assert_eq!(
            peer.call(OWNER, json!({"sessionId":id})).await?["error"]["code"],
            "permission_denied"
        );
    }
    for id in [hidden, managed, approval, ordinary] {
        assert_eq!(
            peer.call(MCP, read_status(id)).await?["error"]["code"],
            "permission_denied"
        );
    }
    for operation in [
        json!({"action":"signIn"}),
        json!({"action":"finishSignIn"}),
        json!({"action":"reconnect"}),
        json!({"action":"toggle","enabled":true}),
        json!({"action":"status","server":"extra"}),
        json!(["status"]),
        Value::Null,
    ] {
        assert_eq!(
            peer.call(MCP, json!({"sessionId":chat,"operation":operation}))
                .await?["error"]["code"],
            "invalid_params"
        );
    }
    assert_eq!(
        peer.call(LIST, json!({"includePreview":true})).await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        peer.call(OWNER, json!({"sessionId":chat,"start":true}))
            .await?["error"]["code"],
        "invalid_params"
    );

    let save = |reports: Value| {
        db.execute(
            "INSERT OR REPLACE INTO chat_mcp_servers(chat,turn,servers) VALUES(?,?,?)",
            params![chat.to_string(), worker.to_string(), reports.to_string()],
        )
    };
    save(json!([]))?;
    let empty = result(&mut peer, MCP, read_status(chat)).await?;
    assert_eq!(empty["reported"], true);
    assert_eq!(empty["servers"], json!([]));
    save(json!([
        {"status":"Used","name":"private-service","source":"user-name","tools":52},
        {"status":"Connected","name":"https://fixture.invalid/secret","error":"private diagnostic"},
        {"status":"NeedsSignIn","name":"auth-secret"}
    ]))?;
    let statuses = result(&mut peer, MCP, read_status(chat)).await?;
    let rows = &statuses["servers"];
    assert_eq!(statuses["runtimeChecked"], false);
    assert_eq!(statuses["latest"], owner["latest"]);
    assert_eq!(rows[0]["status"], "unreported");
    assert_eq!(rows[0]["used"], true);
    assert_eq!(rows[1]["status"], "connected");
    assert_eq!(rows[2]["status"], "needs-auth");
    for (index, row) in rows.as_array().unwrap().iter().enumerate() {
        assert_eq!(row["name"], format!("Server {}", index + 1));
        for flag in ["canSignIn", "canReconnect", "canToggle"] {
            assert_eq!(row[flag], false);
        }
        for key in ["source", "error", "toolCount"] {
            assert!(row[key].is_null());
        }
    }
    for hidden in ["secret", "fixture.invalid", "private", "user-name"] {
        assert!(!statuses.to_string().contains(hidden));
    }
    db.execute(
        "UPDATE turns SET session=? WHERE number=?",
        params![Uuid::new_v4().to_string(), turn],
    )?;
    assert_eq!(
        result(&mut peer, MCP, read_status(chat)).await?["reported"],
        false
    );
    db.execute(
        "UPDATE chats SET created=created+1 WHERE id=?",
        [chat.to_string()],
    )?;
    assert_eq!(
        peer.call(OWNER, base.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(MCP, read_status(chat)).await?["error"]["code"],
        "permission_denied"
    );
    let remaining = result(&mut peer, LIST, json!({})).await?;
    assert_eq!(remaining["chats"].as_array().unwrap().len(), 1);
    assert_eq!(remaining["chats"][0]["sessionId"], json!(ordinary));
    store.remove(&root)?;
    store.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        result(&mut peer, LIST, json!({})).await?["chats"],
        json!([])
    );
    assert_eq!(
        peer.call(OWNER, json!({"sessionId":ordinary})).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn a_selected_turn_never_follows_a_reused_number_or_reads_the_wrong_context() -> Result<()> {
    use ruca_sessions::chat::mentions::{Mention, Target, notes};
    let temp = tempdir()?;
    let root = temp.path().join("work");
    let profile = temp.path().join("profile");
    fs::create_dir(&root)?;
    Store::new(profile.clone()).add_as(&root, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    chats.add_account(Provider::Codex, "private-account", None)?;
    let chat = chats.create_with_account(&root, Provider::Codex, Some("private-account"))?;
    let sibling = chats.create(&root, Provider::Codex)?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let add = |id: Uuid, prompt: &str, answer: &str| -> Result<u64> {
        db.execute("INSERT INTO turns(chat,session,prompt,answer,state,created,finished,error) VALUES(?,?,?,?,'completed',1,3,'private failure')",
            params![id.to_string(),Uuid::new_v4().to_string(),prompt,answer])?;
        Ok(db.last_insert_rowid() as u64)
    };
    let mention = Mention::new("Parser", Target::Chat(sibling), "ruca-session").unwrap();
    let prompt = "Ask @\"Parser\"";
    let full = format!("{prompt}{}", notes(&[mention]));
    let prefix = "x".repeat(4095);
    let number = add(chat, &full, &format!("{prefix}한글"))?;
    let other = add(sibling, "other", "hidden")?;
    add(chat, "second question", "second answer")?;
    let runtime = profile.join("runtime");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &runtime,
        None,
        false,
        &[
            ("--share-agent-chat", Path::new(&chat.to_string())),
            ("--share-agent-chat", Path::new(&sibling.to_string())),
            ("--share-chat-mcp-status", Path::new(&chat.to_string())),
        ],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let base = json!({"sessionId":chat});
    let status = result(&mut peer, OWNER, base.clone()).await?;
    assert_eq!(status["turns"].as_array().unwrap().len(), 2);
    assert_eq!(status["turns"][0]["turn"], number);
    assert_eq!(status["turns"][0]["prompt"], true);
    for secret in [
        "Parser",
        "second answer",
        "private failure",
        "private-account",
        "hidden",
    ] {
        assert!(!status.to_string().contains(secret));
    }
    let version = status["turns"][0]["version"].as_str().unwrap();
    let first = inspect(
        Offer::read_file(&runtime)?,
        request(
            chat,
            Chat::ReadTurn {
                turn: number,
                part: Part::Answer,
                version: version.into(),
                content_version: None,
                offset: 0,
            },
        ),
    )
    .await?;
    assert_eq!(
        first["result"]["page"],
        json!({"text":prefix,"offset":0,"next":4095,"more":true})
    );
    let mut read =
        json!({"sessionId":chat,"turn":number,"part":"answer","offset":4095,"version":version});
    assert_eq!(
        peer.call(READ, read.clone()).await?["error"]["code"],
        "invalid_params"
    );
    let content = first["result"]["contentVersion"].as_str().unwrap();
    assert_eq!(content.len(), 64);
    read["contentVersion"] = json!(content);
    let last = result(&mut peer, READ, read.clone()).await?;
    assert_eq!(last["contentVersion"], content);
    assert_eq!(
        last["page"],
        json!({"text":"한글","offset":4095,"next":4101,"more":false})
    );
    for field in [
        "latest",
        "createdMs",
        "cursor",
        "worktreeId",
        "sessionId",
        "provider",
    ] {
        assert_eq!(last[field], status[field]);
    }
    for (key, value) in [
        ("offset", json!(4096)),
        ("part", json!("steps")),
        ("version", json!("invalid")),
        ("contentVersion", json!("invalid")),
        ("includeTools", json!(true)),
    ] {
        let mut invalid = read.clone();
        invalid[key] = value;
        assert_eq!(
            peer.call(READ, invalid).await?["error"]["code"],
            "invalid_params"
        );
    }
    let replacement = format!("{prefix}다른");
    db.execute(
        "UPDATE turns SET answer=? WHERE number=?",
        params![replacement, number],
    )?;
    for position in [4095, 0] {
        let mut stale = read.clone();
        stale["offset"] = json!(position);
        assert_eq!(
            peer.call(READ, stale).await?["error"]["code"],
            "permission_denied"
        );
    }
    read["part"] = json!("prompt");
    read["offset"] = json!(0);
    assert_eq!(
        peer.call(READ, read.clone()).await?["error"]["code"],
        "permission_denied"
    );
    read.as_object_mut().unwrap().remove("contentVersion");
    let selected = result(&mut peer, READ, read.clone()).await?;
    assert_ne!(selected["contentVersion"], content);
    read["contentVersion"] = selected["contentVersion"].clone();
    assert_eq!(selected["page"]["text"], prompt);
    assert!(!selected.to_string().contains("ruca-session"));
    for (key, value) in [
        ("turn", json!(other)),
        ("sessionId", json!(sibling)),
        ("version", json!("0".repeat(64))),
    ] {
        let mut wrong = read.clone();
        wrong[key] = value;
        assert_eq!(
            peer.call(READ, wrong).await?["error"]["code"],
            "permission_denied"
        );
    }
    // The newest row is unchanged. The selected earlier session is not.
    db.execute(
        "UPDATE turns SET session=? WHERE number=?",
        params![Uuid::new_v4().to_string(), number],
    )?;
    assert_eq!(
        peer.call(READ, read.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let revised = result(&mut peer, OWNER, base.clone()).await?;
    read["version"] = revised["turns"][0]["version"].clone();
    read.as_object_mut().unwrap().remove("contentVersion");
    db.execute_batch("CREATE TABLE IF NOT EXISTS chat_context_clears(request TEXT PRIMARY KEY,chat TEXT NOT NULL,version TEXT NOT NULL,after_turn INTEGER NOT NULL,UNIQUE(chat,after_turn));")?;
    db.execute(
        "INSERT INTO chat_context_clears(request,chat,version,after_turn) VALUES(?,?,'reset',?)",
        params![Uuid::new_v4().to_string(), chat.to_string(), number],
    )?;
    assert_eq!(
        peer.call(READ, read).await?["error"]["code"],
        "permission_denied"
    );
    let current = result(&mut peer, OWNER, base.clone()).await?;
    assert_eq!(current["turns"].as_array().unwrap().len(), 1);
    chats.remove_account(Provider::Codex, "private-account")?;
    chats.add_account(Provider::Codex, "private-account", None)?;
    assert_eq!(
        peer.call(OWNER, base).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(
            MCP,
            json!({"sessionId":chat,"operation":{"action":"status"}})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    let remain = result(&mut peer, LIST, json!({})).await?;
    assert_eq!(remain["chats"].as_array().unwrap().len(), 1);
    assert_eq!(remain["chats"][0]["sessionId"], json!(sibling));
    Ok(())
}
