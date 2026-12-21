use super::*;
use ruca_remote::agent_chat::BatchItem;

const SEND: &str = "agentSession.queuedMessagesSendAll";
const REVIEW: &str = "ruca.agentSession.queue";

#[tokio::test]
async fn one_reviewed_queue_becomes_one_turn_even_after_a_lost_reply_and_restart() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let root = tmp.path().join("project");
    let bin = tmp.path().join("bin");
    fs::create_dir(&root)?;
    install_chat_worker(&bin)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&root, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let chat = chats.create(&root, Provider::Claude)?;
    let other = chats.create(&root, Provider::Claude)?;
    let mut items = vec![];
    for prompt in ["한글", "line 1\n\n---\n\nline 2", "🙂"] {
        let q = chats.queue_add(chat, prompt.into())?;
        items.push(BatchItem {
            id: q.id,
            revision: q.revision,
        });
        chats.queue_add(other, prompt.into())?;
    }
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let mut command = control_chat_command(&bin, chat)?;
    command.arg("--share-agent-chat").arg(other.to_string());
    let host = start_command(command, &profile, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let first = result(&mut peer, REVIEW, json!({"sessionId":chat,"limit":2})).await?;
    let last = result(
        &mut peer,
        REVIEW,
        json!({"sessionId":chat,"after":first["nextAfter"]}),
    )
    .await?;
    assert_eq!(first["queue"].as_array().unwrap().len(), 2);
    assert_eq!(last["queue"][0]["id"], items[2].id.to_string());
    assert_eq!(last["batchVersion"], first["batchVersion"]);
    let version = first["batchVersion"].as_str().unwrap().to_owned();
    assert!(!version.is_empty());
    let request_id = Uuid::new_v4();
    let body = json!({"sessionId":chat,"version":version,"requestId":request_id,"items":items});
    assert_eq!(
        phone.call(SEND, body.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let mut read_only = body.clone();
    read_only["sessionId"] = json!(other);
    assert_eq!(
        peer.call(SEND, read_only).await?["error"]["code"],
        "permission_denied"
    );
    let mut incomplete = body.clone();
    incomplete["items"].as_array_mut().unwrap().pop();
    let mut reordered = body.clone();
    reordered["items"].as_array_mut().unwrap().swap(0, 1);
    let mut stale = body.clone();
    stale["version"] = "different".into();
    let mut nested = body.clone();
    nested["items"][0]["prompt"] = "must not override the queue".into();
    for rejected in [incomplete, reordered, stale, nested] {
        assert!(peer.call(SEND, rejected).await?["error"]["code"].is_string());
    }
    assert_eq!(chats.queue_list(chat)?.len(), 3);
    assert!(chats.history(chat, None, 5)?.is_empty());
    let send = || {
        RuntimeRequest::Chat(Box::new(Request {
            chat,
            command: Chat::SendAll {
                request_id,
                version: version.clone(),
                items: items.clone(),
            },
        }))
    };
    let response = inspect(Offer::read_file(&link)?, send()).await?;
    let receipt = &response["result"];
    assert_eq!(receipt["replayed"], false, "{response}");
    assert_eq!(
        receipt["messageIds"],
        json!(items.iter().map(|i| i.id).collect::<Vec<_>>())
    );
    assert!(chats.queue_list(chat)?.is_empty());
    assert_eq!(chats.queue_list(other)?.len(), 3);
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let history = chats.history(chat, None, 5)?;
        assert_eq!(history.len(), 1);
        let t = &history[0];
        assert_eq!(receipt["turn"], t.number);
        if !matches!(t.state.as_str(), "queued" | "running") {
            assert_eq!(t.state, "completed", "{:?}", t.error);
            assert_eq!(
                t.prompt,
                "Queued #1\n\n한글\n\n---\n\nQueued #2\n\nline 1\n\n---\n\nline 2\n\n---\n\nQueued #3\n\n🙂"
            );
            break;
        }
        anyhow::ensure!(Instant::now() < deadline, "Batch provider did not complete");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    drop(phone);
    drop(peer);
    drop(host);
    let next = profile.join("next");
    let _host = start_command(
        control_chat_command(&bin, chat)?,
        &profile,
        "127.0.0.1:0",
        &next,
        None,
        &[],
    )?;
    let retry = inspect(Offer::read_file(&next)?, send()).await?;
    assert_eq!(retry["result"]["replayed"], true, "{retry}");
    assert_eq!(retry["result"]["turn"], receipt["turn"]);
    assert_eq!(retry["result"]["state"], "completed");
    assert_eq!(fs::read_to_string(root.join("count"))?, "run\n");
    assert_eq!(chats.history(chat, None, 5)?.len(), 1);
    Ok(())
}
