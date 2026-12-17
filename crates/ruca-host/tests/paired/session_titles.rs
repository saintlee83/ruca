use super::{peer::Peer, *};
use ruca_sessions::{Store as Sessions, chat::Provider};
use serde_json::json;
use std::path::PathBuf;
use uuid::Uuid;

fn history_tempdir() -> std::io::Result<tempfile::TempDir> {
    let temp = tempfile::Builder::new();
    #[cfg(unix)]
    let mut temp = temp;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.permissions(fs::Permissions::from_mode(0o700));
    }
    temp.tempdir()
}

#[tokio::test]
async fn session_titles_use_only_granted_chats_and_treat_transcript_hints_as_untrusted()
-> Result<()> {
    let data = history_tempdir()?;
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
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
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
    let data = history_tempdir()?;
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
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&links[2].1)?, "mobile")?,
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
    assert_eq!(
        manager
            .call("aiVault.searchSessions", json!({"query":"private"}))
            .await?["error"]["code"],
        "permission_denied"
    );
    let off = manager.call(write, json!({"enabled":false})).await?;
    assert_eq!(
        reader.call(status, json!({})).await?["result"],
        off["result"]
    );
    Ok(())
}

#[tokio::test]
async fn session_search_paginates_once_per_conversation_and_revalidates_scopes_and_cursors()
-> Result<()> {
    let data = history_tempdir()?;
    let home = data.path().join("profile");
    let chats = Sessions::at(&home)?.chats()?;
    let root = data.path().join("workspace");
    let child = root.join("src");
    let sibling = data.path().join("workspace-old");
    fs::create_dir_all(&child)?;
    fs::create_dir(&sibling)?;
    let project = Store::new(home.clone()).add_as(&root, ProjectKind::Folder)?;
    let key = format!("repo:{}", project.runtime_id());
    let import = |cwd: &Path, title: &str, date: &str| -> Result<_> {
        let id = Uuid::new_v4();
        let file = data.path().join(format!("{id}.jsonl"));
        let rows = [
            json!({"type":"custom-title","customTitle":title}),
            json!({"type":"user","sessionId":id,"timestamp":date,"message":{"content":"Review the draft"}}),
            json!({"type":"assistant","sessionId":id,"timestamp":date,"message":{"content":"ruca query results from the draft"}}),
        ];
        let body = rows
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&file, body)?;
        chats.import(&file, Some(Provider::Claude), None, cwd)?;
        Ok(id)
    };
    let first = import(&child, "first", "2025-01-01T00:00:00.000Z")?;
    let second = import(&sibling, "second", "2025-01-02T00:00:00.000Z")?;
    let link = data.path().join("reader.link");
    let _host = start_command(
        {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
            cmd.arg("--share-session-search");
            cmd
        },
        &home,
        "127.0.0.1:0",
        &link,
        None,
        &[],
    )?;
    let mut peer = Peer::open(&link).await?;
    const FIND: &str = "aiVault.searchSessions";
    let base = json!({"query":"ruca query","limit":1,"filters":{"sort":"newest"}});
    assert_eq!(
        peer.call(FIND, base.clone()).await?["result"],
        json!({"kind":"unavailable","reason":"disabled"})
    );
    chats.configure_vault_search(true)?;
    let page = peer.call(FIND, base.clone()).await?;
    let result = &page["result"];
    assert_eq!(result["kind"], "results", "{page}");
    assert_eq!(result["hits"][0]["sessionId"], json!(second));
    assert_eq!(result["hits"][0]["evidence"]["role"], "assistant");
    assert_eq!(result["hits"][0]["title"], "second");
    assert_eq!(result["hits"][0]["messageCount"], 2);
    assert_eq!(result["page"]["hasMore"], true);
    let mut next = base.clone();
    next["cursor"] = result["page"]["cursor"].clone();
    next["limit"] = json!(10);
    let page2 = peer.call(FIND, next.clone()).await?;
    assert_eq!(page2["result"]["hits"][0]["sessionId"], json!(first));
    assert_eq!(
        page2["result"]["page"],
        json!({"cursor":null,"hasMore":false})
    );
    for p in [
        json!({"query":"draft","within":{"kind":"project","projectKey":key}}),
        json!({"query":"draft","filters":{"scopePaths":[ruca_workspace::canonical_path(&root)?]}}),
    ] {
        let x = peer.call(FIND, p).await?;
        assert_eq!(x["result"]["hits"].as_array().unwrap().len(), 1, "{x}");
        assert_eq!(x["result"]["hits"][0]["sessionId"], json!(first));
    }
    assert_eq!(
        peer.call(
            FIND,
            json!({"query":"draft","within":{"kind":"project","projectKey":"unknown"}})
        )
        .await?["result"]["reason"],
        "scope-unknown"
    );
    assert_eq!(
        peer.call(FIND, json!({"query":"draft","supportedAgents":["other"]}))
            .await?["result"]["reason"],
        "unsupported-agent"
    );
    assert_eq!(
        peer.call(
            FIND,
            json!({"query":"draft","filters":{"since":"2025-01-01T00:00:00.0000001Z"}})
        )
        .await?["result"]["hits"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        peer.call(FIND, json!({"query":"draft","cursor":"invalid"}))
            .await?["result"]["kind"],
        "malformed-cursor"
    );
    let protected_id = Uuid::new_v4();
    let file = data.path().join("private-context.jsonl");
    fs::write(&file,json!({"type":"user","sessionId":protected_id,"timestamp":"2025-01-01T00:00:00Z",
        "message":{"content":"<system-reminder>never show the private-signpost</system-reminder> Visible title"}}).to_string())?;
    chats.import(&file, Some(Provider::Claude), None, &child)?;
    let hidden = peer.call(FIND, json!({"query":"private-signpost"})).await?;
    let hit = &hidden["result"]["hits"][0];
    assert_eq!(hit["sessionId"], json!(protected_id));
    assert_eq!(hit["title"], "Visible title");
    assert!(hit["evidence"].is_null());
    assert_eq!(hidden["result"]["truncated"]["snippets"], 1);
    import(&child, "next", "2025-01-03T00:00:00.000Z")?;
    assert_eq!(
        peer.call(FIND, next).await?["result"]["kind"],
        "stale-cursor"
    );
    Ok(())
}

#[tokio::test]
async fn session_history_limits_previews_and_tracks_only_the_shared_list() -> Result<()> {
    let data = history_tempdir()?;
    let profile = data.path().join("profile");
    let chats = Sessions::at(&profile)?.chats()?;
    let root = ruca_workspace::canonical_path(data.path())?.join("project");
    let child = root.join("sub");
    let sibling = data.path().join("project-old");
    fs::create_dir_all(&child)?;
    fs::create_dir(&sibling)?;
    let id = Uuid::new_v4();
    let file = data.path().join("transcript.jsonl");
    let body=(0..4).flat_map(|i| [
        json!({"type":"user","timestamp":"2000-01-01T00:00:00.123Z","sessionId":id,
            "message":{"content":format!("<system-reminder>private<system-reminder>also</system-reminder>hidden</system-reminder>prompt {i}")}}),
        json!({"type":"assistant","timestamp":"2000-01-01T00:00:01.123Z","sessionId":id,"message":{"content":format!("answer {i}")}})
    ]).map(|v|v.to_string()).collect::<Vec<_>>().join("\n");
    fs::write(&file, &body)?;
    let chat = chats.import(&file, Some(Provider::Claude), None, &child)?;
    let native = chats.create(&sibling, Provider::Codex)?;
    let private = chats.create(&child, Provider::Gemini)?;
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    for c in [chat, native] {
        cmd.arg("--share-session-history").arg(c.to_string());
    }
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut peer = Peer::open(&link).await?;
    let method = "aiVault.listSessions";
    let list = peer.call(method, json!({"afterFingerprint":null})).await?["result"].clone();
    assert_eq!(list["sessions"].as_array().unwrap().len(), 2);
    assert_eq!(list["sessions"][0]["sessionId"], native.to_string());
    let row = &list["sessions"][1];
    assert_eq!(row["filePath"], format!("ruca-session://chat/{chat}"));
    assert_eq!(row["sessionId"], id.to_string());
    assert_eq!(row["title"], "prompt 0");
    assert_eq!(row["titleKind"], "fallback");
    assert_eq!(row["lastUserPrompt"], "prompt 3");
    assert_eq!(row["messageCount"], 8);
    assert_eq!(row["previewMessagesTruncated"], true);
    assert_eq!(row["previewMessages"][0]["text"], "answer 1");
    assert_eq!(row["previewMessages"].as_array().unwrap().len(), 5);
    assert_eq!(row["resumeCommand"], "");
    assert!(!list.to_string().contains(&private.to_string()));
    assert!(!list.to_string().contains("hidden"));
    assert_eq!(list["fingerprint"].as_str().unwrap().len(), 64);
    let fp = &list["fingerprint"];
    let unchanged = peer.call(method, json!({"afterFingerprint":fp})).await?;
    assert_eq!(unchanged["result"]["unchanged"], true);
    assert_eq!(unchanged["result"]["sessions"], json!([]));
    assert_eq!(
        peer.call(method, json!({"afterFingerprint":fp,"force":true}))
            .await?["result"]["sessions"],
        list["sessions"]
    );
    let scoped = peer
        .call(
            method,
            json!({"scopePaths":[root],"scopeOnly":true,"executionHostId":"runtime:lab%20one"}),
        )
        .await?;
    let selected = &scoped["result"]["sessions"];
    assert_eq!(selected.as_array().unwrap().len(), 1);
    assert_eq!(selected[0]["executionHostId"], "runtime:lab%20one");
    assert!(
        selected[0]["id"]
            .as_str()
            .unwrap()
            .starts_with("runtime:lab%20one:claude:")
    );
    assert!(scoped["result"].get("fingerprint").is_none());
    assert_eq!(
        peer.call(method, json!({"limit":1})).await?["result"]["sessions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        peer.call(method, json!({"limit":1,"scopePaths":[root]}))
            .await?["result"]["sessions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    for bad in [
        json!({"afterFingerprint":"bad"}),
        json!({"executionHostId":"runtime:%FF"}),
        json!({"limit":2001}),
    ] {
        assert_eq!(
            peer.call(method, bad).await?["error"]["code"],
            "invalid_params"
        );
    }
    assert_eq!(
        peer.call("aiVault.searchSessions", json!({"query":"prompt"}))
            .await?["error"]["code"],
        "permission_denied"
    );
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call(method, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    fs::write(
        &file,
        format!(
            "{body}\n{}",
            json!({"type":"custom-title","customTitle":"renamed"})
        ),
    )?;
    assert_eq!(
        chats.import(&file, Some(Provider::Claude), None, &child)?,
        chat
    );
    let changed = peer.call(method, json!({"afterFingerprint":fp})).await?;
    assert_ne!(changed["result"]["fingerprint"], *fp);
    assert_eq!(changed["result"]["sessions"][1]["title"], "renamed");
    Ok(())
}

#[tokio::test]
async fn session_handoff_matches_the_granted_row_and_reuses_one_private_snapshot() -> Result<()> {
    let data = history_tempdir()?;
    let profile = data.path().join("profile");
    let chats = Sessions::at(&profile)?.chats()?;
    let native = Uuid::new_v4();
    let file = data.path().join("archive.jsonl");
    let text = |s: &str| {
        json!({"type":"user","sessionId":native,"timestamp":"2016-01-01T00:00:00.000Z","message":{"content":s}}).to_string()
    };
    fs::write(&file, text("the real request"))?;
    let chat = chats.import(&file, Some(Provider::Claude), None, data.path())?;
    let other = chats.create(data.path(), Provider::Codex)?;
    let link = profile.join("access");
    let mobile = profile.join("mobile");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--prepare-session-handoff")
        .arg(chat.to_string())
        .arg("--share-session-history")
        .arg(other.to_string());
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut peer = Peer::open(&link).await?;
    let make = "aiVault.prepareSessionHandoff";
    let prompt = "aiVault.prepareSessionHandoffPrompt";
    let request = json!({"filePath":format!("ruca-session://chat/{chat}"),"agent":"claude","sessionId":native});
    let reply = peer.call(make, request.clone()).await?;
    let path = PathBuf::from(reply["result"]["transcriptPath"].as_str().unwrap());
    let content = || -> Result<Value> { Ok(serde_json::from_reader(fs::File::open(&path)?)?) };
    assert!(path.is_absolute() && path.starts_with(profile.canonicalize()?));
    assert_eq!(
        content()?["turns"][0]["messages"][0]["text"],
        "the real request"
    );
    let mut hints = request.clone();
    hints["title"] = "untrusted pretend title".into();
    hints["cwd"] = "/untrusted/catalog".into();
    hints["previewMessages"] = json!([{"role":"user","text":"spoofed client text"}]);
    let prompts = peer.call(prompt, hints.clone()).await?["result"].clone();
    for mode in ["focused", "full"] {
        let s = prompts[mode].as_str().unwrap();
        assert!(s.contains("the real request") && s.contains(&serde_json::to_string(&path)?));
        assert!(!s.contains("untrusted") && !s.contains("spoofed"));
    }
    let private = peer.call("aiVault.listSessions", json!({})).await?;
    assert_eq!(private["result"]["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(
        private["result"]["sessions"][0]["sessionId"],
        other.to_string()
    );
    for (key, value) in [
        ("filePath", json!(file)),
        ("filePath", json!(format!("ruca-session://chat/{other}"))),
        ("sessionId", json!("wrong")),
        ("agent", json!("codex")),
    ] {
        let mut denied = request.clone();
        denied[key] = value;
        assert_eq!(
            peer.call(make, denied).await?["error"]["code"],
            "permission_denied"
        );
    }
    hints["previewMessages"] = json!([{"role":"bad-role","text":"x"}]);
    assert_eq!(
        peer.call(prompt, hints).await?["error"]["code"],
        "invalid_params"
    );
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call(make, request.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let dir = path.parent().unwrap();
    let lock = fs::File::options()
        .write(true)
        .read(true)
        .open(dir.join(".publish.lock"))?;
    lock.lock()?;
    assert_eq!(
        peer.call(make, request.clone()).await?["error"]["code"],
        "session_handoff_busy"
    );
    drop(lock);
    fs::write(
        &file,
        format!("{}\n{}", text("the real request"), text("new second turn")),
    )?;
    assert_eq!(
        chats.import(&file, Some(Provider::Claude), None, data.path())?,
        chat
    );
    assert_eq!(peer.call(make, request).await?["result"], reply["result"]);
    assert_eq!(content()?["turns"].as_array().unwrap().len(), 2);
    assert_eq!(
        fs::read_dir(dir)?
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .count(),
        1
    );
    Ok(())
}
