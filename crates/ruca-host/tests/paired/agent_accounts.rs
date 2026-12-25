use super::{bots::result, peer::Peer, *};
use ruca_remote::{RuntimeRequest, agent_accounts::Command as Account};
use ruca_sessions::chat::Provider;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use uuid::Uuid;

#[tokio::test]
async fn approved_names_select_one_home_and_do_not_rebind_after_removal_or_replacement()
-> Result<()> {
    let temp = tempdir()?;
    let work = temp.path().join("project");
    let profile = temp.path().join("profile");
    let bin = temp.path().join("bin");
    fs::create_dir(&work)?;
    fs::create_dir(&bin)?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
    let worker = bin.join("ruca-session");
    fs::copy(std::env::current_exe()?, &worker)?;
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700))?;
    let provider = bin.join("codex");
    fs::write(
        &provider,
        r#"#!/bin/sh
set -eu
test -z "${OPENAI_API_KEY-}"
test "$(cat "$CODEX_HOME/label")" = selected
cat >/dev/null
echo '{"type":"thread.started","thread_id":"11111111-1111-4111-8111-111111111111"}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"approved account"}}'
echo '{"type":"turn.completed"}'
"#,
    )?;
    fs::set_permissions(&provider, fs::Permissions::from_mode(0o700))?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&work, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let first = chats.add_account(Provider::Codex, "first", None)?;
    let second = chats.add_account(Provider::Codex, "second", None)?;
    chats.add_account(Provider::Claude, "hidden", None)?;
    fs::write(first.home.join("label"), "wrong")?;
    fs::write(second.home.join("label"), "selected")?;
    let slot = Uuid::new_v4();
    let launch = |link: &Path, mobile: Option<&Path>| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        cmd.env(
            "PATH",
            std::env::join_paths([bin.as_path(), Path::new("/bin"), Path::new("/usr/bin")])?,
        )
        .env("OPENAI_API_KEY", "fake-only")
        .arg("--create-agent-chat")
        .arg(slot.to_string())
        .arg("codex")
        .arg(&work)
        .arg("--chat-session-worker")
        .arg(&worker);
        for name in ["first", "second"] {
            cmd.arg("--allow-chat-account")
                .arg(slot.to_string())
                .arg(name);
        }
        start_command(cmd, &profile, "127.0.0.1:0", link, mobile, &[])
    };
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let host = launch(&link, Some(&mobile))?;
    let list = "accounts.list";
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call(list, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    let cards = inspect(
        Offer::read_file(&link)?,
        RuntimeRequest::AgentAccounts(Box::new(Account::List {})),
    )
    .await?;
    let labels = cards["result"]["accounts"].as_array().unwrap();
    assert_eq!(labels.len(), 2);
    let public = cards.to_string();
    assert!(
        !public.contains("hidden")
            && !public.contains("provider-homes")
            && !public.contains("fake-only")
    );
    let first_id = labels[0]["accountId"].clone();
    let selected = labels[1]["accountId"].clone();
    let args = json!({"slot":slot,"accountId":selected});
    let select = "accounts.selectCodex";
    assert_eq!(
        peer.call("agentSession.create", json!({"slot":slot}))
            .await?["error"]["code"],
        "account_required"
    );
    assert_eq!(
        peer.call("accounts.selectClaude", args.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call("accounts.removeCodex", json!({"accountId":selected}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(
            select,
            json!({"slot":slot,"accountId":selected,"home":work})
        )
        .await?["ok"],
        false
    );
    assert!(chats.list()?.is_empty());
    let created = result(&mut peer, select, args.clone()).await?;
    let chat: Uuid = serde_json::from_value(created["sessionId"].clone())?;
    assert_eq!(chats.info(chat)?.account.unwrap().name, "second");
    assert_eq!(
        peer.call(select, json!({"slot":slot,"accountId":first_id}))
            .await?["ok"],
        false
    );
    result(
        &mut peer,
        "agentSession.send",
        json!({"sessionId":chat,"requestId":Uuid::new_v4(),"prompt":"test"}),
    )
    .await?;
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let row = chats.history(chat, None, 1)?.pop().unwrap();
        if row.state == "completed" {
            assert_eq!(row.answer, "approved account");
            break;
        }
        anyhow::ensure!(
            row.state != "failed" && Instant::now() < end,
            "account selection failed: {:?}",
            row.error
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    drop((peer, phone, host));
    let resumed = profile.join("retry");
    let _restarted = launch(&resumed, None)?;
    let mut peer = Peer::open(&resumed).await?;
    assert_eq!(peer.call(select, args).await?["ok"], false);
    let rows = result(&mut peer, list, json!({})).await?;
    let binding = rows["accounts"][1]["accountId"].clone();
    let again = json!({"slot":slot,"accountId":binding,"replayOnly":true});
    assert_eq!(
        result(&mut peer, select, again.clone()).await?["sessionId"],
        json!(chat)
    );
    let moved = second.home.with_extension("original");
    fs::rename(&second.home, &moved)?;
    fs::create_dir(&second.home)?;
    fs::set_permissions(&second.home, fs::Permissions::from_mode(0o700))?;
    let info = json!({"sessionId":chat});
    assert_eq!(
        peer.call("agentSession.ensure", info.clone()).await?["error"]["code"],
        "permission_denied"
    );
    fs::remove_dir(&second.home)?;
    fs::rename(&moved, &second.home)?;
    result(&mut peer, "agentSession.ensure", info.clone()).await?;
    chats.remove_account(Provider::Codex, "second")?;
    chats.add_account(Provider::Codex, "second", None)?;
    assert_eq!(peer.call(select, again).await?["ok"], false);
    assert_eq!(
        peer.call("agentSession.ensure", info).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(chats.list()?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn rename_and_revocation_require_separate_provider_bound_permissions() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let owner = chats.add_account(Provider::Claude, "review", None)?;
    let revoked = chats.add_account(Provider::Codex, "review", None)?;
    chats.add_account(Provider::Claude, "other", None)?;
    let chat = chats.create_with_account(tmp.path(), Provider::Claude, Some("review"))?;
    let link = profile.join("runtime");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.args([
        "--rename-agent-account",
        "claude",
        "review",
        "--revoke-agent-account",
        "codex",
        "review",
    ]);
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, None, &[])?;
    let mut peer = Peer::open(&link).await?;
    let rows = result(&mut peer, "accounts.list", json!({})).await?;
    let rename = rows["accounts"][0]["accountId"].clone();
    let remove = rows["accounts"][1]["accountId"].clone();
    assert_eq!(
        peer.call("accounts.removeClaude", json!({"accountId":rename}))
            .await?["ok"],
        false
    );
    assert_eq!(
        peer.call(
            "accounts.renameClaude",
            json!({"accountId":rename,"name":"other"})
        )
        .await?["ok"],
        false
    );
    result(
        &mut peer,
        "accounts.renameClaude",
        json!({"accountId":rename,"name":"new label"}),
    )
    .await?;
    assert_eq!(chats.info(chat)?.account.unwrap().name, "new label");
    assert!(owner.home.is_dir());
    assert_eq!(
        peer.call(
            "accounts.renameClaude",
            json!({"accountId":rename,"name":"again"})
        )
        .await?["ok"],
        false
    );
    result(
        &mut peer,
        "accounts.removeCodex",
        json!({"accountId":remove}),
    )
    .await?;
    assert!(revoked.home.is_dir());
    assert!(
        chats
            .select_agent_account(Provider::Codex, "review")
            .is_err()
    );
    assert_eq!(
        result(&mut peer, "accounts.list", json!({})).await?["accounts"],
        json!([])
    );
    assert_eq!(
        peer.call("agent.list", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
