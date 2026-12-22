use super::*;
#[cfg(unix)]
use std::path::PathBuf;

const SEND: &str = "bots.sendRunAgain";

struct Run {
    bot: Uuid,
    chat: Uuid,
    run: Uuid,
    schedule: Uuid,
}

impl Run {
    fn failed(chats: &Chats, bot: Uuid, root: &Path) -> Result<Self> {
        chats.save_prompt(bot, "report", "PRIVATE_INSTRUCTIONS")?;
        let schedule = chats.schedule(bot, "report", 3600, true, true)?;
        let failed = chats.dispatch_due(&root.join("absent-worker"))?;
        assert_eq!(failed.len(), 1);
        assert!(failed[0].error.is_some());
        let chat = failed[0].chat.unwrap();
        let run = chats
            .work(bot, 10)?
            .into_iter()
            .find(|t| t.chat == chat)
            .unwrap()
            .run_id
            .unwrap();
        Ok(Self {
            bot,
            chat,
            run,
            schedule,
        })
    }

    fn params(&self) -> Value {
        json!({"botId":self.bot,"sessionId":self.chat,"runId":self.run})
    }

    #[cfg(unix)]
    fn request(&self) -> RuntimeRequest {
        RuntimeRequest::Bot(Box::new(Bot::SendRunAgain {
            bot_id: self.bot,
            session_id: self.chat,
            run_id: self.run,
        }))
    }
}

#[tokio::test]
async fn editing_a_board_does_not_grant_execution_or_disclose_run_ids() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, tmp.path(), "observer")?;
    let task = Run::failed(&chats, bot, tmp.path())?;
    let link = profile.join("runtime");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--edit-bot-board", Path::new(&bot.to_string()))],
    )?;
    let mut peer = Peer::open(&link).await?;
    let caps = result(&mut peer, "status.get", json!({})).await?;
    assert!(
        !caps["capabilities"]
            .to_string()
            .contains(ruca_remote::bots::SEND_RUN_AGAIN)
    );
    let rows = result(&mut peer, "bots.work.list", json!({"botId":bot})).await?;
    assert_eq!(rows["work"][0]["state"], "failed");
    assert!(rows["work"][0].get("runId").is_none());
    assert_eq!(
        peer.call(SEND, task.params()).await?["error"]["code"],
        "permission_denied"
    );
    assert!(chats.history(task.chat, None, 1)?.is_empty());
    assert_eq!(chats.schedule_history(task.schedule, 10)?.len(), 1);
    Ok(())
}

#[cfg(unix)]
fn worker(root: &Path) -> Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let bin = root.join("bin");
    fs::create_dir(&bin)?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
    let worker = bin.join("ruca-session");
    fs::copy(std::env::current_exe()?, &worker)?;
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700))?;
    let agent = bin.join("claude");
    fs::write(
        &agent,
        r#"#!/bin/sh
cat >/dev/null
echo run >> count
if test -f wait-for-stop; then exec /bin/sleep 30; fi
printf '{"type":"result","subtype":"success","is_error":false,"session_id":"2bf93430-f394-4fc1-8769-bb49ee59e99a","result":"done"}\n'
"#,
    )?;
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o700))?;
    Ok(worker)
}

#[cfg(unix)]
fn command(worker: &Path, tasks: &[&Run]) -> Result<Command> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command
        .env(
            "PATH",
            std::env::join_paths([
                worker.parent().unwrap(),
                Path::new("/bin"),
                Path::new("/usr/bin"),
            ])?,
        )
        .arg("--bot-run-worker")
        .arg(worker);
    for task in tasks {
        command
            .arg("--send-bot-run-again")
            .arg(task.bot.to_string())
            .arg(task.chat.to_string())
            .arg(task.run.to_string());
    }
    Ok(command)
}

#[cfg(unix)]
fn scheduler_owners(profile: &Path) -> Result<Vec<String>> {
    let db = rusqlite::Connection::open_with_flags(
        profile.join("sessions/chats.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let mut query = db.prepare("SELECT token FROM scheduler_runs ORDER BY token")?;
    let tokens = query
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(tokens)
}

#[cfg(unix)]
async fn settled(chats: &Chats, chat: Uuid) -> Result<ruca_sessions::chat::Turn> {
    let until = Instant::now() + Duration::from_secs(15);
    loop {
        let mut history = chats.history(chat, None, 10)?;
        assert_eq!(history.len(), 1);
        let turn = history.pop().unwrap();
        if !matches!(turn.state.as_str(), "queued" | "running") {
            return Ok(turn);
        }
        anyhow::ensure!(Instant::now() < until, "Test worker did not settle");
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn approved_send_rechecks_the_run_and_starting_twice_never_replays_work() -> Result<()> {
    let tmp = tempdir()?;
    let work = tmp.path().join("work");
    let profile = tmp.path().join("profile");
    fs::create_dir(&work)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&work, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, &work, "worker")?;
    let task = Run::failed(&chats, bot, tmp.path())?;
    let cancel = Run::failed(&chats, bot, tmp.path())?;
    let excluded = Run::failed(&chats, bot, tmp.path())?;
    let before = chats.schedule_by_id(task.schedule)?;
    let worker = worker(tmp.path())?;
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    {
        let mut cmd = command(&worker, &[&task, &cancel])?;
        cmd.arg("--share-bot-board").arg(bot.to_string());
        let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, Some(&mobile), &[])?;
        let mut peer = Peer::open(&link).await?;
        let mut phone = Peer::authenticate(
            ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
            false,
        )
        .await?;
        assert_eq!(
            phone.call(SEND, task.params()).await?["error"]["code"],
            "permission_denied"
        );
        let caps = result(&mut peer, "status.get", json!({})).await?;
        assert!(
            caps["capabilities"]
                .as_array()
                .unwrap()
                .contains(&json!(ruca_remote::bots::SEND_RUN_AGAIN))
        );
        let rows = result(&mut peer, "bots.work.list", json!({"botId":bot})).await?;
        assert!(rows.to_string().contains(&task.run.to_string()));
        assert!(!rows.to_string().contains(&excluded.run.to_string()));
        assert!(!rows.to_string().contains("PRIVATE_INSTRUCTIONS"));
        for field in ["botId", "sessionId", "runId"] {
            let mut params = task.params();
            params[field] = json!(Uuid::new_v4());
            assert_eq!(
                peer.call(SEND, params).await?["error"]["code"],
                "permission_denied"
            );
        }
        let mut forged = task.params();
        forged["prompt"] = json!("replacement");
        assert_eq!(
            peer.call(SEND, forged).await?["error"]["code"],
            "invalid_params"
        );
        assert_eq!(
            peer.call(SEND, excluded.params()).await?["error"]["code"],
            "permission_denied"
        );
        chats.pause_scheduler()?;
        assert_eq!(
            peer.call(SEND, task.params()).await?["error"]["code"],
            "bot_run_busy"
        );
        chats.resume_scheduler()?;
        assert!(chats.history(task.chat, None, 1)?.is_empty());
        assert!(!work.join("count").exists());

        let existing = scheduler_owners(&profile)?;
        let sent = inspect(Offer::read_file(&link)?, task.request()).await?;
        assert_eq!(sent["result"], json!({"sessionId":task.chat}));
        let owners = scheduler_owners(&profile)?;
        assert_eq!(owners.len(), existing.len() + 1);
        assert!(existing.iter().all(|token| owners.contains(token)));
        assert_eq!(
            peer.call(SEND, task.params()).await?["error"]["code"],
            "bot_run_already_sent"
        );
        let first = settled(&chats, task.chat).await?;
        assert_eq!(first.prompt, "PRIVATE_INSTRUCTIONS");
        assert_eq!(first.answer, "done");
        assert_eq!(chats.schedule_by_id(task.schedule)?, before);
        assert_eq!(chats.schedule_history(task.schedule, 10)?.len(), 1);
        assert_eq!(fs::read_to_string(work.join("count"))?, "run\n");

        fs::write(work.join("wait-for-stop"), "")?;
        let sent = inspect(Offer::read_file(&link)?, cancel.request()).await?;
        assert_eq!(sent["result"], json!({"sessionId":cancel.chat}));
        let until = Instant::now() + Duration::from_secs(15);
        while fs::read_to_string(work.join("count"))? != "run\nrun\n" {
            anyhow::ensure!(Instant::now() < until, "Second worker did not start");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        // Both one-shot callers disconnected. The same host lease still
        // owns the long-running retry across its first monitoring deadline.
        // Sampling neither creates a second scheduler nor resumes a pause.
        let paused = chats.pause_scheduler()?;
        tokio::time::sleep(Duration::from_millis(5250)).await;
        assert_eq!(scheduler_owners(&profile)?, owners);
        assert_eq!(chats.scheduler_snapshot(false)?, (Some(paused), false));
        assert_eq!(chats.history(cancel.chat, None, 1)?[0].state, "running");
        chats.resume_scheduler()?;
        chats.cancel(cancel.chat)?;
        let stopped = settled(&chats, cancel.chat).await?;
        assert!(matches!(stopped.state.as_str(), "interrupted" | "failed"));
        assert_eq!(
            peer.call(SEND, cancel.params()).await?["error"]["code"],
            "bot_run_already_sent"
        );
    }

    // Restart with no board grant. A spent receipt still cannot start a second worker.
    let restarted = profile.join("restarted");
    let cmd = command(&worker, &[&task, &cancel, &excluded])?;
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &restarted, None, &[])?;
    let mut peer = Peer::open(&restarted).await?;
    for (method, params) in [
        ("bots.list", json!({})),
        ("bots.work.list", json!({"botId":bot})),
    ] {
        assert_eq!(
            peer.call(method, params).await?["error"]["code"],
            "permission_denied"
        );
    }
    for spent in [&task, &cancel] {
        assert_eq!(
            peer.call(SEND, spent.params()).await?["error"]["code"],
            "bot_run_already_sent"
        );
    }
    let original = worker.with_extension("original");
    fs::rename(&worker, &original)?;
    fs::write(&worker, "replacement")?;
    assert_eq!(
        peer.call(SEND, excluded.params()).await?["error"]["code"],
        "permission_denied"
    );
    fs::rename(original, &worker)?;
    catalog.remove(&work)?;
    catalog.add_as(&work, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(SEND, excluded.params()).await?["error"]["code"],
        "permission_denied"
    );
    assert!(chats.history(excluded.chat, None, 1)?.is_empty());
    assert_eq!(fs::read_to_string(work.join("count"))?, "run\nrun\n");
    Ok(())
}
