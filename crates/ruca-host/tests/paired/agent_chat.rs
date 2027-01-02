#[path = "agent_chat/async_questions.rs"]
mod async_questions;
#[cfg(unix)]
#[path = "agent_chat/batch.rs"]
mod batch;
#[cfg(unix)]
#[path = "agent_chat/files.rs"]
mod files;
#[path = "agent_chat/find.rs"]
mod find;
#[path = "agent_chat/operations.rs"]
mod operations;
#[path = "agent_chat/questions.rs"]
mod questions;
#[path = "agent_chat/shared.rs"]
mod shared;
use super::{bots::result, peer::Peer, *};
use ruca_remote::{
    RuntimeRequest,
    agent_chat::{Command as Chat, Request},
};
use ruca_sessions::chat::Provider;
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn exact_chat_is_read_only_and_expires_with_its_catalog_registration() -> Result<()> {
    let temp = tempdir()?;
    let project = temp.path().join("work");
    fs::create_dir(&project)?;
    let profile = temp.path().join("profile");
    let catalog = Store::new(profile.clone());
    catalog.add_as(&project, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let chat = chats.create(&project, Provider::Codex)?;
    let other = chats.create(&project, Provider::Claude)?;
    chats.queue_add(chat, "selected".into())?;
    chats.queue_add(other, "private".into())?;
    let runtime = profile.join("runtime");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        false,
        &[("--share-agent-chat", Path::new(&chat.to_string()))],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let info = "agentSession.ensure";
    let base = json!({"sessionId":chat});
    let meta = result(&mut peer, info, base.clone()).await?;
    assert_eq!(meta["writable"], false);
    assert_eq!(meta["canRename"], false);
    for c in [&mut peer, &mut phone] {
        assert_eq!(
            c.call(
                "agentSession.rename",
                json!({"sessionId":chat,"revision":0,"title":"no"})
            )
            .await?["error"]["code"],
            "permission_denied"
        );
    }
    let models = result(&mut peer, "agentSession.modelCatalog", base.clone()).await?;
    assert_eq!(
        models["models"][0]["id"],
        ruca_sessions::chat::codex::MODELS[0].0
    );
    assert!(
        !models["models"][0]["efforts"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        result(&mut peer, "agentSession.options", base.clone()).await?["reasoningEffort"].is_null()
    );
    assert!(meta.get("cwd").is_none());
    assert_eq!(
        phone.call(info, base.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(info, json!({"sessionId":other})).await?["error"]["code"],
        "permission_denied"
    );
    let list = RuntimeRequest::Chat(Box::new(Request {
        chat,
        command: Chat::Queue {
            after: None,
            limit: 3,
        },
    }));
    let queue = inspect(Offer::read_file(&runtime)?, list).await?;
    assert_eq!(queue["result"]["queue"][0]["prompt"], "selected", "{queue}");
    assert!(!queue.to_string().contains("private"));
    for client in [&mut peer, &mut phone] {
        for method in [
            "ruca.agentSession.queuePause",
            "agentSession.queuedMessagesResume",
        ] {
            assert_eq!(
                client
                    .call(
                        method,
                        json!({"sessionId":chat,"version":queue["result"]["delivery"]["version"]})
                    )
                    .await?["error"]["code"],
                "permission_denied"
            );
        }
    }
    let deny = json!({"sessionId":chat,"messageId":queue["result"]["queue"][0]["id"],"revision":1,"action":"acquire","editId":Uuid::new_v4()});
    for c in [&mut peer, &mut phone] {
        assert_eq!(
            c.call("agentSession.queuedMessageEditHold", deny.clone())
                .await?["error"]["code"],
            "permission_denied"
        );
    }
    let msg = json!({"sessionId":chat,"requestId":Uuid::new_v4(),"prompt":"deny"});
    for method in ["agentSession.send", "ruca.agentSession.enqueue"] {
        assert_eq!(
            peer.call(method, msg.clone()).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        peer.call(
            "agentSession.setOption",
            json!({"sessionId":chat,"permission":"full-access"})
        )
        .await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        peer.call(
            "agentSession.threadGoal",
            json!({"sessionId":chat,"goal":"not allowed"})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(chats.queue_list(chat)?.len(), 1);
    catalog.remove(&project)?;
    catalog.add_as(&project, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(info, base).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[cfg(unix)]
fn install_chat_worker(bin: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir(bin)?;
    fs::set_permissions(bin, fs::Permissions::from_mode(0o700))?;
    let worker = bin.join("ruca-session");
    fs::copy(std::env::current_exe()?, &worker)?;
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700))?;
    let provider = bin.join("claude");
    fs::write(
        &provider,
        r#"#!/bin/sh
set -eu
cat > current
echo run >> count
if grep -q WAIT_FIXTURE current; then touch waiting; exec sleep 20; fi
printf '{"type":"result","subtype":"success","is_error":false,"session_id":"2bf93430-f394-4fc1-8769-bb49ee59e99a","result":"완료 verified"}\n'
"#,
    )?;
    crate::program::executable(&provider)?;
    Ok(())
}

#[cfg(unix)]
fn control_chat_command(bin: &Path, chat: Uuid) -> Result<Command> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command
        .env(
            "PATH",
            std::env::join_paths([bin, Path::new("/bin"), Path::new("/usr/bin")])?,
        )
        .arg("--control-agent-chat")
        .arg(chat.to_string())
        .arg("--chat-session-worker")
        .arg(bin.join("ruca-session"));
    Ok(command)
}

/// How a session stands, and what its worker and its program are at.
#[cfg(unix)]
fn why_it_runs(profile: &Path, session: Uuid) -> Result<Vec<String>> {
    let opened = ruca_sessions::Store::at(profile)?.open(session)?;
    let (state, stop) = (opened.info()?.state, opened.stop_requested()?);
    let mut found = vec![format!("{state:?}, stop asked: {stop}")];
    let path = format!("sessions/{session}/session.sqlite3");
    let [worker, program]: [u32; 2] = rusqlite::Connection::open(profile.join(path))?.query_row(
        "SELECT worker,pid FROM resource_root",
        [],
        |r| Ok([r.get(0)?, r.get(1)?]),
    )?;
    let mut run = |name: &str, args: &[&str]| -> Result<()> {
        let out = Command::new(name).args(args).output()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let told = text.lines().take_while(|line| *line != "Binary Images:");
        found.extend(told.map(str::to_owned));
        Ok(())
    };
    let columns = "pid,ppid,pgid,stat,wchan,etime,args";
    run("ps", &["-o", columns, "-p", &format!("{worker},{program}")])?;
    if cfg!(target_os = "macos") {
        run("/usr/bin/sample", &[&worker.to_string(), "1"])?;
    }
    Ok(found)
}

#[cfg(unix)]
#[tokio::test]
async fn control_chat_retries_are_bound_to_the_selected_message_and_turn() -> Result<()> {
    use std::io::Write;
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
    let runtime = profile.join("runtime");
    let command = control_chat_command(&bin, chat)?;
    let _host = start_command(command, &profile, "127.0.0.1:0", &runtime, None, &[])?;
    let mut peer = Peer::open(&runtime).await?;
    let base = json!({"sessionId":chat});
    let info = result(&mut peer, "agentSession.ensure", base.clone()).await?;
    assert_eq!(info["titleRevision"], 0);
    assert_eq!(info["canRename"], true);
    let models = result(&mut peer, "agentSession.modelCatalog", base.clone()).await?;
    assert_eq!(
        models["models"],
        json!(
            ruca_sessions::chat::CLAUDE_MODELS
                .iter()
                .map(|(id, name)| json!({"id":id,"name":name,"efforts":[]}))
                .collect::<Vec<_>>()
        )
    );
    let rename = RuntimeRequest::Chat(Box::new(Request {
        chat,
        command: Chat::Rename {
            revision: 0,
            title: Some("개인 대화".into()),
            clear: false,
        },
    }));
    assert_eq!(
        inspect(Offer::read_file(&runtime)?, rename).await?["result"]["revision"],
        1
    );
    assert_eq!(chats.info(chat)?.title.as_deref(), Some("개인 대화"));
    assert_eq!(
        peer.call(
            "agentSession.rename",
            json!({"sessionId":chat,"revision":0,"clear":true})
        )
        .await?["error"]["code"],
        "chat_changed"
    );
    let empty = result(&mut peer, "agent.read", json!({"id":chat})).await?;
    assert_eq!(empty["entries"], json!([]));
    let model = "agentSession.setOption";
    result(&mut peer, model, json!({"sessionId":chat,"model":"sonnet"})).await?;
    result(
        &mut peer,
        "agentSession.threadGoal",
        json!({"sessionId":chat,"goal":"Check examples"}),
    )
    .await?;
    assert_eq!(
        result(&mut peer, "agentSession.options", base.clone()).await?["model"],
        "sonnet"
    );
    let enqueue = "ruca.agentSession.enqueue";
    let msg = |text: &str| json!({"sessionId":chat,"requestId":Uuid::new_v4(),"prompt":text});
    let first = msg(&"대".repeat(40000));
    let item = result(&mut peer, enqueue, first.clone()).await?;
    assert_eq!(result(&mut peer, enqueue, first).await?, item);
    let second = result(&mut peer, enqueue, msg("second")).await?;
    let moved = result(
        &mut peer,
        "agentSession.queuedMessageMove",
        json!({"sessionId":chat,"id":second["id"],"revision":1,"before":item["id"]}),
    )
    .await?;
    assert_eq!(moved["revision"], 2);
    assert_eq!(
        result(
            &mut peer,
            "ruca.agentSession.queue",
            json!({"sessionId":chat,"limit":1})
        )
        .await?["nextAfter"],
        second["id"]
    );
    let send = "agentSession.queuedMessageSend";
    let mut selected = json!({"sessionId":chat,"id":item["id"],"revision":1});
    assert_eq!(peer.call(send, selected.clone()).await?["ok"], false);
    selected["revision"] = json!(2);
    result(&mut peer, "agentSession.queuedMessageDelete", selected).await?;
    let editor = Uuid::new_v4();
    let hold = RuntimeRequest::Chat(Box::new(Request {
        chat,
        command: Chat::Hold {
            message_id: serde_json::from_value(second["id"].clone())?,
            action: ruca_remote::agent_chat::HoldAction::Acquire,
            revision: 2,
            edit_id: editor,
        },
    }));
    assert_eq!(
        inspect(Offer::read_file(&runtime)?, hold).await?["result"]["status"],
        "held"
    );
    let q = result(&mut peer, "ruca.agentSession.queue", base.clone()).await?;
    assert_eq!(q["holds"][0]["id"], second["id"]);
    assert!(!q.to_string().contains(&editor.to_string()));
    let delivery = |command| {
        inspect(
            Offer::read_file(&runtime).unwrap(),
            RuntimeRequest::Chat(Box::new(Request { chat, command })),
        )
    };
    let paused = delivery(Chat::PauseQueue {
        version: q["delivery"]["version"].as_str().unwrap().to_owned(),
    })
    .await?;
    assert_eq!(paused["result"]["delivery"]["paused"], true);
    let late = msg("queued while paused");
    let queued = result(&mut peer, "agentSession.send", late.clone()).await?;
    assert_eq!(queued["queued"], true);
    assert_eq!(queued["queuePaused"], true);
    assert_eq!(result(&mut peer, "agentSession.send", late).await?, queued);
    assert!(!root.join("count").exists());
    let late_item = json!({"sessionId":chat,"id":queued["id"],"revision":1});
    assert_eq!(
        peer.call(send, late_item.clone()).await?["error"]["code"],
        "chat_queue_paused"
    );
    let stale = Chat::ResumeQueue {
        version: paused["result"]["delivery"]["version"]
            .as_str()
            .unwrap()
            .into(),
    };
    assert_eq!(delivery(stale).await?["error"]["code"], "chat_changed");
    let reviewed = result(
        &mut peer,
        "ruca.agentSession.queue",
        json!({"sessionId":chat,"limit":1}),
    )
    .await?;
    assert_eq!(reviewed["delivery"]["pending"], 2);
    assert_eq!(reviewed["queue"].as_array().unwrap().len(), 1);
    let resume = || Chat::ResumeQueue {
        version: reviewed["delivery"]["version"].as_str().unwrap().into(),
    };
    assert_eq!(delivery(resume()).await?["result"]["resumed"], true);
    assert_eq!(delivery(resume()).await?["result"]["replayed"], true);
    assert!(!root.join("count").exists());
    assert_eq!(chats.queue_holds(chat)?.len(), 1);
    result(&mut peer, "agentSession.queuedMessageDelete", late_item).await?;
    let mut edit = json!({"sessionId":chat,"id":second["id"],"revision":2,"prompt":"new text"});
    assert_eq!(
        peer.call("agentSession.queuedMessageUpdate", edit.clone())
            .await?["error"]["code"],
        "chat_edit_held"
    );
    assert_eq!(
        peer.call(
            send,
            json!({"sessionId":chat,"id":second["id"],"revision":2})
        )
        .await?["error"]["code"],
        "chat_edit_held"
    );
    edit["editId"] = json!(editor);
    result(&mut peer, "agentSession.queuedMessageUpdate", edit).await?;
    assert!(chats.queue_holds(chat)?.is_empty());
    let reviewed = json!({"sessionId":chat,"id":second["id"],"revision":3});
    let receipt = result(&mut peer, send, reviewed.clone()).await?;
    assert_eq!(result(&mut peer, send, reviewed).await?, receipt);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let rows = result(&mut peer, "agentSession.history", base.clone()).await?;
        let turn = &rows["turns"][0];
        if turn["state"] == "completed" {
            assert_eq!(turn["answer"], "완료 verified");
            assert_eq!(turn["prompt"], "new text");
            break;
        }
        anyhow::ensure!(
            turn["state"] != "failed" && Instant::now() < deadline,
            "turn did not complete: {turn}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let generated = result(
        &mut peer,
        "agentSession.regenerateName",
        json!({"sessionId":chat,"revision":1}),
    )
    .await?;
    assert_eq!(generated["title"], "new text");
    assert_eq!(generated["revision"], 2);
    assert_eq!(chats.info(chat)?.title.as_deref(), Some("new text"));
    let last = result(&mut peer, "agent.read", json!({"id":chat,"limit":1})).await?;
    assert_eq!(last["entries"][0]["text"], "완료 verified");
    assert_eq!(last["entries"][0]["role"], "assistant");
    assert_eq!(last["limited"], true);
    assert_eq!(last["state"], "done");
    let read = "agentSession.item";
    let mut part = json!({"sessionId":chat,"turn":receipt["turn"],"part":"answer","offset":1});
    assert_eq!(peer.call(read, part.clone()).await?["ok"], false);
    part["offset"] = json!(6);
    assert_eq!(result(&mut peer, read, part).await?["text"], " verified");
    let direct = msg("WAIT_FIXTURE");
    let active = result(&mut peer, "agentSession.send", direct.clone()).await?;
    assert_eq!(
        result(&mut peer, "agentSession.send", direct).await?,
        active
    );
    let until = Instant::now() + Duration::from_secs(60);
    while !root.join("waiting").exists() {
        anyhow::ensure!(Instant::now() < until, "second provider turn did not start");
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert_eq!(
        peer.call(
            "agentSession.close",
            json!({"sessionId":chat,"turn":receipt["turn"]})
        )
        .await?["error"]["code"],
        "chat_changed"
    );
    let attempt = json!({"sessionId":chat,"command":"clear","version":"unapproved","requestId":Uuid::new_v4()});
    assert_eq!(
        peer.call("agentSession.conversationCommand", attempt)
            .await?["error"]["code"],
        "permission_denied"
    );
    let cancel = "agentSession.cancel";
    assert_eq!(
        peer.call(cancel, json!({"sessionId":chat,"turn":receipt["turn"]}))
            .await?["ok"],
        false
    );
    let waiting = msg("after");
    let queued = result(&mut peer, "agentSession.send", waiting.clone()).await?;
    assert_eq!(queued["queued"], true);
    assert_eq!(
        result(&mut peer, "agentSession.send", waiting).await?,
        queued
    );
    assert_eq!(chats.queue_list(chat)?.len(), 1);
    let outline = result(
        &mut peer,
        "agentSession.conversationOutline",
        json!({"sessionId":chat,"limit":1}),
    )
    .await?;
    assert_eq!(outline["nextBefore"], active["turn"]);
    assert_eq!(outline["turns"][0]["title"], "WAIT_FIXTURE");
    result(
        &mut peer,
        cancel,
        json!({"sessionId":chat,"turn":active["turn"]}),
    )
    .await?;
    assert_eq!(fs::read_to_string(root.join("count"))?, "run\nrun\n");
    let until = Instant::now() + Duration::from_secs(60);
    let mut late = Some(Instant::now() + Duration::from_secs(8));
    loop {
        let turn = chats.history(chat, None, 1)?.remove(0);
        if !matches!(turn.state.as_str(), "queued" | "running") {
            break;
        }
        // Seen twice on macOS, of a stop that takes a quarter of a second. Past the capture of
        // the test, so that the log tells it too if the turn ends after all.
        if late.take_if(|at| Instant::now() > *at).is_some() {
            let why = why_it_runs(&profile, turn.session);
            writeln!(std::io::stderr(), "the canceled turn still runs: {why:#?}")?;
        }
        anyhow::ensure!(Instant::now() < until, "canceled provider did not stop");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    fs::remove_file(root.join("waiting"))?;
    let third = result(&mut peer, "agentSession.send", msg("WAIT_FIXTURE")).await?;
    while !root.join("waiting").exists() {
        anyhow::ensure!(Instant::now() < until, "third turn did not start");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let close = || {
        RuntimeRequest::Chat(Box::new(Request {
            chat,
            command: Chat::Close {
                turn: third["turn"].as_u64().unwrap(),
            },
        }))
    };
    let closed = inspect(Offer::read_file(&runtime)?, close()).await?;
    assert_eq!(closed["result"]["stopped"], true, "{closed}");
    assert_eq!(
        inspect(Offer::read_file(&runtime)?, close()).await?["result"]["stopped"],
        false
    );
    assert_eq!(chats.queue_list(chat)?.len(), 1);
    assert_eq!(chats.history(chat, None, 10)?.len(), 3);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn one_approved_chat_slot_survives_a_host_restart_without_authorizing_siblings() -> Result<()>
{
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let project = tmp.path().join("project");
    let bin = tmp.path().join("helpers");
    fs::create_dir(&project)?;
    fs::create_dir(&bin)?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
    let worker = bin.join("ruca-session");
    fs::write(&worker, "#!/bin/sh\nexit 23\n")?;
    crate::program::executable(&worker)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&project, ProjectKind::Folder)?;
    let slot = Uuid::new_v4();
    let runtime = profile.join("runtime");
    let mobile = profile.join("mobile");
    let open = |link: &Path, mobile: Option<&Path>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        command
            .arg("--create-agent-chat")
            .arg(slot.to_string())
            .arg("claude")
            .arg(&project)
            .arg("--chat-session-worker")
            .arg(&worker);
        start_command(command, &profile, "127.0.0.1:0", link, mobile, &[])
    };
    let host = open(&runtime, Some(&mobile))?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    assert!(chats.list()?.is_empty());
    let other = chats.create(&project, Provider::Claude)?;
    let mut peer = Peer::open(&runtime).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let support = "agentSession.createSupport";
    let create = "agentSession.create";
    let args = json!({"slot":slot});
    let offered = inspect(
        Offer::read_file(&runtime)?,
        RuntimeRequest::ChatCreate(None),
    )
    .await?;
    let worktree = offered["result"]["slots"][0]["worktreeId"]
        .as_str()
        .unwrap();
    assert!(worktree.starts_with("worktree-"));
    assert!(!offered.to_string().contains(project.to_str().unwrap()));
    assert_eq!(
        offered["result"],
        json!({"slots":[{"slot":slot,"provider":"claude","sessionId":null,"worktreeId":worktree}]})
    );
    assert_eq!(
        phone.call(support, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        phone.call(create, args.clone()).await?["error"]["code"],
        "permission_denied"
    );
    for extra in [
        json!({"slot":slot,"sessionId":other}),
        json!({"slot":slot,"cwd":"/"}),
        json!({"slot":slot,"provider":"codex"}),
    ] {
        assert_eq!(
            peer.call(create, extra).await?["error"]["code"],
            "invalid_params"
        );
    }
    assert_eq!(
        peer.call(create, json!({"slot":other})).await?["error"]["code"],
        "permission_denied"
    );
    let launch = json!({"operationId":slot,"agent":"claude","surface":"chat","target":{"kind":"existing","worktree":worktree}});
    assert_eq!(
        peer.call("agent.launchReplay", launch.clone()).await?["error"]["code"],
        "agent_launch_not_found"
    );
    assert_eq!(
        phone.call("agent.launch", launch.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let mut wrong = launch.clone();
    wrong["agent"] = "codex".into();
    assert_eq!(
        peer.call("agent.launch", wrong).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(chats.list()?.len(), 1);
    let created = inspect(
        Offer::read_file(&runtime)?,
        RuntimeRequest::ChatCreate(Some(slot)),
    )
    .await?;
    let id: Uuid = serde_json::from_value(created["result"]["sessionId"].clone())?;
    for method in ["agent.launch", "agent.launchReplay"] {
        let receipt = result(&mut peer, method, launch.clone()).await?;
        assert_eq!(receipt["orcaSessionId"], json!(id));
        assert_eq!(receipt["kind"], "chat");
    }
    let listed = result(
        &mut peer,
        "agent.list",
        json!({"worktreeId":worktree,"state":"waiting"}),
    )
    .await?;
    assert_eq!(listed["agents"].as_array().unwrap().len(), 1);
    let selected = listed["agents"][0].clone();
    assert_eq!(selected["orcaSessionId"], json!(id));
    assert!(!listed.to_string().contains(project.to_str().unwrap()));
    assert_eq!(
        result(&mut peer, "agent.show", json!({"id":id})).await?["places"][0],
        selected
    );
    assert_eq!(
        peer.call("agent.show", json!({"id":other})).await?["error"]["code"],
        "permission_denied"
    );
    assert_ne!(id, slot);
    assert_ne!(id, other);
    assert_eq!(created["result"]["replayed"], false);
    assert_eq!(
        result(&mut peer, create, args.clone()).await?["replayed"],
        true
    );
    assert_eq!(chats.list()?.len(), 2);
    assert_eq!(chats.info(id)?.cwd, project.canonicalize()?);
    let show = "agentSession.ensure";
    let selected = json!({"sessionId":id});
    assert_eq!(
        result(&mut peer, show, selected.clone()).await?["writable"],
        true
    );
    assert_eq!(
        peer.call(show, json!({"sessionId":other})).await?["error"]["code"],
        "permission_denied"
    );
    result(
        &mut peer,
        "ruca.agentSession.enqueue",
        json!({"sessionId":id,"requestId":Uuid::new_v4(),"prompt":"do not launch"}),
    )
    .await?;
    drop((peer, phone, host));
    let resumed = profile.join("resumed");
    let _host = open(&resumed, None)?;
    let mut peer = Peer::open(&resumed).await?;
    assert_eq!(
        peer.call(show, selected.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let restored = result(&mut peer, "agent.launchReplay", launch).await?;
    assert_eq!(restored["orcaSessionId"], json!(id));
    let recovered = result(&mut peer, create, args.clone()).await?;
    assert_eq!(recovered["sessionId"], json!(id));
    assert_eq!(recovered["replayed"], true);
    assert_eq!(chats.queue_list(id)?.len(), 1);
    assert!(chats.history(id, None, 1)?.is_empty());
    catalog.remove(&project)?;
    catalog.add_as(&project, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(create, args.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(show, selected).await?["error"]["code"],
        "permission_denied"
    );
    let fresh = profile.join("fresh");
    let _other_host = open(&fresh, None)?;
    let mut fresh = Peer::open(&fresh).await?;
    assert_eq!(
        fresh.call(create, args).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(chats.list()?.len(), 2);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn restart_offers_pin_the_reviewed_thread_and_continue_at_most_once() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir()?;
    let root = tmp.path().join("workspace");
    let profile = tmp.path().join("profile");
    let bin = tmp.path().join("bin");
    fs::create_dir(&root)?;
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
printf 'started\n' >> starts
printf '%s\n' "$@" > args
/bin/cat > received
echo '{"type":"thread.started","thread_id":"11111111-1111-4111-8111-111111111111"}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"resumed"}}'
echo '{"type":"turn.completed","usage":{"input_tokens":17,"cached_input_tokens":11,"output_tokens":8}}'
"#,
    )?;
    crate::program::executable(&provider)?;
    Store::new(profile.clone()).add_as(&root, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let active = chats.create(&root, Provider::Codex)?;
    let other = chats.create(&root, Provider::Codex)?;
    let read = chats.create(&root, Provider::Codex)?;
    let thread = "11111111-1111-4111-8111-111111111111";
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3"))?;
    db.execute("UPDATE chats SET thread=?", [thread])?;
    for id in [active, other, read] {
        db.execute("INSERT INTO turns(chat,session,state,prompt,answer,created) VALUES(?,?,'interrupted','do not replay','partial',1)",
            rusqlite::params![id.to_string(),Uuid::new_v4().to_string()])?;
    }
    let runtime = profile.join("runtime");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.env(
        "PATH",
        std::env::join_paths([bin.as_path(), Path::new("/bin"), Path::new("/usr/bin")])?,
    )
    .arg("--control-agent-chat")
    .arg(active.to_string())
    .arg("--control-agent-chat")
    .arg(other.to_string())
    .arg("--share-agent-chat")
    .arg(read.to_string())
    .arg("--chat-session-worker")
    .arg(&worker);
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &runtime, None, &[])?;
    let mut peer = Peer::open(&runtime).await?;
    let mut another = Peer::open(&runtime).await?;
    let offers = inspect(Offer::read_file(&runtime)?, RuntimeRequest::ChatRecovery).await?;
    let open = &offers["result"]["sessions"];
    assert_eq!(open.as_array().unwrap().len(), 2, "{offers}");
    assert!(!offers.to_string().contains(thread));
    assert!(!offers.to_string().contains(&read.to_string()));
    let offer = |id: Uuid| {
        open.as_array()
            .unwrap()
            .iter()
            .find(|v| v["sessionId"] == json!(id))
            .unwrap()["turnItemId"]
            .clone()
    };
    let info = "agentSession.ensure";
    let resume = "agentSession.restartContinue";
    let manual = "agentSession.continueInterrupted";
    let request = json!({"sessionId":active,"turnItemId":offer(active)});
    let sibling = json!({"sessionId":other,"turnItemId":offer(other)});
    assert!(
        result(&mut peer, info, json!({"sessionId":read}))
            .await?
            .get("continuation")
            .is_none()
    );
    assert_eq!(
        peer.call(manual, json!({"sessionId":read,"turnItemId":offer(active)}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(
            manual,
            json!({"sessionId":other,"turnItemId":offer(active)})
        )
        .await?["ok"],
        false
    );
    result(
        &mut peer,
        "agentSession.restartResumableDismiss",
        sibling.clone(),
    )
    .await?;
    assert_eq!(peer.call(resume, sibling.clone()).await?["ok"], false);
    let current = result(&mut peer, info, json!({"sessionId":other})).await?;
    assert_eq!(current["continuation"]["turnItemId"], offer(other));
    db.execute(
        "UPDATE chats SET thread=? WHERE id=?",
        rusqlite::params![Uuid::new_v4().to_string(), other.to_string()],
    )?;
    assert_eq!(peer.call(manual, sibling).await?["ok"], false);
    let pending = chats.queue_add(active, "unsent".into())?;
    assert_eq!(peer.call(resume, request.clone()).await?["ok"], false);
    assert!(!root.join("starts").exists());
    chats.queue_edit(active, pending.id, pending.revision, None)?;
    let model = ruca_sessions::chat::codex::MODELS[0].0;
    let before = chats.interactive_codex(None)?;
    result(
        &mut peer,
        "agentSession.setOption",
        json!({"sessionId":active,"model":model}),
    )
    .await?;
    let effort = "ruca.agentSession.setEffort";
    assert_eq!(
        peer.call(
            effort,
            json!({"sessionId":active,"model":"wrong","effort":"high"})
        )
        .await?["ok"],
        false
    );
    assert_eq!(
        peer.call(
            effort,
            json!({"sessionId":active,"model":model,"effort":"bad"})
        )
        .await?["ok"],
        false
    );
    let saved = result(
        &mut peer,
        effort,
        json!({"sessionId":active,"model":model,"effort":"high"}),
    )
    .await?;
    assert_eq!(saved["reasoningEffort"], "high");
    assert_eq!(chats.interactive_codex(None)?, before);
    let (a, b) = tokio::join!(
        result(&mut peer, resume, request.clone()),
        result(&mut another, manual, request.clone())
    );
    let (a, b) = (a?, b?);
    assert_eq!(a["turn"], b["turn"]);
    assert_ne!(a["replayed"], b["replayed"]);
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let row = chats.history(active, None, 1)?.pop().unwrap();
        if row.state == "completed" {
            assert_eq!(row.answer, "resumed");
            break;
        }
        anyhow::ensure!(
            row.state != "failed" && Instant::now() < end,
            "Could not continue: {:?}",
            row.error
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(result(&mut peer, manual, request).await?["replayed"], true);
    assert_eq!(fs::read_to_string(root.join("starts"))?, "started\n");
    let arguments = fs::read_to_string(root.join("args"))?;
    assert!(arguments.contains(thread));
    assert!(arguments.contains("high"));
    let message = fs::read_to_string(root.join("received"))?;
    assert!(!message.contains("do not replay") && !message.contains("unsent"));
    assert_eq!(
        result(&mut peer, "agentSession.restartResumable", json!({})).await?["sessions"],
        json!([])
    );
    // Aggregate sharing is independent of message access. A separate
    // connection with only the usage grant can read neither prompts nor IDs.
    let usage_link = profile.join("usage");
    let mobile = profile.join("usage-mobile");
    let _usage_host = start(
        &profile,
        "127.0.0.1:0",
        &usage_link,
        Some(&mobile),
        false,
        &[("--share-workspace-usage", &root)],
    )?;
    let summary = inspect(
        Offer::read_file(&usage_link)?,
        RuntimeRequest::Usage(ruca_remote::usage::Query {
            worktree: root.to_string_lossy().into_owned(),
            days: 1,
            through_ms: None,
            daily: true,
        }),
    )
    .await?;
    let report = &summary["result"]["buckets"][0];
    assert_eq!(report["measuredTurns"], 1, "{summary}");
    assert_eq!(report["inputTokens"], 17);
    assert_eq!(report["cachedInputTokens"], 11);
    assert_eq!(report["outputTokens"], 8);
    assert!(
        !summary.to_string().contains(&active.to_string())
            && !summary.to_string().contains("resumed")
    );
    let mut stats = Peer::open(&usage_link).await?;
    assert_eq!(
        stats
            .call("agentSession.history", json!({"sessionId":active}))
            .await?["error"]["code"],
        "permission_denied"
    );
    let query = json!({"method":ruca_remote::usage::METHOD,"params":{"worktree":root}});
    assert_eq!(
        peer.call("usage.call", query.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call("usage.call", query.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        stats
            .call(
                "usage.call",
                json!({"method":"unknown","params":{"worktree":root}})
            )
            .await?["error"]["code"],
        "permission_denied"
    );
    let db = Store::new(profile);
    db.remove(&root)?;
    db.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        stats.call("usage.call", query).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn clearing_context_needs_a_distinct_review_and_legacy_surfaces_never_start_turns()
-> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let root = temp.path().join("work");
    fs::create_dir(&root)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&root, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&profile)?;
    let chats = sessions.chats()?;
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let create = || -> Result<_> {
        let id = chats.create(&root, Provider::Codex)?;
        let thread = Uuid::new_v4().to_string();
        db.execute(
            "UPDATE chats SET thread=? WHERE id=?",
            rusqlite::params![thread, id.to_string()],
        )?;
        db.execute("INSERT INTO turns(chat,session,state,prompt,answer,created) VALUES(?,?,'completed','old','answer',1)",rusqlite::params![id.to_string(),Uuid::new_v4().to_string()])?;
        Ok((id, thread))
    };
    let (id, thread) = create()?;
    let (read, _) = create()?;
    let (other, _) = create()?;
    let context = chats.chat_context(id)?;
    let version = context.version.unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.args([
        "--share-agent-chat",
        &id.to_string(),
        "--share-agent-chat",
        &read.to_string(),
        "--allow-chat-clear",
        &id.to_string(),
        &version,
    ]);
    let link = profile.join("link");
    let phone = profile.join("mobile");
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, Some(&phone), &[])?;
    let mut peer = Peer::open(&link).await?;
    let mut mobile = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(phone)?, "mobile")?,
        false,
    )
    .await?;
    let command = "agentSession.conversationCommand";
    let request = Uuid::new_v4();
    let apply = json!({"sessionId":id,"command":"clear","version":version,"requestId":request});
    let read_cmd = "agentSession.commands";
    let status = result(&mut peer, read_cmd, json!({"sessionId":id})).await?;
    assert_eq!(status["commands"], json!(["clear"]));
    assert_eq!(status["context"]["version"], version);
    assert!(!status.to_string().contains(&thread));
    assert_eq!(
        result(&mut peer, read_cmd, json!({"sessionId":read})).await?["commands"],
        json!([])
    );
    for method in ["agentSession.hold", "agentSession.release"] {
        let body = json!({"sessionId":id,"holderId":"desktop-1"});
        assert_eq!(peer.call(method, body.clone()).await?["ok"], true);
        assert_eq!(
            mobile.call(method, body).await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            peer.call(method, json!({"sessionId":other,"holderId":"desktop-1"}))
                .await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            peer.call(method, json!({"sessionId":id,"holderId":""}))
                .await?["error"]["code"],
            "invalid_params"
        );
    }
    let legacy = "agentSession.restartResume";
    assert_eq!(
        result(&mut peer, legacy, json!({"sessionIds":[id]})).await?["results"],
        json!([])
    );
    assert_eq!(
        peer.call(legacy, json!({"sessionIds":[other]})).await?["error"]["code"],
        "permission_denied"
    );
    assert!(sessions.list()?.is_empty());
    assert!(chats.queue_holds(id)?.is_empty());
    assert_eq!(
        mobile.call(command, apply.clone()).await?["error"]["code"],
        "permission_denied"
    );
    for (key, value) in [
        ("sessionId", json!(read)),
        ("command", json!("compact")),
        ("version", json!("wrong")),
        ("force", json!(true)),
    ] {
        let mut body = apply.clone();
        body[key] = value;
        assert_eq!(peer.call(command, body).await?["ok"], false);
    }
    let pending = chats.queue_add(id, "later".into())?;
    assert_eq!(
        peer.call(command, apply.clone()).await?["error"]["code"],
        "chat_changed"
    );
    assert_eq!(chats.thread(id)?.as_ref(), Some(&thread));
    chats.queue_edit(id, pending.id, 1, None)?;
    let change = RuntimeRequest::Chat(Box::new(Request {
        chat: id,
        command: Chat::ClearContext {
            command: "clear".into(),
            version,
            request_id: request,
        },
    }));
    let done = inspect(Offer::read_file(&link)?, change).await?;
    assert_eq!(
        done["result"]["afterTurn"],
        context.last_turn.unwrap(),
        "{done}"
    );
    assert_eq!(done["result"]["replayed"], false);
    assert!(chats.thread(id)?.is_none());
    assert_eq!(chats.history(id, None, 10)?[0].answer, "answer");
    assert_eq!(
        result(&mut peer, command, apply.clone()).await?["replayed"],
        true
    );
    assert_eq!(
        result(&mut peer, read_cmd, json!({"sessionId":id})).await?["commands"],
        json!([])
    );
    assert_eq!(
        peer.call(
            "agentSession.close",
            json!({"sessionId":id,"turn":context.last_turn})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    catalog.remove(&root)?;
    catalog.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(legacy, json!({"sessionIds":[id]})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(command, apply).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn approval_authority_never_implies_history_access_or_goes_to_a_viewer() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let root = tmp.path().join("work");
    fs::create_dir(&root)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&root, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&profile)?;
    let chats = sessions.chats()?;
    let responder = chats.create(&root, Provider::Gemini)?;
    let reader = chats.create(&root, Provider::Gemini)?;
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--answer-agent-approval", Path::new(&responder.to_string())),
            ("--share-agent-chat", Path::new(&reader.to_string())),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let pending = "ruca.agentSession.approvals";
    let decide = "agentSession.respondToApproval";
    let ask = json!({"sessionId":responder});
    let answer = json!({"sessionId":responder, "turnId":Uuid::new_v4(), "itemId":Uuid::new_v4(),
        "expectedRevision":1,"optionId":"once","requestId":Uuid::new_v4()});
    let page = inspect(
        Offer::read_file(&link)?,
        RuntimeRequest::Chat(Box::new(Request {
            chat: responder,
            command: Chat::Approvals {},
        })),
    )
    .await?;
    assert_eq!(
        page["result"],
        json!({"sessionId":responder,"approvals":[]})
    );
    let mut wrong = answer.clone();
    wrong["sessionId"] = json!(reader);
    for (method, params) in [
        (pending, json!({"sessionId":reader})),
        ("agentSession.history", ask.clone()),
        ("agentSession.ensure", ask.clone()),
        ("agentSession.cancel", ask.clone()),
        (decide, wrong),
        (decide, answer.clone()),
    ] {
        assert_eq!(
            peer.call(method, params).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        phone.call(pending, ask.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        phone.call(decide, answer.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let mut malformed = answer;
    malformed["always"] = true.into();
    assert_eq!(
        peer.call(decide, malformed).await?["error"]["code"],
        "invalid_params"
    );
    assert!(sessions.list()?.is_empty());
    assert!(chats.history(responder, None, 10)?.is_empty());
    catalog.remove(&root)?;
    catalog.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(pending, ask).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
