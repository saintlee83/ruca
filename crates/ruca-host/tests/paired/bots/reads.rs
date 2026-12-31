use super::*;
use rusqlite::{Connection, params};

#[tokio::test]
async fn activity_links_and_memory_tidy_up_use_independent_read_grants() -> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let sessions = ruca_sessions::Store::at(&profile)?;
    let chats = sessions.chats()?;
    let bot = register(&chats, temp.path(), "Board")?;
    let memory = register(&chats, temp.path(), "Memory")?;
    let private = register(&chats, temp.path(), "Hidden")?;
    let thread = chats.open_bot_thread(bot, "Planning")?;
    let other = chats.open_bot_thread(private, "private thread")?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let worker = Uuid::new_v4();
    db.execute(
        "INSERT INTO turns(chat,session,prompt,answer,error,state,created,finished)
        VALUES(?,?,'private prompt','private text','private error','completed',1,2)",
        params![thread.to_string(), worker.to_string()],
    )?;
    db.execute(
        "INSERT INTO chat_asks(item,chat,session,created,label,state)
        VALUES('local',?,?,1,'private question','pending')",
        params![thread.to_string(), worker.to_string()],
    )?;
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--share-bot-board", Path::new(&bot.to_string())),
            ("--share-bot-memory", Path::new(&memory.to_string())),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let open = "bots.chats.open";
    let tidy = "bots.tidyUp.get";
    let command = RuntimeRequest::Bot(Box::new(Bot::OpenChat {
        bot_id: bot,
        chat_id: thread,
    }));
    let opened = inspect(Offer::read_file(&link)?, command).await?;
    let row = &opened["result"];
    assert_eq!(row["sessionId"], json!(thread));
    assert_eq!(row["chatId"], json!(thread));
    assert_eq!(row["title"], "Planning");
    assert_eq!(row["bot"], "Board");
    assert_eq!(row["focused"], false);
    assert_eq!(row["unseen"], true);
    assert_eq!(row["state"], "completed");
    assert!(!row.to_string().contains("private"));
    assert!(!row.to_string().contains(&worker.to_string()));
    let unseen = result(&mut peer, "bots.chats.unseen", json!({"botId":bot})).await?;
    assert_eq!(unseen["entries"][0]["version"], row["version"]);
    let on_board = json!({"botId":bot,"chatId":thread});
    let history = json!({"botId":memory});
    for (method, args) in [(open, on_board.clone()), (tidy, history.clone())] {
        assert_eq!(
            phone.call(method, args).await?["error"]["code"],
            "permission_denied"
        );
    }
    for (method, args) in [
        (open, json!({"botId":bot,"chatId":other})),
        (open, json!({"botId":memory,"chatId":thread})),
        (open, json!({"botId":bot,"chatId":Uuid::new_v4()})),
        (tidy, json!({"botId":bot})),
        (tidy, json!({"botId":private})),
        ("agentSession.history", json!({"sessionId":thread})),
        (
            "bots.chats.seen",
            json!({"botId":bot,"sessionId":thread,"version":row["version"]}),
        ),
    ] {
        let refused = peer.call(method, args).await?;
        assert_eq!(refused["error"]["code"], "permission_denied", "{refused}");
        assert!(!refused.to_string().contains("private"));
    }
    for (method, args) in [
        (open, json!({"botId":bot,"chatId":thread,"focus":true})),
        (tidy, json!({"botId":memory,"on":true})),
    ] {
        assert_eq!(
            peer.call(method, args).await?["error"]["code"],
            "invalid_params"
        );
    }
    let first = result(&mut peer, tidy, history.clone()).await?;
    assert_eq!(first["tidyUp"]["setting"]["on"], false);
    assert!(first["tidyUp"]["last"].is_null());
    assert!(first["tidyUp"]["error"].is_null());
    let change = chats.edit_memory(memory, None, Some("private fact"), None)?;
    let next = chats.edit_memory(
        memory,
        Some("private fact"),
        Some("private revision"),
        Some(change.sequence),
    )?;
    db.execute(
        "INSERT INTO bot_tidy_ups(bot,started,ended,error,tidied,first,last,undone)
        VALUES(?,101,102,'private local path',102,?,?,1)",
        params![memory.to_string(), change.sequence, next.sequence],
    )?;
    let command = RuntimeRequest::Bot(Box::new(Bot::TidyUp { bot_id: memory }));
    let view = inspect(Offer::read_file(&link)?, command).await?;
    let status = &view["result"]["tidyUp"];
    assert_eq!(status["last"]["undone"], true);
    assert_eq!(status["last"]["rowId"], change.sequence.to_string());
    assert_eq!(
        status["last"]["retainedChanges"],
        json!({"added":1,"revised":1,"removed":0})
    );
    assert!(status["error"].is_string());
    assert!(!view.to_string().contains("private"));
    assert!(!chats.tidy_up(memory)?.on);
    assert_eq!(chats.bot_threads(bot, None, 100)?.len(), 1);
    assert!(sessions.list()?.is_empty());
    Ok(())
}
