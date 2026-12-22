use super::{peer::Peer, *};
use ruca_transport::offer::ParsedOffer;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

#[tokio::test]
async fn agent_update_grants_manual_version_gate_and_completion_events() -> Result<()> {
    let profile = tempdir()?;
    let tools = tempdir()?;
    for root in [&profile, &tools] {
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700))?;
    }
    let codex = tools.path().join("codex");
    let script = "#!/bin/sh\n[ \"$#\" = 1 ] && [ \"$1\" = --version ] || exit 11\nprintf 'codex-cli 0.125.0\\n'\n";
    fs::write(&codex, script)?;
    fs::set_permissions(&codex, fs::Permissions::from_mode(0o700))?;
    let runtime = profile.path().join("runtime");
    let mobile = profile.path().join("mobile");
    let mut cli = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cli.arg("--allow-agent-cli-update")
        .arg(format!("codex={}", codex.display()));
    let _host = start_command(
        cli,
        profile.path(),
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        &[],
    )?;
    let mut publisher = Peer::open(&runtime).await?;
    let mut listener = Peer::open(&runtime).await?;
    let mut mobile = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let check = "agentCliUpdate.check";
    let run = "agentCliUpdate.run";
    let sub = "agentCliUpdate.subscribe";
    assert_eq!(
        publisher
            .call(check, json!({"agents":["future","future","unknown"]}))
            .await?["result"],
        json!({"updates":[]})
    );
    assert_eq!(
        publisher
            .call(check, json!({"agents":vec!["x";65]}))
            .await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        publisher
            .call(run, json!({"agent":"codex","args":["--else"]}))
            .await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        publisher.call(run, json!({"agent":"kimi"})).await?["error"]["code"],
        "permission_denied"
    );
    for method in [check, run, sub] {
        assert_eq!(
            mobile.call(method, json!({"agent":"codex"})).await?["error"]["code"],
            "permission_denied"
        );
    }
    listener.send("follow", sub, Value::Null).await?;
    let frame = listener.recv().await?;
    assert_eq!(frame["result"], json!({"agent":null}));
    assert_eq!(frame["streaming"], true);
    let manual = publisher.call(run, json!({"agent":"codex"})).await?;
    assert_eq!(manual["result"]["ok"], false);
    assert!(
        manual["result"]["output"]
            .as_str()
            .unwrap()
            .contains("Run this to update:")
    );
    assert!(manual["result"].get("command").is_none());
    let ended = listener.recv().await?;
    assert_eq!(ended["id"], "follow");
    assert_eq!(ended["result"], json!({"agent":"codex"}));
    let substitute = tools.path().join("new");
    fs::write(&substitute, script)?;
    fs::set_permissions(&substitute, fs::Permissions::from_mode(0o700))?;
    fs::rename(substitute, &codex)?;
    let stale = publisher.call(run, json!({"agent":"codex"})).await?;
    assert!(
        stale["result"]["output"]
            .as_str()
            .unwrap()
            .contains("changed")
    );
    let readonly = profile.path().join("readonly");
    let mut cli = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cli.arg("--share-agent-cli")
        .arg(format!("codex={}", codex.display()));
    let _host = start_command(cli, profile.path(), "127.0.0.1:0", &readonly, None, &[])?;
    assert_eq!(
        Peer::open(&readonly)
            .await?
            .call(run, json!({"agent":"codex"}))
            .await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn a_selected_installation_and_consent_grant_cannot_run_an_automatic_update() -> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let home = temp.path().join("owner");
    let config = home.join("settings");
    let tools = temp.path().join("bin");
    for path in [&profile, &home, &config, &tools] {
        fs::create_dir(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let claude = tools.join("claude");
    fs::write(&claude, "#!/bin/sh\ntouch \"$HOME/unexpected\"\nexit 17\n")?;
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700))?;
    let command = || {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        cli.env("HOME", &home)
            .env("CLAUDE_CONFIG_DIR", &config)
            .arg("--share-agent-cli")
            .arg(format!("claude={}", claude.display()));
        cli
    };
    let get = "agentCliUpdate.consentGet";
    let set = "agentCliUpdate.consentSet";
    let plan = "agentCliUpdate.autoPlan";
    let run = "agentCliUpdate.autoRun";
    let receipts = "agentCliUpdate.autoReceipts";
    let result = "agentCliUpdate.autoResult";
    let link = profile.join("read");
    {
        let _host = start_command(command(), &profile, "127.0.0.1:0", &link, None, &[])?;
        let mut peer = Peer::open(&link).await?;
        for method in [get, set, plan, run, receipts, result] {
            assert_eq!(
                peer.call(method, json!({})).await?["error"]["code"],
                "permission_denied"
            );
        }
    }
    let link = profile.join("consent");
    let mobile = profile.join("mobile");
    let mut consent = command();
    consent.arg("--allow-agent-cli-consent");
    let _host = start_command(consent, &profile, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    for method in [get, set, plan, run, receipts, result] {
        assert_eq!(
            phone.call(method, json!({})).await?["error"]["code"],
            "permission_denied"
        );
    }
    let caps = peer.call("status.get", json!({})).await?["result"]["capabilities"].clone();
    assert!(
        caps.as_array()
            .unwrap()
            .contains(&json!("agent-cli-consent.v1"))
    );
    assert!(
        !caps
            .as_array()
            .unwrap()
            .contains(&json!("agent-cli-auto-update.v1"))
    );
    let original = peer.call(get, json!({})).await?["result"].clone();
    assert_eq!(original["canAuto"], false);
    let change = json!({"mode":"off","expectedRevision":original["revision"]});
    let updated = peer.call(set, change.clone()).await?["result"].clone();
    assert_eq!(updated["effective"], "off");
    assert_eq!(
        peer.call(set, change).await?["error"]["code"],
        "agent_consent_changed"
    );
    assert_eq!(
        peer.call(
            set,
            json!({"mode":"auto","expectedRevision":updated["revision"]})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(plan, json!({"agent":"claude"})).await?["result"],
        Value::Null
    );
    assert_eq!(
        peer.call(
            run,
            json!({"agent":"claude","requestId":"no","targetVersion":"2.0.0",
        "expectedRevision":updated["revision"]})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(receipts, Value::Null).await?["result"]["receipts"],
        json!([])
    );
    assert!(peer.call(result, json!({"requestId":"no"})).await?["result"].is_null());
    assert!(!home.join("unexpected").exists());
    Ok(())
}
