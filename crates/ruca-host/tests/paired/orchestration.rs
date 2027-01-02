#[path = "orchestration/brief.rs"]
mod brief;
#[cfg(unix)]
#[path = "orchestration/coordinator.rs"]
mod coordinator;
#[path = "orchestration/lifecycle.rs"]
mod lifecycle;
#[path = "orchestration/party.rs"]
mod party;
use super::{
    bots::{register, result},
    peer::Peer,
    *,
};
use ruca_remote::{
    RuntimeRequest,
    orchestration::{Command as Run, Request},
};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn plan_tasks_and_gates_without_output_or_execution_rights() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let root = tmp.path().join("project");
    let other = tmp.path().join("other");
    let catalog = Store::new(profile.clone());
    for path in [&root, &other] {
        fs::create_dir(path)?;
        catalog.add_as(path, ProjectKind::Folder)?;
    }
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, &root, "selected")?;
    let foreign = register(&chats, &other, "other")?;
    chats.save_prompt(bot, "review", "private instructions")?;
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let gate = Uuid::new_v4();
    chats.create_gate(bot, gate, None, "Review now?", &["review".into()], None)?;
    let gate_key = format!("{bot}:{gate}");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--plan-runs", &root),
            ("--share-runs", &other),
            ("--decide-run-gate", Path::new(&gate_key)),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let current = "orchestration.runCurrent";
    let base = json!({"worktree":root});
    assert_eq!(
        phone.call(current, base.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        result(&mut peer, current, base.clone()).await?["run"],
        Value::Null
    );
    let run = Uuid::new_v4();
    let create = "orchestration.runCreate";
    let params = json!({"worktree":root,"run":run,"objective":"Plan release"});
    let first = result(&mut peer, create, params.clone()).await?;
    assert_eq!(result(&mut peer, create, params).await?, first);
    assert_eq!(
        peer.call(
            create,
            json!({"worktree":other,"run":Uuid::new_v4(),"objective":"no"})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    let req = RuntimeRequest::Run(Box::new(Request {
        worktree: root.to_str().unwrap().into(),
        command: Run::Show { run },
    }));
    let answer = inspect(Offer::read_file(&link)?, req).await?;
    assert_eq!(answer["result"]["run"]["id"], run.to_string(), "{answer}");
    let task = Uuid::new_v4();
    let params = json!({"worktree":root,"run":run,"task":task,"bot":bot,"saved":"review"});
    let add = "orchestration.taskCreate";
    let first = result(&mut peer, add, params.clone()).await?;
    assert_eq!(first["task"]["state"], "ready");
    assert_eq!(result(&mut peer, add, params.clone()).await?, first);
    let mut next = params.clone();
    next["task"] = json!(Uuid::new_v4());
    next["requires"] = json!([task]);
    assert_eq!(
        result(&mut peer, add, next).await?["task"]["state"],
        "pending"
    );
    let jobs = result(
        &mut peer,
        "orchestration.taskList",
        json!({"worktree":root,"run":run}),
    )
    .await?;
    assert_eq!(jobs["tasks"].as_array().unwrap().len(), 2);
    assert!(!jobs.to_string().contains("private instructions"));
    let task_key = json!({"worktree":root,"run":run,"task":task});
    for method in [
        "orchestration.workerRead",
        "orchestration.workerStart",
        "orchestration.workerStop",
    ] {
        assert_eq!(
            peer.call(method, task_key.clone()).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        peer.call("orchestration.runStop", json!({"worktree":root,"run":run}))
            .await?["error"]["code"],
        "permission_denied"
    );
    let ask = "orchestration.gateCreate";
    let new_gate = Uuid::new_v4();
    let mut question = json!({"worktree":root,"bot":bot,"gate":new_gate,"question":"Run review?","choices":["review"]});
    let card = result(&mut peer, ask, question.clone()).await?;
    assert_eq!(card["choices"], json!(["review"]));
    assert!(!card.to_string().contains("private instructions"));
    question["bot"] = json!(foreign);
    assert_eq!(
        peer.call(ask, question).await?["error"]["code"],
        "permission_denied"
    );
    let decide = "orchestration.gateResolve";
    assert_eq!(
        peer.call(
            decide,
            json!({"worktree":root,"bot":bot,"gate":new_gate,"reject":true})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(
            decide,
            json!({"worktree":root,"bot":bot,"gate":gate,"choice":"review"})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    let reject = json!({"worktree":root,"bot":bot,"gate":gate,"reject":true});
    let rejected = result(&mut peer, decide, reject.clone()).await?;
    assert_eq!(rejected["gate"]["status"], "rejected");
    assert_eq!(result(&mut peer, decide, reject).await?, rejected);
    assert!(chats.work(bot, 5)?.is_empty());
    catalog.remove(&root)?;
    catalog.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(current, base).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn __orca_chat_turn_v1() {
    ruca_sessions::run_worker_if_requested();
}

#[cfg(unix)]
#[tokio::test]
async fn worker_starts_once_and_rechecks_the_approved_program_and_saved_choices() -> Result<()> {
    use ruca_sessions::chat::runs::Plan;
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let root = tmp.path().join("project");
    let bin = tmp.path().join("bin");
    fs::create_dir(&root)?;
    fs::create_dir(&bin)?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
    let worker = bin.join("ruca-session");
    fs::copy(std::env::current_exe()?, &worker)?;
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700))?;
    let provider = bin.join("claude");
    fs::write(
        &provider,
        r#"#!/bin/sh
set -eu
cat > input
echo run >> count
printf '{"type":"result","subtype":"success","is_error":false,"session_id":"2bf93430-f394-4fc1-8769-bb49ee59e99a","result":"결과 verified"}\n'
"#,
    )?;
    crate::program::executable(&provider)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&root, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, &root, "worker")?;
    chats.save_prompt(bot, "check", "private saved content")?;
    let runs = chats.runs(&root)?;
    let run = Uuid::new_v4();
    runs.create(run, "Test a run")?;
    let task = Uuid::new_v4();
    runs.add_task(
        run,
        Plan {
            id: task,
            bot,
            saved: "check".into(),
            parent: None,
            requires: vec![],
        },
    )?;
    let gate = Uuid::new_v4();
    chats.create_gate(bot, gate, None, "Continue?", &["check".into()], None)?;
    let link = profile.join("runtime");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command
        .env(
            "PATH",
            std::env::join_paths([bin.as_path(), Path::new("/bin"), Path::new("/usr/bin")])?,
        )
        .arg("--plan-runs")
        .arg(&root)
        .arg("--share-run-output")
        .arg(&root)
        .arg("--stop-runs")
        .arg(&root)
        .arg("--start-run-task")
        .arg(format!("{run}:{task}"))
        .arg("--decide-run-gate")
        .arg(format!("{bot}:{gate}"))
        .arg("--run-session-worker")
        .arg(&worker);
    let _host = start_command(command, &profile, "127.0.0.1:0", &link, None, &[])?;
    let mut peer = Peer::open(&link).await?;
    let args = json!({"worktree":root,"run":run,"task":task});
    let start = "orchestration.workerStart";
    let launched = result(&mut peer, start, args.clone()).await?;
    let retry = result(&mut peer, start, args.clone()).await?;
    assert_eq!(launched["worker"]["turn"], retry["worker"]["turn"]);
    assert!(!retry.to_string().contains("private saved content"));
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let worker = result(&mut peer, "orchestration.workerShow", args.clone()).await?;
        if worker["worker"]["state"] == "completed" {
            break;
        }
        anyhow::ensure!(
            worker["worker"]["state"] != "failed" && Instant::now() < until,
            "worker failed: {worker}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let dock = "orchestration.workerDockRead";
    let read_dock = json!({"worktree":root,"run":run});
    let rows = result(&mut peer, dock, read_dock.clone()).await?;
    assert_eq!(rows["rows"][0]["workerState"], "completed");
    assert!(!rows.to_string().contains("private saved content"));
    let mut observed = args.clone();
    observed["settlement"] = json!("wrong");
    let ack = "orchestration.workerDockAcknowledge";
    assert_eq!(peer.call(ack, observed.clone()).await?["ok"], false);
    observed["settlement"] = rows["rows"][0]["settlement"].clone();
    assert_eq!(
        result(&mut peer, ack, observed).await?["acknowledged"],
        true
    );
    assert_eq!(
        result(&mut peer, dock, read_dock).await?["rows"][0]["acknowledged"],
        true
    );
    assert_eq!(
        result(&mut peer, "orchestration.workerDockResult", args.clone()).await?["answer"],
        "결과 verified"
    );
    let read = "orchestration.workerRead";
    let output = result(&mut peer, read, args.clone()).await?;
    assert_eq!(output["answer"], "결과 verified");
    let mut partial = args.clone();
    partial["offset"] = json!(1);
    assert_eq!(peer.call(read, partial).await?["ok"], false);
    assert_eq!(fs::read_to_string(root.join("count"))?, "run\n");
    chats.save_prompt(bot, "check", "changed")?;
    let choose = json!({"worktree":root,"bot":bot,"gate":gate,"choice":"check"});
    assert_eq!(
        peer.call("orchestration.gateResolve", choose.clone())
            .await?["ok"],
        false
    );
    chats.save_prompt(bot, "check", "private saved content")?;
    let decision = result(&mut peer, "orchestration.gateResolve", choose.clone()).await?;
    assert_eq!(decision["gate"]["status"], "resolved");
    assert_eq!(
        result(&mut peer, "orchestration.gateResolve", choose).await?["gate"]["turn"],
        decision["gate"]["turn"]
    );
    let until = Instant::now() + Duration::from_secs(10);
    while chats.gate(bot, gate)?.gate.state.as_deref() != Some("completed") {
        anyhow::ensure!(Instant::now() < until, "gate did not finish");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(fs::read_to_string(root.join("count"))?, "run\nrun\n");
    let parent: Uuid = serde_json::from_value(launched["worker"]["chat"].clone())?;
    let worker_session = runs.worker(run, task)?.session;
    assert_eq!(
        result(
            &mut peer,
            "orchestration.sessionAddress",
            json!({"worktree":root,"sessionId":worker_session})
        )
        .await?["conversationId"],
        parent.to_string()
    );
    assert_eq!(
        peer.call(
            "orchestration.sessionAddress",
            json!({"worktree":root,"sessionId":Uuid::new_v4()})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    let recipient = register(&chats, &root, "recipient")?;
    chats.allow_handoff(bot, recipient)?;
    chats.save_prompt(recipient, "audit", "only the target saved prompt")?;
    let request = Uuid::new_v4();
    let slot = profile.join("slot");
    let mobile = profile.join("mobile");
    let mut owner = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    owner
        .env(
            "PATH",
            std::env::join_paths([bin.as_path(), Path::new("/bin"), Path::new("/usr/bin")])?,
        )
        .arg("--share-runs")
        .arg(&root)
        .arg("--allow-run-handoff")
        .args([
            &request.to_string(),
            &bot.to_string(),
            &parent.to_string(),
            &recipient.to_string(),
            "audit",
        ])
        .arg("--run-session-worker")
        .arg(&worker)
        .arg("--share-run-transcript")
        .arg(format!("{run}:{task}"));
    let _slot = start_command(owner, &profile, "127.0.0.1:0", &slot, Some(&mobile), &[])?;
    let mut approved = Peer::open(&slot).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let transcript = "orchestration.workerTranscript";
    let prompt = json!({"worktree":root,"run":run,"dispatch":task,"part":"prompt"});
    assert_eq!(
        peer.call(transcript, prompt.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        result(&mut approved, transcript, prompt).await?["text"],
        "private saved content"
    );
    let dispatch = "orchestration.dispatch";
    let send = json!({"worktree":root,"task":request});
    for client in [&mut phone, &mut peer] {
        assert_eq!(
            client.call(dispatch, send.clone()).await?["error"]["code"],
            "permission_denied"
        );
    }
    let preview = inspect(
        Offer::read_file(&slot)?,
        RuntimeRequest::Run(Box::new(Request {
            worktree: root.to_str().unwrap().into(),
            command: Run::Dispatch {
                task: request,
                dry_run: true,
            },
        })),
    )
    .await?;
    assert_eq!(preview["result"]["dispatch"]["state"], "ready", "{preview}");
    assert!(!preview.to_string().contains("target saved prompt"));
    assert!(chats.handoffs(parent, 10)?.is_empty());
    assert_eq!(
        approved
            .call(
                dispatch,
                json!({"worktree":root,"task":request,"prompt":"injected"})
            )
            .await?["error"]["code"],
        "invalid_params"
    );
    chats.save_prompt(recipient, "audit", "changed")?;
    assert_eq!(
        approved.call(dispatch, send.clone()).await?["error"]["code"],
        "permission_denied"
    );
    chats.save_prompt(recipient, "audit", "only the target saved prompt")?;
    chats.rename_bot(recipient, "changed role")?;
    assert_eq!(
        approved.call(dispatch, send.clone()).await?["error"]["code"],
        "permission_denied"
    );
    chats.rename_bot(recipient, "recipient")?;
    let receipt = result(&mut approved, dispatch, send.clone()).await?;
    assert!(receipt["dispatch"]["turn"].is_number());
    assert_eq!(
        result(&mut approved, dispatch, send.clone()).await?["dispatch"]["turn"],
        receipt["dispatch"]["turn"]
    );
    let answer = "bots.request.outcome";
    let query = json!({"worktree":root,"messageId":request});
    assert_eq!(
        approved.call(answer, query.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let reader = profile.join("reader");
    let mut share = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    share
        .arg("--share-runs")
        .arg(&root)
        .arg("--share-handoff-output")
        .arg(request.to_string());
    let _read = start_command(share, &profile, "127.0.0.1:0", &reader, None, &[])?;
    let mut reader = Peer::open(&reader).await?;
    assert_eq!(
        reader.call(dispatch, send.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let outcome = result(&mut reader, answer, query.clone()).await?;
        if outcome["settled"] == true {
            assert_eq!(outcome["answer"], "결과 verified", "{outcome}");
            break;
        }
        anyhow::ensure!(Instant::now() < until, "Handoff failed");
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let request_show = json!({"worktree":root,"request":request});
    let summary = result(
        &mut approved,
        "orchestration.requestShow",
        request_show.clone(),
    )
    .await?;
    assert_eq!(summary["request"]["state"], "completed");
    assert!(!summary.to_string().contains("verified"));
    assert_eq!(
        result(
            &mut reader,
            "orchestration.sessionWorkers",
            json!({"worktree":root,"session":parent})
        )
        .await?["workers"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let input = fs::read_to_string(root.join("input"))?;
    assert!(
        input.contains("only the target saved prompt") && !input.contains("private saved content")
    );
    assert_eq!(fs::read_to_string(root.join("count"))?, "run\nrun\nrun\n");
    chats.save_prompt(recipient, "audit", "next task")?;
    assert_eq!(
        result(&mut reader, answer, query.clone()).await?["answer"],
        "결과 verified"
    );
    chats.revoke_handoff(bot, recipient)?;
    chats.allow_handoff(bot, recipient)?;
    assert_eq!(
        reader.call(answer, query).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        approved.call(dispatch, send).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        approved
            .call("orchestration.requestShow", request_show)
            .await?["error"]["code"],
        "permission_denied"
    );
    let stop = json!({"worktree":root,"run":run});
    assert_eq!(
        result(&mut peer, "orchestration.runStop", stop).await?["run"]["state"],
        "stopped"
    );
    fs::rename(&worker, bin.join("old"))?;
    fs::copy(&provider, &worker)?;
    assert_eq!(
        peer.call(start, args).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
