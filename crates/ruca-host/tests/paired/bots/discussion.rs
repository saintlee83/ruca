use super::*;
use rusqlite::params;

// A detached member's final result, with no live bot or provider process.
fn delivery(
    profile: &Path,
    chats: &Chats,
    group: Uuid,
    thread: Uuid,
    bot: Uuid,
) -> Result<(Uuid, Uuid)> {
    let chat = chats.create(profile.parent().unwrap(), Provider::Claude)?;
    let operation = Uuid::new_v4();
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let tx = db.unchecked_transaction()?;
    assert_eq!(
        tx.execute(
            "INSERT INTO bot_group_chats(room,g,bot,generation,chat)
         SELECT ?1,g,bot,generation,?2 FROM bot_group_members WHERE g=?3 AND bot=?4",
            params![
                thread.to_string(),
                chat.to_string(),
                group.to_string(),
                bot.to_string()
            ],
        )?,
        1
    );
    tx.execute(
        "INSERT INTO bot_group_posts(request,g,room,revision,audience,body,at)
         VALUES(?,?,?,1,'\"all\"','Public owner message',1)",
        params![
            Uuid::new_v4().to_string(),
            group.to_string(),
            thread.to_string()
        ],
    )?;
    let post = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO turns(chat,session,prompt,state,created,finished,answer,error)
         VALUES(?,?,'PRIVATE_CONTEXT','completed',2,3,?,'PRIVATE_ERROR')",
        params![
            chat.to_string(),
            operation.to_string(),
            format!("{}VISIBLE_TAIL", "a".repeat(9000))
        ],
    )?;
    tx.execute(
        "INSERT INTO bot_group_deliveries VALUES(?,?,?,?)",
        params![
            post,
            bot.to_string(),
            chat.to_string(),
            tx.last_insert_rowid()
        ],
    )?;
    tx.commit()?;
    Ok((operation, chat))
}

#[tokio::test]
async fn existing_board_and_annotation_grants_do_not_disclose_new_details_or_rename() -> Result<()>
{
    let temp = tempdir()?;
    let home = temp.path().join("profile");
    let chats = ruca_sessions::Store::at(&home)?.chats()?;
    let bot = register(&chats, temp.path(), "Reader")?;
    let group = chats.create_group("Team", &[bot])?.id.parse()?;
    let thread = chats.new_group_room(group, "Plan")?;
    let (operation, _) = delivery(&home, &chats, group, thread, bot)?;
    let link = home.join("runtime");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[
            ("--share-bot-board", Path::new(&bot.to_string())),
            ("--annotate-bot-group", Path::new(&group.to_string())),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let caps = result(&mut peer, "status.get", json!({})).await?["capabilities"].clone();
    for cap in [
        ruca_remote::bots::CHAT_TREE,
        ruca_remote::bots::TURN_ROWS,
        ruca_remote::bots::RENAME_THREAD,
    ] {
        assert!(!caps.as_array().unwrap().contains(&json!(cap)));
    }
    let shown = result(
        &mut peer,
        "bots.groups.read",
        json!({"groupId":group,"thread":thread}),
    )
    .await?;
    assert!(shown["posts"][0]["replies"][0]["truncated"] == true);
    assert!(
        !shown.to_string().contains("operationId") && !shown.to_string().contains("VISIBLE_TAIL")
    );
    let threads = result(
        &mut peer,
        "ruca.bots.groups.threads",
        json!({"groupId":group}),
    )
    .await?;
    assert!(!threads.to_string().contains("revision"));
    for (method, params) in [
        (
            "bots.groups.renameThread",
            json!({"groupId":group,"threadId":thread,"title":"Unapproved"}),
        ),
        (
            "bots.groups.turnRows",
            json!({"groupId":group,"threadId":thread,"operationId":operation}),
        ),
        ("bots.chatTree", json!({"botId":bot})),
    ] {
        assert_eq!(
            peer.call(method, params).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(chats.group_thread(group, thread)?.title, "Plan");
    Ok(())
}

#[tokio::test]
async fn explicit_thread_and_turn_grants_preserve_room_scope_and_title_versions_on_restart()
-> Result<()> {
    let temp = tempdir()?;
    let home = temp.path().join("profile");
    let chats = ruca_sessions::Store::at(&home)?.chats()?;
    let bot = register(&chats, temp.path(), "Writer")?;
    let group = chats.create_group("Team", &[bot])?.id.parse()?;
    let thread = chats.new_group_room(group, "Plan")?;
    let other = chats.new_group_room(group, "Nearby")?;
    let (operation, _) = delivery(&home, &chats, group, thread, bot)?;
    let (foreign, _) = delivery(&home, &chats, group, other, bot)?;
    let build = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        cmd.arg("--annotate-bot-group")
            .arg(group.to_string())
            .arg("--share-bot-group-turns")
            .arg(group.to_string())
            .arg("--rename-bot-group-thread")
            .arg(group.to_string())
            .arg(thread.to_string());
        cmd
    };
    let rename = "bots.groups.renameThread";
    let read = "bots.groups.turnRows";
    let args = json!({"groupId":group,"threadId":thread,"operationId":operation});
    let title = json!({"groupId":group,"threadId":thread,"title":"Revised","expectedRevision":1});
    {
        let link = home.join("runtime");
        let mobile = home.join("mobile");
        let _host = start_command(build(), &home, "127.0.0.1:0", &link, Some(&mobile), &[])?;
        let mut peer = Peer::open(&link).await?;
        let mut phone = Peer::authenticate(
            ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
            false,
        )
        .await?;
        assert_eq!(
            phone.call(rename, title.clone()).await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            phone.call(read, args.clone()).await?["error"]["code"],
            "permission_denied"
        );
        let view = result(
            &mut peer,
            "bots.groups.read",
            json!({"groupId":group,"thread":thread}),
        )
        .await?;
        assert_eq!(
            view["posts"][0]["replies"][0]["operationId"],
            json!(operation)
        );
        let changed = inspect(
            Offer::read_file(&link)?,
            RuntimeRequest::Bot(Box::new(Bot::RenameThread {
                group_id: group,
                thread_id: thread,
                title: "Revised".into(),
                expected_revision: None,
            })),
        )
        .await?["result"]
            .clone();
        assert_eq!(changed["thread"]["title"], "Revised");
        assert_eq!(changed["group"]["revision"], 1);
        assert_eq!(changed["thread"]["revision"], 2);
        assert_eq!(
            peer.call(
                rename,
                json!({"groupId":group,"threadId":thread,"title":"Stale"})
            )
            .await?["error"]["code"],
            "bot_change_invalid"
        );
        for wrong in [group, other] {
            assert_eq!(
                peer.call(
                    rename,
                    json!({"groupId":group,"threadId":wrong,"title":"Wrong"})
                )
                .await?["error"]["code"],
                "permission_denied"
            );
        }
        let history = inspect(
            Offer::read_file(&link)?,
            RuntimeRequest::Bot(Box::new(Bot::TurnRows {
                group_id: group,
                thread_id: Some(thread),
                operation_id: operation,
                after: None,
                limit: 2,
            })),
        )
        .await?["result"]
            .clone();
        assert_eq!(history["nextAfter"], 2);
        let mut second = args.clone();
        second["after"] = history["nextAfter"].clone();
        let page = result(&mut peer, read, second).await?;
        assert!(page.to_string().contains("VISIBLE_TAIL"));
        assert!(!page.to_string().contains("PRIVATE") && !history.to_string().contains("PRIVATE"));
        assert_eq!(
            result(
                &mut peer,
                read,
                json!({"groupId":group,"threadId":thread,"operationId":foreign})
            )
            .await?["items"],
            json!([])
        );
        let mut forged = args.clone();
        forged["sessionId"] = json!(Uuid::new_v4());
        assert_eq!(
            peer.call(read, forged).await?["error"]["code"],
            "invalid_params"
        );
        let mut large = args.clone();
        large["limit"] = json!(51);
        assert_eq!(
            peer.call(read, large).await?["error"]["code"],
            "bot_change_invalid"
        );
    }
    let link = home.join("restart");
    let _host = start_command(build(), &home, "127.0.0.1:0", &link, None, &[])?;
    let mut peer = Peer::open(&link).await?;
    assert_eq!(result(&mut peer, rename, title).await?["replayed"], true);
    assert_eq!(result(&mut peer, read, args).await?["botId"], json!(bot));
    assert_eq!(chats.group_thread(group, other)?.title, "Nearby");
    Ok(())
}

#[tokio::test]
async fn a_tree_grant_exposes_only_one_bots_rows_and_does_not_imply_board_rights() -> Result<()> {
    let temp = tempdir()?;
    let home = temp.path().join("profile");
    let chats = ruca_sessions::Store::at(&home)?.chats()?;
    let bot = register(&chats, temp.path(), "Twin")?;
    let other = register(&chats, temp.path(), "Twin")?;
    let private = chats.open_bot_thread(other, "PRIVATE")?;
    let session = chats.open_bot_thread(bot, "home")?;
    let group = chats.create_group("Room", &[bot])?.id.parse()?;
    let (_, room) = delivery(&home, &chats, group, group, bot)?;
    let link = home.join("runtime");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-bot-tree", Path::new(&bot.to_string()))],
    )?;
    let mut peer = Peer::open(&link).await?;
    let tree = inspect(
        Offer::read_file(&link)?,
        RuntimeRequest::Bot(Box::new(Bot::ChatTree {
            bot_id: bot,
            chat_id: None,
            after: None,
            limit: 10,
            finished_after: None,
            running_after: None,
        })),
    )
    .await?["result"]
        .clone();
    assert_eq!(tree["chats"].as_array().unwrap().len(), 1);
    assert_eq!(tree["chats"][0]["chatId"], json!(session));
    assert_eq!(tree["chats"][0]["origin"], "home");
    assert!(!tree.to_string().contains("PRIVATE"));
    for (method, params) in [
        ("bots.chatTree", json!({"botId":other})),
        ("bots.chatTree", json!({"botId":bot,"chatId":room})),
        ("bots.chatTree", json!({"botId":bot,"chatId":private})),
        ("bots.list", json!({})),
        ("bots.chats", json!({"botId":bot})),
        (
            "bots.chats.seen",
            json!({"botId":bot,"sessionId":session,"version":"0/idle/0"}),
        ),
    ] {
        assert_eq!(
            peer.call(method, params).await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}
