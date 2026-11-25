use super::*;
use orca_sessions::chat::{Provider, bots::Role};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn exact_hook_reads_and_pause_rights_are_independent_and_rebinding_invalidates_the_grant()
-> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let store = orca_sessions::Store::at(&profile)?;
    let chats = store.chats()?;
    let bot = chats.register_bot(
        temp.path(),
        Provider::Claude,
        Role {
            name: "local".into(),
            purpose: "fixture".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    chats.save_prompt(bot, "selected", "private owner instructions")?;
    let hook = || -> Result<(String, Uuid)> {
        let trig = chats.register_event_trigger(bot, "selected", "webhook.call", None, true)?;
        let key: Uuid = serde_json::from_value(store.generate_webhook_key()?["keyId"].clone())?;
        Ok((
            chats.register_webhook(trig, key)?["hookId"]
                .as_str()
                .unwrap()
                .to_owned(),
            trig,
        ))
    };
    let (read, _) = hook()?;
    let (write, w_trigger) = hook()?;
    let (private, _) = hook()?;
    let (inspect, _) = hook()?;
    let (sample, _) = hook()?;
    chats.configure_webhook_retention(&inspect, Some((300, 1024)))?;
    let runtime = profile.join("runtime.link");
    let mobile = profile.join("mobile.link");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        false,
        &[
            ("--share-webhook", Path::new(&read)),
            ("--allow-pause-webhook", Path::new(&write)),
            ("--inspect-webhook-bodies", Path::new(&inspect)),
            ("--allow-sample-webhook", Path::new(&sample)),
        ],
    )?;
    let mut peer = peer::Peer::open(&runtime).await?;
    let op = "same-operation";
    let req = json!({"hookId":sample,"operationId":op});
    assert_eq!(
        peer.call("webhooks.sample", json!({"hookId":write,"operationId":op}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(
            "webhooks.sample",
            json!({"hookId":sample,"operationId":op,"body":{"prompt":"unused"}})
        )
        .await?["error"]["code"],
        "invalid_params"
    );
    let submitted = peer.call("webhooks.sample", req.clone()).await?["result"].clone();
    assert!(submitted["callId"].is_string());
    let rows = chats.webhook_calls(&sample, 100)?;
    assert_eq!(rows["calls"].as_array().unwrap().len(), 1);
    assert_eq!(rows["calls"][0]["sample"], true);
    assert_eq!(
        chats.webhook_card(&sample)?["lastCall"]["signatureValid"],
        false
    );
    chats.pause_webhook(&sample, true)?;
    assert_eq!(
        peer.call("webhooks.sample", req).await?["result"],
        submitted
    );
    assert_eq!(
        peer.call(
            "webhooks.sample",
            json!({"hookId":sample,"operationId":"new"})
        )
        .await?["error"]["code"],
        "webhook_paused"
    );
    let empty = json!({"matched":0,"unmatched":0,"unknown":0,"ignored":0});
    assert_eq!(
        peer.call("webhooks.check", json!({"hookId":inspect}))
            .await?["result"],
        empty
    );
    assert_eq!(
        peer.call("webhooks.check", json!({"hookId":read})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call("webhooks.card", json!({"hookId":inspect}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(
            "webhooks.call",
            json!({"hookId":inspect,"callId":"call_00000000000000000000"})
        )
        .await?["error"]["code"],
        "webhook_not_found"
    );
    assert_eq!(
        peer.call(
            "webhooks.check",
            json!({"hookId":inspect,"filters":{"textContains":null}})
        )
        .await?["error"]["code"],
        "invalid_params"
    );
    chats.configure_webhook_retention(&inspect, None)?;
    chats.configure_webhook_retention(&inspect, Some((300, 1024)))?;
    assert_eq!(
        peer.call("webhooks.check", json!({"hookId":inspect}))
            .await?["error"]["code"],
        "permission_denied"
    );
    let list = peer.call("webhooks.list", json!({"botId":bot})).await?;
    let rows = list["result"]["hooks"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["hookId"], read);
    assert_eq!(rows[0]["pendingCalls"], 0);
    assert!(!list.to_string().contains("private owner instructions"));
    assert!(
        peer.call("webhooks.list", json!({"botId":Uuid::new_v4()}))
            .await?["result"]["hooks"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    for hook in [&private, &write] {
        assert_eq!(
            peer.call("webhooks.card", json!({"hookId":hook})).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        peer.call("webhooks.pause", json!({"hookId":read,"paused":true}))
            .await?["error"]["code"],
        "permission_denied"
    );
    for params in [
        json!({"hookId":write,"paused":"true"}),
        json!({"hookId":write,"paused":true,"key":"unused"}),
    ] {
        assert_eq!(
            peer.call("webhooks.pause", params).await?["error"]["code"],
            "invalid_params"
        );
    }
    assert_eq!(
        peer.call("webhooks.pause", json!({"hookId":write,"paused":true}))
            .await?["result"],
        json!({"paused":true,"pending":false})
    );
    assert_eq!(chats.webhook_card(&write)?["state"], "paused");
    let mobile_offer =
        orca_transport::offer::ParsedOffer::read_for(std::fs::File::open(mobile)?, "mobile")?;
    let mut mobile_peer = peer::Peer::authenticate(mobile_offer, false).await?;
    assert_eq!(
        mobile_peer
            .call(
                "webhooks.sample",
                json!({"hookId":sample,"operationId":"mobile"})
            )
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        mobile_peer
            .call("webhooks.pause", json!({"hookId":write,"paused":false}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        mobile_peer
            .call("webhooks.card", json!({"hookId":read}))
            .await?["error"]["code"],
        "permission_denied"
    );

    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3"))?;
    db.execute_batch("CREATE TRIGGER block_pause BEFORE UPDATE OF enabled ON bot_event_triggers BEGIN SELECT RAISE(ABORT, 'fixture transaction failed'); END;")?;
    let failed = peer
        .call("webhooks.pause", json!({"hookId":write,"paused":false}))
        .await?;
    assert_eq!(failed["error"]["code"], "webhooks_unavailable");
    assert!(!failed.to_string().contains("fixture transaction failed"));
    assert_eq!(chats.webhook_card(&write)?["state"], "paused");
    db.execute_batch("DROP TRIGGER block_pause")?;
    assert_eq!(
        peer.call("webhooks.pause", json!({"hookId":write,"paused":false}))
            .await?["result"]["paused"],
        false
    );
    assert_eq!(
        peer.call("webhooks.pause", json!({"hookId":write,"paused":true}))
            .await?["result"]["paused"],
        true
    );

    // Simulate a restored/edited catalog reusing the granted hook ID for a different trigger.
    let replacement = chats.register_event_trigger(bot, "selected", "webhook.call", None, false)?;
    db.execute(
        "UPDATE user_webhooks SET trigger_id=? WHERE id=?",
        rusqlite::params![replacement.to_string(), write],
    )?;
    assert_eq!(
        peer.call("webhooks.pause", json!({"hookId":write,"paused":false}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert!(!chats.event_trigger(replacement)?.unwrap().enabled);
    assert!(!chats.event_trigger(w_trigger)?.unwrap().enabled);
    Ok(())
}
