use super::{bots::register, peer::Peer, *};
use ruca_remote::{
    terminal_follow::Route,
    watch::{self, Options, Topic},
};
use ruca_sessions::chat::Provider;
use serde_json::json;
use uuid::Uuid;

#[path = "observations/accounts.rs"]
mod accounts;
#[path = "observations/agents.rs"]
mod agents;

#[tokio::test]
async fn status_and_chat_subscriptions_are_scoped_coalesced_and_end_after_revocation() -> Result<()>
{
    let temp = tempdir()?;
    let project = temp.path().join("work");
    fs::create_dir(&project)?;
    let profile = temp.path().join("profile");
    let catalog = Store::new(profile.clone());
    catalog.add_as(&project, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let id = chats.create(&project, Provider::Codex)?;
    let private = chats.create(&project, Provider::Claude)?;
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[("--share-agent-chat", Path::new(&id.to_string()))],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut b = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let status = "agentSession.subscribeStatus";
    assert_eq!(
        phone.call(status, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    let sub = "agentSession.subscribe";
    let stop = "agentSession.unsubscribe";
    assert_eq!(
        b.call(sub, json!({"sessionId":private})).await?["error"]["code"],
        "permission_denied"
    );
    let snapshot = peer.call(status, json!({})).await?;
    let rows = &snapshot["result"]["data"]["sessions"];
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["sessionId"], id.to_string());
    let cancel = json!({"subscriptionId":snapshot["result"]["subscriptionId"]});
    assert_eq!(
        b.call(stop, cancel.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(stop, cancel).await?["result"]["unsubscribed"],
        true
    );
    let mut snapshots = Vec::new();
    let options = Options {
        topic: Topic::Chat { session: id },
        count: Some(2),
    };
    tokio::time::timeout(
        Duration::from_secs(8),
        watch::follow(Offer::read_file(&link)?, Route::Direct, options, |v| {
            if snapshots.is_empty() {
                chats.queue_add(id, "do not expose this preview".into())?;
            }
            snapshots.push(v);
            Ok(())
        }),
    )
    .await??;
    assert_eq!(snapshots.len(), 2);
    assert_eq!(snapshots[0]["type"], "snapshot");
    assert_eq!(snapshots[1]["type"], "update");
    assert_eq!(snapshots[1]["data"]["queue"][0][1], 1);
    assert!(!snapshots[1].to_string().contains("do not expose"));
    assert_eq!(peer.call(sub, json!({"sessionId":id})).await?["ok"], true);
    catalog.remove(&project)?;
    catalog.add_as(&project, ProjectKind::Folder)?;
    assert_eq!(peer.recv().await?["error"]["code"], "permission_denied");
    Ok(())
}

#[tokio::test]
async fn worker_and_pending_approval_streams_share_only_the_authorized_workspace() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let root = tmp.path().join("project");
    fs::create_dir(&root)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&root, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, &root, "selected")?;
    chats.save_prompt(bot, "test", "private task")?;
    let run = Uuid::new_v4();
    let runs = chats.runs(&root)?;
    runs.create(run, "watch")?;
    let link = profile.join("link");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-runs", &root)],
    )?;
    let mut peer = Peer::open(&link).await?;
    let data = json!({"worktree":root,"bot":bot});
    let first = peer
        .call("orchestration.workerApprovalsSubscribe", data)
        .await?;
    assert_eq!(first["result"]["data"]["gates"], json!([]));
    let gate = Uuid::new_v4();
    chats.create_gate(bot, gate, None, "Run tests?", &["test".into()], None)?;
    let changed = peer.recv().await?;
    assert_eq!(
        changed["result"]["data"]["gates"][0]["id"],
        gate.to_string()
    );
    assert!(!changed.to_string().contains("private task"));
    let stop = json!({"subscriptionId":first["result"]["subscriptionId"]});
    assert_eq!(
        peer.call("orchestration.workerApprovalsUnsubscribe", stop)
            .await?["result"]["unsubscribed"],
        true
    );
    let worktree = root.to_string_lossy().into_owned();
    let mut states = vec![];
    let opts = Options {
        count: Some(2),
        topic: Topic::Workers { worktree, run },
    };
    tokio::time::timeout(
        Duration::from_secs(8),
        watch::follow(Offer::read_file(&link)?, Route::Direct, opts, |frame| {
            states.push(frame["data"]["run"]["state"].clone());
            if states.len() == 1 {
                runs.stop(run)?;
            }
            Ok(())
        }),
    )
    .await??;
    assert_eq!(states, vec![json!("active"), json!("stopped")]);
    Ok(())
}
