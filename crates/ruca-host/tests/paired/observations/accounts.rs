//! Temporary local registrations only. The host needs no sign-in or provider
//! process to observe the same rows it already exposes through accounts.list.
use super::*;
use crate::bots::result;
use ruca_remote::agent_accounts::WATCH;

const SUB: &str = "accounts.subscribe";
const STOP: &str = "accounts.unsubscribe";

async fn enabled(peer: &mut Peer) -> Result<bool> {
    let status = result(peer, "status.get", json!({})).await?;
    Ok(status["capabilities"]
        .as_array()
        .unwrap()
        .contains(&json!(WATCH)))
}

#[tokio::test]
async fn account_watch_rechecks_names_and_revocations_and_is_bound_to_its_socket() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let sessions = ruca_sessions::Store::at(&profile)?;
    let chats = sessions.chats()?;
    let public = chats.add_account(Provider::Codex, "Shared", None)?;
    chats.add_account(Provider::Claude, "Review", None)?;
    chats.add_account(Provider::Codex, "Hidden", None)?;
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.args([
        "--share-agent-account",
        "codex",
        "Shared",
        "--rename-agent-account",
        "claude",
        "Review",
    ]);
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut peer = Peer::open(&link).await?;
    let mut second = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert!(enabled(&mut peer).await?);
    assert!(!enabled(&mut phone).await?);
    assert_eq!(
        phone.call(SUB, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    for params in [
        json!({"refreshUsage":true}),
        json!({"provider":"codex"}),
        json!({"sessionId":Uuid::new_v4()}),
    ] {
        assert_eq!(
            peer.call(SUB, params).await?["error"]["code"],
            "invalid_params"
        );
    }
    let listed = result(&mut peer, "accounts.list", json!({})).await?;
    let first = result(&mut peer, SUB, json!({})).await?;
    assert_eq!(first["type"], "snapshot");
    assert_eq!(first["revision"], 0);
    assert_eq!(first["data"], listed);
    let rows = first["data"]["accounts"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for (row, provider, name, rename) in [
        (&rows[0], "codex", "Shared", false),
        (&rows[1], "claude", "Review", true),
    ] {
        let handle: Uuid = serde_json::from_value(row["accountId"].clone())?;
        assert_eq!(
            row,
            &json!({"accountId":handle,"provider":provider,"name":name,"slots":[],"rename":rename,"revoke":false})
        );
    }
    assert!(
        !first
            .to_string()
            .contains(public.home.to_string_lossy().as_ref())
    );
    let stop = json!({"subscriptionId":first["subscriptionId"]});
    assert_eq!(
        peer.call(SUB, json!({})).await?["error"]["code"],
        "subscription_busy"
    );
    assert_eq!(
        second.call(STOP, stop.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        phone.call(STOP, stop.clone()).await?["error"]["code"],
        "permission_denied"
    );
    for (method, args) in [
        ("agentSession.unsubscribe", stop.clone()),
        (STOP, json!({"subscriptionId":Uuid::new_v4()})),
        (
            STOP,
            json!({"subscriptionId":first["subscriptionId"],"sessionId":Uuid::new_v4()}),
        ),
    ] {
        assert_eq!(
            peer.call(method, args).await?["error"]["code"],
            "permission_denied"
        );
    }
    let other_snapshot = result(&mut second, SUB, json!({})).await?;
    assert_ne!(other_snapshot["subscriptionId"], first["subscriptionId"]);
    assert_eq!(
        second.call(STOP, stop.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let end = json!({"subscriptionId":other_snapshot["subscriptionId"]});
    assert_eq!(result(&mut second, STOP, end).await?["unsubscribed"], true);

    // The CLI's second frame is a barrier for the still-active first
    // socket. A reused label must not confer access to the new registration.
    let mut frames = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(15),
        watch::follow(
            Offer::read_file(&link)?,
            Route::Direct,
            Options {
                topic: Topic::Accounts,
                count: Some(2),
            },
            |frame| {
                if frames.is_empty() {
                    chats.remove_account(Provider::Codex, "Shared")?;
                    chats.add_account(Provider::Codex, "Shared", None)?;
                }
                frames.push(frame);
                Ok(())
            },
        ),
    )
    .await??;
    assert_eq!(frames[0]["data"], listed);
    let after = json!({"accounts":[rows[1]]});
    assert_eq!(frames[1]["data"], after);
    let update = peer.recv().await?;
    assert_eq!(
        update["result"],
        json!({"type":"update","subscriptionId":first["subscriptionId"],"revision":1,"data":after})
    );
    // The stopped socket receives the reply to its own call, never the update.
    assert_eq!(
        result(&mut second, "accounts.list", json!({})).await?,
        after
    );

    // Drop without unsubscribing, then reconnect. The previous subscription
    // ID cannot close the fresh stream even under the same runtime grant.
    drop(peer);
    let mut again = Peer::open(&link).await?;
    let fresh = result(&mut again, SUB, json!({})).await?;
    assert_eq!(fresh["data"], after);
    assert_eq!(fresh["revision"], 0);
    assert_ne!(first["subscriptionId"], fresh["subscriptionId"]);
    assert_eq!(
        again.call(STOP, stop).await?["error"]["code"],
        "permission_denied"
    );
    result(
        &mut second,
        "accounts.renameClaude",
        json!({"accountId":rows[1]["accountId"],"name":"Unshared new label"}),
    )
    .await?;
    let empty = again.recv().await?;
    assert_eq!(empty["result"]["data"], json!({"accounts":[]}));
    assert_eq!(empty["result"]["revision"], 1);
    assert!(!empty.to_string().contains("Unshared"));
    assert!(!empty.to_string().contains("Hidden"));
    let end = json!({"subscriptionId":fresh["subscriptionId"]});
    assert_eq!(result(&mut again, STOP, end).await?["unsubscribed"], true);
    assert!(sessions.list()?.is_empty());
    assert!(chats.list()?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_shared_chat_does_not_grant_account_observation() -> Result<()> {
    let tmp = tempdir()?;
    let root = tmp.path().join("work");
    fs::create_dir(&root)?;
    let profile = tmp.path().join("profile");
    Store::new(profile.clone()).add_as(&root, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    chats.add_account(Provider::Codex, "Hidden", None)?;
    let id = chats.create_with_account(&root, Provider::Codex, Some("Hidden"))?;
    let link = profile.join("runtime");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-agent-chat", Path::new(&id.to_string()))],
    )?;
    let mut peer = Peer::open(&link).await?;
    assert!(!enabled(&mut peer).await?);
    let refused = peer.call(SUB, json!({})).await?;
    assert_eq!(refused["error"]["code"], "permission_denied");
    assert!(!refused.to_string().contains("Hidden"));
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_slot_only_account_disappears_when_its_workspace_is_registered_again() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let root = tmp.path().join("work");
    fs::create_dir(&root)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&root, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&profile)?;
    let chats = sessions.chats()?;
    chats.add_account(Provider::Codex, "Slot only", None)?;
    chats.add_account(Provider::Codex, "Same workspace", None)?;
    // Creation grants need an installed executable. Watching its choices
    // must never use that executable or open a chat.
    let bin = tmp.path().join("bin");
    fs::create_dir(&bin)?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
    let worker = bin.join("ruca-session");
    let marker = tmp.path().join("unexpected-provider-call");
    for program in [worker.clone(), bin.join("codex"), bin.join("claude")] {
        fs::write(
            &program,
            "#!/bin/sh\necho unexpected > \"$WATCH_TEST_MARKER\"\nexit 99\n",
        )?;
        crate::program::executable(&program)?;
    }
    let slot = Uuid::new_v4().to_string();
    let other_slot = Uuid::new_v4().to_string();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.env("HOME", tmp.path())
        .env(
            "PATH",
            std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")])?,
        )
        .env("WATCH_TEST_MARKER", &marker)
        .args(["--create-agent-chat", &slot, "codex"])
        .arg(&root)
        .args(["--create-agent-chat", &other_slot, "codex"])
        .arg(&root)
        .arg("--chat-session-worker")
        .arg(&worker)
        .args(["--allow-chat-account", &slot, "Slot only"])
        .args(["--allow-chat-account", &slot, "Same workspace"])
        .args(["--allow-chat-account", &other_slot, "Same workspace"]);
    let link = profile.join("runtime");
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, None, &[])?;
    let mut peer = Peer::open(&link).await?;
    let first = result(&mut peer, SUB, json!({})).await?;
    assert_eq!(first["data"]["accounts"][0]["slots"], json!([slot]));
    let mut expected = [slot, other_slot];
    expected.sort();
    assert_eq!(first["data"]["accounts"][1]["slots"], json!(expected));
    assert!(!first.to_string().contains("worktree"));
    catalog.remove(&root)?;
    catalog.add_as(&root, ProjectKind::Folder)?;
    let after = peer.recv().await?;
    assert_eq!(after["result"]["data"], json!({"accounts":[]}));
    assert_eq!(after["result"]["subscriptionId"], first["subscriptionId"]);
    assert!(!marker.try_exists()?);
    assert!(sessions.list()?.is_empty());
    assert!(chats.list()?.is_empty());
    Ok(())
}
