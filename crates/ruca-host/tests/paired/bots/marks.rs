use super::*;
use ruca_sessions::chat::items::{Change, Status};

const MARK: &str = "bots.items.owner.mark";
const BOARD: &str = "bots.items.owner.list";

fn ask(chats: &Chats, bot: Uuid, title: &str) -> Result<u64> {
    let number = chats
        .change_item(
            bot,
            Uuid::new_v4(),
            None,
            Change::Add {
                chat: None,
                title: title.into(),
                description: "PRIVATE_BODY".into(),
                done_means: String::new(),
                status: Status::Planned,
            },
        )?
        .number;
    chats.change_item(
        bot,
        Uuid::new_v4(),
        Some(1),
        Change::Set {
            number,
            title: None,
            description: None,
            done_means: None,
            note: None,
            reason: None,
            status: Some(Status::NeedsYou),
        },
    )?;
    Ok(number)
}

#[tokio::test]
async fn marks_require_a_separate_grant_and_do_not_allow_edits_or_change_the_item() -> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let markable = register(&chats, temp.path(), "Triage")?;
    let editor = register(&chats, temp.path(), "Editor")?;
    let first = ask(&chats, markable, "Review platform")?;
    let other = ask(&chats, editor, "Other")?;
    let initial = chats.owner_item(markable, first, None, 10)?;
    let runtime = profile.join("runtime");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        false,
        &[
            ("--share-bot-board", Path::new(&markable.to_string())),
            ("--mark-bot-items", Path::new(&markable.to_string())),
            ("--edit-bot-board", Path::new(&editor.to_string())),
        ],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let start = result(&mut peer, BOARD, json!({"botId":markable})).await?;
    assert_eq!(start["items"][0]["uid"], first.to_string());
    assert_eq!(start["items"][0]["othersLastEventId"], "e2");
    assert_eq!(start["items"][0]["unread"], true);
    let clear = json!({"botId":markable,"marks":{(first.to_string()):{"cleared":2}}});
    assert_eq!(
        phone.call(MARK, clear.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(MARK, json!({"botId":editor,"marks":{}})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(
            MARK,
            json!({"botId":markable,
        "marks":{(first.to_string()):{"seen":2},(other.to_string()):{"cleared":2}}})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        result(&mut peer, BOARD, json!({"botId":markable})).await?,
        start
    );
    assert_eq!(
        peer.call(
            "bots.items.add",
            json!({"botId":markable,"requestId":Uuid::new_v4(),"title":"No"})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    let actual = inspect(
        Offer::read_file(&runtime)?,
        RuntimeRequest::Bot(Box::new(Bot::OwnerMark {
            bot_id: markable,
            marks: clear["marks"].clone(),
            prune: vec![],
            cleared_through: None,
        })),
    )
    .await?["result"]
        .clone();
    assert_eq!(actual["marks"], clear["marks"]);
    assert_eq!(result(&mut peer, MARK, clear).await?, actual);
    let after = result(&mut peer, BOARD, json!({"botId":markable})).await?;
    assert_eq!(after["boardRevision"], start["boardRevision"]);
    assert_eq!(after["counts"]["needsYou"], 0);
    assert_eq!(after["counts"]["open"], 1);
    assert_eq!(after["items"][0]["cleared"], true);
    assert!(!after.to_string().contains("PRIVATE_BODY"));
    assert_eq!(chats.owner_item(markable, first, None, 10)?, initial);
    let feed = result(
        &mut peer,
        "bots.items.list",
        json!({"botId":markable,"status":"needs_you"}),
    )
    .await?;
    assert_eq!(feed["items"], json!([]));
    let all = result(
        &mut peer,
        "bots.items.list",
        json!({"botId":markable,"status":"needs_you","all":true}),
    )
    .await?;
    assert_eq!(all["items"][0]["number"], first);
    assert!(chats.work(markable, 10)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn ordinary_board_grants_do_not_expose_activity_marks_or_change_their_meaning_after_restart()
-> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, temp.path(), "Reader")?;
    let n = ask(&chats, bot, "Needs review")?;
    let args = json!({"botId":bot});
    {
        let link = profile.join("first");
        let _host = start(
            &profile,
            "127.0.0.1:0",
            &link,
            None,
            false,
            &[
                ("--share-bot-board", Path::new(&bot.to_string())),
                ("--mark-bot-items", Path::new(&bot.to_string())),
            ],
        )?;
        let mut peer = Peer::open(&link).await?;
        let global = result(
            &mut peer,
            MARK,
            json!({"botId":bot,"marks":{},"clearedThrough":"e99"}),
        )
        .await?;
        assert_eq!(global["clearedThrough"], "e2");
        let too_many = vec![n.to_string(); 501];
        assert_eq!(
            peer.call(MARK, json!({"botId":bot,"marks":{},"prune":too_many}))
                .await?["error"]["code"],
            "bot_change_invalid"
        );
        assert_eq!(
            result(&mut peer, BOARD, args.clone()).await?["counts"]["needsYou"],
            0
        );
    }
    let link = profile.join("second");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-bot-board", Path::new(&bot.to_string()))],
    )?;
    let mut reader = Peer::open(&link).await?;
    let caps = result(&mut reader, "status.get", json!({})).await?;
    assert!(
        !caps["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!(ruca_remote::bots::OWNER_MARK))
    );
    assert_eq!(
        reader.call(MARK, json!({"botId":bot,"marks":{}})).await?["error"]["code"],
        "permission_denied"
    );
    let public = result(&mut reader, BOARD, args).await?;
    assert!(public.get("clearedThrough").is_none());
    assert!(public["items"][0].get("unread").is_none());
    assert_eq!(public["counts"]["needsYou"], 1);
    let feed = result(
        &mut reader,
        "bots.items.list",
        json!({"botId":bot,"status":"needs_you"}),
    )
    .await?;
    assert_eq!(feed["items"][0]["number"], n);
    let local = ruca_sessions::Store::at(&profile)?.chats()?;
    assert_eq!(
        local.owner_board(bot, &[], false, None, 1)?["counts"]["needsYou"],
        0
    );
    local.change_item(
        bot,
        Uuid::new_v4(),
        Some(2),
        Change::Comment {
            number: n,
            text: "New".into(),
        },
    )?;
    assert_eq!(
        local.owner_board(bot, &[], false, None, 1)?["counts"]["needsYou"],
        1
    );
    Ok(())
}
