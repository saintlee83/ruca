use super::{peer::Peer, *};
use orca_sessions::{Store as Sessions, chat::Provider};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn session_titles_use_only_granted_chats_and_treat_transcript_hints_as_untrusted()
-> Result<()> {
    let data = tempdir()?;
    let profile = data.path().join("profile");
    let chats = Sessions::at(&profile)?.chats()?;
    let import = |file_name: &str, prompt: &str| -> Result<_> {
        let native = Uuid::new_v4();
        let file = data.path().join(file_name);
        fs::write(&file,json!({"type":"user","timestamp":"2026-01-01T00:00:00Z","sessionId":native,"message":{"content":prompt}}).to_string())?;
        let chat = chats.import(&file, Some(Provider::Claude), None, data.path())?;
        Ok((chat, native, file))
    };
    let (chat, id, _) = import(
        "granted.jsonl",
        "<system-reminder>PRIVATE</system-reminder>\nFix sorting",
    )?;
    let (private_chat, private_id, private_path) = import("private.jsonl", "private title")?;
    let link = profile.join("runtime.link");
    let mobile = profile.join("mobile.link");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--share-session-title").arg(chat.to_string());
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut peer = Peer::open(&link).await?;
    const METHOD: &str = "aiVault.resolveSessionTitles";
    let visible = json!({"agent":"claude","sessionId":id,"transcriptPath":private_path});
    let all = json!({"requests":[visible,{"agent":"claude","sessionId":format!(" {id} ")},{"agent":"codex","sessionId":id},{"agent":"claude","sessionId":private_id},{"agent":"claude","sessionId":private_chat}]});
    assert_eq!(
        peer.call(METHOD, all.clone()).await?["result"],
        json!({"titles":[{"agent":"claude","sessionId":id,"title":"Fix sorting","kind":"fallback"}]})
    );
    for bad in [
        json!({"requests":[{"agent":"gemini","sessionId":"x"}]}),
        json!({"requests":vec![visible;65]}),
        json!({"requests":[{"agent":"claude","sessionId":"x","transcriptPath":""}]}),
    ] {
        assert_eq!(
            peer.call(METHOD, bad).await?["error"]["code"],
            "invalid_params"
        );
    }
    let mut phone = Peer::authenticate(
        orca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call(METHOD, all.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let closed = profile.join("closed.link");
    let _closed = start(&profile, "127.0.0.1:0", &closed, None, false, &[])?;
    assert_eq!(
        Peer::open(&closed).await?.call(METHOD, all).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn session_search_consent_requires_an_independent_write_grant() -> Result<()> {
    let data = tempdir()?;
    let profile = data.path().join("profile");
    fs::create_dir(&profile)?;
    let mut children = Vec::new();
    let mut links = Vec::new();
    for (name, grant) in [
        ("closed", None),
        ("reader", Some("--share-session-search")),
        ("manager", Some("--manage-session-search")),
    ] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        if let Some(g) = grant {
            cmd.arg(g);
        }
        let link = data.path().join(name);
        let mobile = data.path().join(format!("{name}.phone"));
        children.push(start_command(
            cmd,
            &profile,
            "127.0.0.1:0",
            &link,
            Some(&mobile),
            &[],
        )?);
        links.push((link, mobile));
    }
    let mut closed = Peer::open(&links[0].0).await?;
    let mut reader = Peer::open(&links[1].0).await?;
    let mut manager = Peer::open(&links[2].0).await?;
    let mut phone = Peer::authenticate(
        orca_transport::offer::ParsedOffer::read_for(fs::File::open(&links[2].1)?, "mobile")?,
        false,
    )
    .await?;
    let status = "aiVault.searchStatus";
    let write = "aiVault.setSearchEnabled";
    for peer in [&mut phone, &mut closed] {
        assert_eq!(
            peer.call(status, json!({})).await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            peer.call(write, json!({"enabled":true})).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        reader.call(write, json!({"enabled":true})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        reader.call(status, json!({})).await?["result"]["enabled"],
        false
    );
    for bad in [
        json!({}),
        json!({"enabled":"yes"}),
        json!({"enabled":true,"root":"elsewhere"}),
    ] {
        assert_eq!(
            manager.call(write, bad).await?["error"]["code"],
            "invalid_params"
        );
    }
    assert_eq!(
        manager.call(write, json!({"enabled":true})).await?["result"]["phase"],
        "current"
    );
    assert_eq!(
        reader.call(status, json!({})).await?["result"]["enabled"],
        true
    );
    let off = manager.call(write, json!({"enabled":false})).await?;
    assert_eq!(
        reader.call(status, json!({})).await?["result"],
        off["result"]
    );
    Ok(())
}
