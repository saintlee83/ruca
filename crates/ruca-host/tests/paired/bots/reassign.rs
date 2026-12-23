use super::*;
use ruca_sessions::chat::items::{Change, Status};

const REASSIGN: &str = "bots.items.owner.reassign";

fn item(chats: &Chats, bot: Uuid) -> Result<u64> {
    Ok(chats
        .change_item(
            bot,
            Uuid::new_v4(),
            None,
            Change::Add {
                chat: None,
                title: "Review work".into(),
                description: "PRIVATE_TEXT".into(),
                done_means: String::new(),
                status: Status::Planned,
            },
        )?
        .number)
}

#[tokio::test]
async fn only_a_granted_owner_can_switch_between_the_same_board_and_the_person() -> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, temp.path(), "Twin")?;
    let other = register(&chats, temp.path(), "Twin")?;
    let first = item(&chats, bot)?;
    let second = item(&chats, other)?;
    let original = chats.owner_item(bot, first, None, 10)?;
    let old = chats.suggest_board_items(bot)?.remove(0);
    let runtime = profile.join("runtime");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        false,
        &[
            ("--edit-bot-board", Path::new(&bot.to_string())),
            ("--edit-bot-board", Path::new(&other.to_string())),
            ("--reassign-bot-items", Path::new(&bot.to_string())),
        ],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let request = Uuid::new_v4();
    let take = json!({"botId":bot,"item":first,"requestId":request,"revision":1,
        "assignee":{"kind":"owner"},"note":"My turn"});
    assert_eq!(
        phone.call(REASSIGN, take.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let mut denied = take.clone();
    denied["botId"] = json!(other);
    denied["item"] = json!(second);
    assert_eq!(
        peer.call(REASSIGN, denied).await?["error"]["code"],
        "permission_denied"
    );
    let mut transfer = take.clone();
    transfer["assignee"] = json!({"kind":"bot","botId":other});
    assert_eq!(
        peer.call(REASSIGN, transfer).await?["error"]["code"],
        "permission_denied"
    );
    let mut forged = take.clone();
    forged["assignee"]["botId"] = json!(other);
    assert_eq!(peer.call(REASSIGN, forged).await?["ok"], false);
    let mut stale = take.clone();
    stale["revision"] = json!(2);
    assert_eq!(
        peer.call(REASSIGN, stale).await?["error"]["code"],
        "bot_change_invalid"
    );
    assert_eq!(chats.owner_item(bot, first, None, 10)?, original);

    let accepted = inspect(
        Offer::read_file(&runtime)?,
        RuntimeRequest::Bot(Box::new(Bot::OwnerReassign {
            bot_id: bot,
            item: first,
            request_id: request,
            revision: 1,
            assignee: json!({"kind":"owner"}),
            note: Some("My turn".into()),
        })),
    )
    .await?["result"]
        .clone();
    assert_eq!(accepted["item"]["assignee"]["kind"], "owner", "{accepted}");
    assert!(!accepted.to_string().contains("PRIVATE_TEXT"));
    assert_eq!(result(&mut peer, REASSIGN, take.clone()).await?, accepted);
    let mut conflict = take.clone();
    conflict["note"] = json!("Different");
    assert_eq!(
        peer.call(REASSIGN, conflict).await?["error"]["code"],
        "bot_change_invalid"
    );
    assert_eq!(
        result(&mut peer, "bots.lookAround.lookNow", json!({"botId":bot})).await?["suggestions"],
        json!([])
    );
    assert_eq!(
        peer.call(
            "bots.suggestions.start",
            json!({"botId":bot,"suggestionId":old.suggestion_id})
        )
        .await?["ok"],
        false
    );
    let back = result(
        &mut peer,
        REASSIGN,
        json!({"botId":bot,"item":first,"requestId":Uuid::new_v4(),"revision":2,
        "assignee":{"kind":"bot","botId":bot}}),
    )
    .await?;
    assert_eq!(back["item"]["assignee"], json!({"kind":"bot","botId":bot}));
    assert_eq!(back["item"]["chat"], original["item"]["chat"]);
    assert_eq!(result(&mut peer, REASSIGN, take).await?, accepted);
    let board = result(&mut peer, "bots.items.owner.list", json!({"botId":bot})).await?;
    assert_eq!(board["items"][0]["assignee"]["kind"], "bot");
    assert_eq!(board["boardRevision"], 3);
    assert_eq!(
        chats.owner_item(bot, first, None, 10)?["events"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        chats.owner_item(other, second, None, 10)?["item"]["revision"],
        1
    );
    assert!(chats.bot_suggestions(bot)?.is_empty());
    assert!(chats.work(bot, 10)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn board_edit_does_not_imply_assignment_rights() -> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, temp.path(), "Editor")?;
    let first = item(&chats, bot)?;
    let link = profile.join("runtime");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--edit-bot-board", Path::new(&bot.to_string()))],
    )?;
    let mut peer = Peer::open(&link).await?;
    let caps = result(&mut peer, "status.get", json!({})).await?;
    assert!(
        !caps["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!(ruca_remote::bots::OWNER_REASSIGN))
    );
    let response = peer
        .call(
            REASSIGN,
            json!({"botId":bot,"item":first,"requestId":Uuid::new_v4(),
        "revision":1,"assignee":{"kind":"owner"}}),
        )
        .await?;
    assert_eq!(response["error"]["code"], "permission_denied");
    assert_eq!(
        chats.owner_item(bot, first, None, 10)?["item"]["revision"],
        1
    );
    Ok(())
}

#[tokio::test]
async fn an_item_moves_between_bots_only_when_both_are_granted_and_open_work_blocks_a_close()
-> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, temp.path(), "One")?;
    let other = register(&chats, temp.path(), "Two")?;
    let number = item(&chats, bot)?;
    chats.save_prompt(bot, "Nightly", "PRIVATE_TEXT")?;
    let schedule = chats.schedule(bot, "Nightly", 7 * 86_400, false, true)?;
    chats.change_item(
        bot,
        Uuid::new_v4(),
        Some(1),
        Change::Link {
            number,
            kind: ruca_sessions::chat::items::LinkKind::Schedule,
            reference: schedule.to_string(),
        },
    )?;
    let link = profile.join("runtime");
    let both = [bot.to_string(), other.to_string()];
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[
            ("--edit-bot-board", Path::new(&both[0])),
            ("--edit-bot-board", Path::new(&both[1])),
            ("--reassign-bot-items", Path::new(&both[0])),
            ("--reassign-bot-items", Path::new(&both[1])),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let moved = result(
        &mut peer,
        REASSIGN,
        json!({"botId":bot,"item":number,"requestId":Uuid::new_v4(),"revision":2,
            "assignee":{"kind":"bot","botId":other}}),
    )
    .await?;
    assert_eq!(moved["item"]["bot"], json!(other));
    let close = peer
        .call(
            "bots.items.owner.status",
            json!({"botId":other,"requestId":Uuid::new_v4(),"items":[format!("{number}:3")],"status":"done"}),
        )
        .await?;
    assert_eq!(close["error"]["code"], "bot_item_has_open_work", "{close}");
    assert_eq!(
        chats.item_detail(other, number, 0, 10)?.item.status,
        "planned"
    );
    Ok(())
}
