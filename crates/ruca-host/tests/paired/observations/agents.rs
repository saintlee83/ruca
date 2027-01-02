//! Static launcher fixtures and synthetic local journal rows only.
use super::*;
use crate::bots::result;
use ruca_remote::agent_chat::{AVAILABILITY, COMPLETIONS};
use rusqlite::{Connection, params};

const TURNS: &str = "agentSession.subscribeTurnCompletions";
const AGENTS: &str = "agentSession.subscribeAvailability";
const STOP: &str = "agentSession.unsubscribe";

fn turn(db: &Connection, id: Uuid, state: &str, time: Option<u64>) -> Result<u64> {
    db.execute(
        "INSERT INTO turns(chat,session,state,prompt,answer,error,created,finished)
         VALUES(?,?,?,'private body','private reply','private error',1,?)",
        params![id.to_string(), Uuid::new_v4().to_string(), state, time],
    )?;
    Ok(db.last_insert_rowid() as u64)
}

async fn announced(peer: &mut Peer, capability: &str) -> Result<bool> {
    let caps = result(peer, "status.get", json!({})).await?;
    Ok(caps["capabilities"]
        .as_array()
        .unwrap()
        .contains(&json!(capability)))
}

async fn next(peer: &mut Peer) -> Result<Value> {
    loop {
        let reply = peer.recv().await?;
        if reply["_keepalive"] != true {
            return Ok(reply);
        }
    }
}

#[tokio::test]
async fn completion_watch_delivers_each_new_verdict_even_in_one_commit() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let work = tmp.path().join("work");
    fs::create_dir(&work)?;
    Store::new(profile.clone()).add_as(&work, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&profile)?;
    let chats = sessions.chats()?;
    let selected = chats.create(&work, Provider::Codex)?;
    let other = chats.create(&work, Provider::Claude)?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    turn(&db, selected, "completed", Some(999))?;
    let pending = turn(&db, selected, "running", None)?;
    let link = profile.join("runtime");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[
            ("--share-agent-chat", Path::new(&selected.to_string())),
            ("--share-agent-chat", Path::new(&other.to_string())),
        ],
    )?;
    let mut output = Vec::new();
    let mut expected = vec![(pending, "success")];
    let opts = Options {
        count: Some(3),
        topic: Topic::Completions {
            session: Some(selected),
        },
    };
    tokio::time::timeout(Duration::from_secs(20),
        watch::follow(Offer::read_file(&link)?,Route::Direct, opts, |frame| {
            if output.is_empty() {
                assert_eq!(frame["type"], "ready");
                let tx = db.unchecked_transaction()?;
                assert_eq!(tx.execute(
                    "UPDATE turns SET state='completed', finished=999 WHERE number=? AND state='running'",
                    [pending],
                )?,1);
                turn(&tx, other, "completed",Some(999))?;
                expected.push((turn(&tx, selected, "failed", Some(999))?, "failure"));
                let stopped = turn(&tx, selected, "interrupted", Some(999))?;
                tx.execute("UPDATE turns SET error='Session stopped by owner' WHERE number=?",[stopped])?;
                expected.push((stopped, "cancellation"));
                turn(&tx, selected, "interrupted",Some(999))?;
                tx.commit()?;
            }
            output.push(frame);
            Ok(())
        })
    ).await??;
    assert_eq!(output.len(), 4);
    let key = &output[0]["subscriptionId"];
    let scope = &output[1]["completion"]["scope"];
    assert_eq!(scope["workspaceKind"], "folder");
    assert!(
        scope["workspaceId"]
            .as_str()
            .unwrap()
            .starts_with("worktree-")
    );
    for (index, (number, outcome)) in expected.iter().enumerate() {
        assert_eq!(
            output[index + 1],
            json!({
                "type":"completion","revision":index + 1,"subscriptionId":key,
                "completion":{"sessionId":selected,"scope":scope,"turnId":number.to_string(),
                    "outcome":outcome,"completedAt":999}
            })
        );
    }
    let text = json!(output).to_string();
    assert!(!text.contains("private"));
    assert!(!text.contains(&other.to_string()));
    assert!(!text.contains(work.to_string_lossy().as_ref()));
    assert!(sessions.list()?.is_empty());
    Ok(())
}

#[tokio::test]
async fn completion_watches_are_connection_local_and_reconnect_without_replay() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let work = tmp.path().join("work");
    fs::create_dir(&work)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&work, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let id = chats.create(&work, Provider::Claude)?;
    let other = chats.create(&work, Provider::Claude)?;
    let question = chats.create(&work, Provider::Claude)?;
    let approval = chats.create(&work, Provider::Gemini)?;
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--share-agent-chat", Path::new(&id.to_string())),
            ("--answer-agent-question", Path::new(&question.to_string())),
            ("--answer-agent-approval", Path::new(&approval.to_string())),
        ],
    )?;
    let mut first = Peer::open(&link).await?;
    let mut second = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert!(announced(&mut first, COMPLETIONS).await?);
    assert!(!announced(&mut first, AVAILABILITY).await?);
    assert!(!announced(&mut phone, COMPLETIONS).await?);
    let denied = "permission_denied";
    assert_eq!(phone.call(TURNS, json!({})).await?["error"]["code"], denied);
    assert_eq!(
        first.call(AGENTS, json!({})).await?["error"]["code"],
        denied
    );
    for chat in [other, question, approval, Uuid::new_v4()] {
        assert_eq!(
            first.call(TURNS, json!({"sessionId":chat})).await?["error"]["code"],
            denied
        );
    }
    for params in [
        json!({"sessionId":Uuid::nil()}),
        json!({"includePrompts":true}),
        json!({"includePrompts":"false"}),
        json!({"cursor":0}),
        json!({"ready":null}),
    ] {
        assert_eq!(
            first.call(TURNS, params).await?["error"]["code"],
            "invalid_params"
        );
    }
    let ready = result(
        &mut first,
        TURNS,
        json!({"ready":true,"includePrompts":false}),
    )
    .await?;
    let stop = json!({"subscriptionId":ready["subscriptionId"]});
    assert_eq!(ready["type"], "ready");
    assert_eq!(ready["revision"], 0);
    assert_eq!(
        first.call(TURNS, json!({})).await?["error"]["code"],
        "subscription_busy"
    );
    assert_eq!(
        second.call(STOP, stop.clone()).await?["error"]["code"],
        denied
    );
    assert_eq!(
        first.call("accounts.unsubscribe", stop.clone()).await?["error"]["code"],
        denied
    );
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    turn(&db, other, "completed", Some(1))?;
    let accepted = turn(&db, id, "completed", Some(2))?;
    let completion = next(&mut first).await?;
    assert_eq!(
        completion["result"]["completion"]["turnId"],
        accepted.to_string()
    );
    drop(first);
    turn(&db, id, "completed", Some(3))?;
    let fresh = result(&mut second, TURNS, json!({"sessionId":id,"ready":true})).await?;
    assert_eq!(fresh["type"], "ready");
    assert_ne!(fresh["subscriptionId"], ready["subscriptionId"]);
    assert_eq!(second.call(STOP, stop).await?["error"]["code"], denied);
    let wrong = json!({"subscriptionId":fresh["subscriptionId"],"sessionId":other});
    assert_eq!(second.call(STOP, wrong).await?["error"]["code"], denied);
    let later = turn(&db, id, "failed", Some(4))?;
    let answer = next(&mut second).await?;
    assert_eq!(answer["result"]["revision"], 1);
    assert_eq!(answer["result"]["completion"]["turnId"], later.to_string());
    let close = json!({"subscriptionId":fresh["subscriptionId"],"sessionId":id});
    assert_eq!(
        result(&mut second, STOP, close).await?["unsubscribed"],
        true
    );
    turn(&db, id, "completed", Some(5))?;
    // No opt-in control frame and no replay on the upstream-shaped request.
    second.send("quiet", TURNS, json!({})).await?;
    catalog.remove(&work)?;
    catalog.add_as(&work, ProjectKind::Folder)?;
    let ended = next(&mut second).await?;
    assert_eq!(ended["id"], "quiet");
    assert_eq!(ended["error"]["code"], denied);
    Ok(())
}

#[tokio::test]
async fn completion_watches_end_when_the_selected_account_or_chat_is_replaced() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let work = tmp.path().join("work");
    fs::create_dir(&work)?;
    Store::new(profile.clone()).add_as(&work, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    chats.add_account(Provider::Codex, "Original", None)?;
    let account = chats.create_with_account(&work, Provider::Codex, Some("Original"))?;
    let plain = chats.create(&work, Provider::Claude)?;
    let link = profile.join("runtime");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[
            ("--share-agent-chat", Path::new(&account.to_string())),
            ("--share-agent-chat", Path::new(&plain.to_string())),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let open = |id| json!({"sessionId":id,"ready":true});
    result(&mut peer, TURNS, open(account)).await?;
    chats.remove_account(Provider::Codex, "Original")?;
    chats.add_account(Provider::Codex, "Original", None)?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    turn(&db, account, "completed", Some(7))?;
    assert_eq!(next(&mut peer).await?["error"]["code"], "permission_denied");
    result(&mut peer, TURNS, open(plain)).await?;
    let tx = db.unchecked_transaction()?;
    tx.execute(
        "UPDATE chats SET created=created+1 WHERE id=?",
        [plain.to_string()],
    )?;
    turn(&tx, plain, "completed", Some(8))?;
    tx.commit()?;
    assert_eq!(next(&mut peer).await?["error"]["code"], "permission_denied");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn availability_checks_only_approved_launchers_without_running_them() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let bin = tmp.path().join("bin");
    let earlier = tmp.path().join("first");
    for dir in [&profile, &bin, &earlier] {
        fs::create_dir(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    let path = bin.join("codex");
    let moved = bin.join("disabled");
    let marker = tmp.path().join("unexpected-run");
    let make = |file: &Path| -> Result<()> {
        fs::write(
            file,
            "#!/bin/sh\necho ran > \"$WATCH_TEST_MARKER\"\nexit 99\n",
        )?;
        crate::program::executable(file)?;
        Ok(())
    };
    make(&path)?;
    make(&bin.join("copilot"))?;
    make(&bin.join("claude"))?;
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.env("HOME", tmp.path())
        .env(
            "PATH",
            std::env::join_paths([earlier.as_path(), bin.as_path()])?,
        )
        .env("WATCH_TEST_MARKER", &marker)
        .arg("--share-agent-cli")
        .arg(format!("codex={}", path.display()))
        .arg("--share-agent-cli")
        .arg(format!("copilot={}", bin.join("copilot").display()));
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert!(announced(&mut peer, AVAILABILITY).await?);
    assert!(!announced(&mut phone, AVAILABILITY).await?);
    assert!(!announced(&mut peer, COMPLETIONS).await?);
    assert_eq!(
        phone.call(AGENTS, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(TURNS, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    for params in [
        json!({"agents":["claude"]}),
        json!({"sessionId":Uuid::new_v4()}),
        json!({"run":true}),
    ] {
        assert_eq!(
            peer.call(AGENTS, params).await?["error"]["code"],
            "invalid_params"
        );
    }
    let mut frames = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(20),
        watch::follow(
            Offer::read_file(&link)?,
            Route::Direct,
            Options {
                count: Some(3),
                topic: Topic::Availability,
            },
            |event| {
                match frames.len() {
                    0 => fs::rename(&path, &moved)?,
                    1 => fs::rename(&moved, &path)?,
                    _ => (),
                }
                frames.push(event);
                Ok(())
            },
        ),
    )
    .await??;
    assert_eq!(frames.len(), 3);
    let token = &frames[0]["subscriptionId"];
    for (i, frame) in frames.iter().enumerate() {
        let (state, program) = if i == 1 {
            ("unknown", "missing")
        } else {
            ("available", "available")
        };
        assert_eq!(
            frame,
            &json!({
                "type":"availability","revision":i,"subscriptionId":token,
                "agents":[
                    {"agent":"codex","state":state,"chatProgram":program},
                    {"agent":"copilot","state":"available","chatProgram":"available"}
                ]
            })
        );
    }
    let again = result(&mut peer, AGENTS, json!({})).await?;
    assert_ne!(again["subscriptionId"], *token);
    assert_eq!(again["agents"], frames[0]["agents"]);
    assert_eq!(
        peer.call(STOP, json!({"subscriptionId":token})).await?["error"]["code"],
        "permission_denied"
    );
    make(&earlier.join("codex"))?;
    let hidden = next(&mut peer).await?;
    assert_eq!(
        hidden["result"]["agents"][0],
        json!({"agent":"codex","state":"unknown","chatProgram":"unknown"})
    );
    let replacement = bin.join("replacement");
    make(&replacement)?;
    fs::rename(&replacement, &path)?;
    assert_eq!(next(&mut peer).await?["error"]["code"], "permission_denied");
    assert_eq!(
        peer.call(AGENTS, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    assert!(!marker.try_exists()?);
    Ok(())
}
