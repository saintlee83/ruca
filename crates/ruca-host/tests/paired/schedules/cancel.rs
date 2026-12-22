use super::*;

const CANCEL: &str = "automation.cancelRun";

fn cancel_host(
    profile: &Path,
    link: &Path,
    mobile: Option<&Path>,
    job: Uuid,
    run: Uuid,
) -> Result<Host> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command
        .arg("--cancel-schedule-run")
        .arg(job.to_string())
        .arg(run.to_string());
    start_command(command, profile, "127.0.0.1:0", link, mobile, &[])
}

#[cfg(unix)]
#[tokio::test]
async fn cancel_run_ends_tracking_but_a_live_agent_still_finishes_in_its_own_chat() -> Result<()> {
    use ruca_sessions::{Session, State};
    use std::os::unix::fs::PermissionsExt;
    struct Running(Session);
    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.stop();
            let _ = self.0.wait_stopped(Instant::now() + Duration::from_secs(3));
        }
    }

    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let work = tmp.path().join("work");
    let bin = tmp.path().join("bin");
    fs::create_dir(&work)?;
    fs::create_dir(&bin)?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&work, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&profile)?;
    let chats = sessions.chats()?;
    let bot = register(&chats, &work, "worker")?;
    chats.save_prompt(bot, "report", "never-send-this-saved-prompt")?;
    let id = chats.schedule(bot, "report", 3600, false, true)?;
    let before = chats.schedule_by_id(id)?;
    let worker = bin.join("ruca-session");
    let agent = bin.join("claude");
    fs::write(&worker, "#!/bin/sh\nexec \"$RUCA_TEST_SESSION\" \"$@\"\n")?;
    fs::write(
        &agent,
        r#"#!/bin/sh
set -eu
cat >/dev/null
echo started >> attempts
i=0
while [ ! -f finish ]; do
    i=$((i+1))
    if [ "$i" -gt 450 ]; then exit 1; fi
    sleep 0.1
done
printf '{"type":"result","subtype":"success","is_error":false,"session_id":"2bf93430-f394-4fc1-8769-bb49ee59e99a","result":"private-late-answer"}\n'
"#,
    )?;
    for file in [&worker, &agent] {
        fs::set_permissions(file, fs::Permissions::from_mode(0o700))?;
    }
    let owner = profile.join("owner");
    let mut launch = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    launch
        .env(
            "PATH",
            std::env::join_paths([bin.as_path(), Path::new("/bin"), Path::new("/usr/bin")])?,
        )
        .env("RUCA_TEST_SESSION", std::env::current_exe()?)
        .arg("--run-schedule")
        .arg(id.to_string())
        .arg("--manage-schedule")
        .arg(id.to_string())
        .arg("--schedule-worker")
        .arg(&worker);
    let _launch = start_command(launch, &profile, "127.0.0.1:0", &owner, None, &[])?;
    let mut viewer = Peer::open(&owner).await?;
    let execute = json!({"id":id,"requestId":Uuid::new_v4()});
    let started = result(&mut viewer, "automation.runNow", execute.clone()).await?;
    let run: Uuid = serde_json::from_value(started["runId"].clone())?;
    assert_eq!(started["chat"], run.to_string());
    let until = Instant::now() + Duration::from_secs(10);
    while !work.join("attempts").exists() {
        anyhow::ensure!(Instant::now() < until, "Scheduled provider did not start");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let turn = chats.history(run, None, 1)?.pop().unwrap();
    let running = Running(sessions.open(turn.session)?);
    assert_eq!(turn.state, "running");
    let args = json!({"automationId":id,"runId":run});
    assert_eq!(
        viewer.call(CANCEL, args.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let link = profile.join("cancel");
    let mobile = profile.join("mobile");
    let _host = cancel_host(&profile, &link, Some(&mobile), id, run)?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call(CANCEL, args.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        result(&mut peer, "automation.list", json!({})).await?["automations"],
        json!([])
    );
    for (method, params) in [
        ("automation.show", json!({"id":id})),
        ("automation.runs", json!({"automationId":id})),
        ("automation.runNow", execute.clone()),
        ("automation.update", json!({"id":id,"enabled":false})),
        (CANCEL, json!({"automationId":Uuid::new_v4(),"runId":run})),
        (CANCEL, json!({"automationId":id,"runId":Uuid::new_v4()})),
        (
            CANCEL,
            json!({"automationId":id,"runId":run,"expectedOwner":{"selector":{"kind":"orphan"}}}),
        ),
    ] {
        assert_eq!(
            peer.call(method, params).await?["error"]["code"],
            "permission_denied",
            "{method}"
        );
    }
    assert_eq!(
        peer.call(
            CANCEL,
            json!({"automationId":id,"runId":run,"stopAgent":true})
        )
        .await?["error"]["code"],
        "invalid_params"
    );
    let owner_selector =
        result(&mut viewer, "automation.show", json!({"id":id})).await?["owner"].clone();
    assert_eq!(owner_selector, json!({"selector":{"kind":"self"}}));
    let mut scoped = args.clone();
    scoped["expectedOwner"] = owner_selector;
    let request = RuntimeRequest::Schedule(Box::new(Schedule::CancelRun {
        automation_id: id,
        run_id: run,
    }));
    let offer = Offer::read_file(&link)?;
    let (first, second) = tokio::join!(result(&mut peer, CANCEL, scoped), inspect(offer, request));
    let canceled = first?;
    assert_eq!(canceled, second?["result"]);
    assert_eq!(canceled["run"]["errorCode"], "runCancelled");
    assert_eq!(canceled["run"]["status"], "dispatch_failed");
    assert_eq!(canceled["processAction"], "none");
    assert!(
        !canceled
            .to_string()
            .contains("never-send-this-saved-prompt")
    );
    assert_eq!(running.0.info()?.state, State::Running);
    assert_eq!(chats.history(run, None, 1)?[0].state, "running");
    assert_eq!(chats.schedule_by_id(id)?.next_ms, before.next_ms);
    assert_eq!(
        result(&mut viewer, "automation.runNow", execute).await?,
        started
    );
    let history = json!({"automationId":id});
    assert_eq!(
        result(&mut viewer, "automation.runs", history.clone()).await?["runs"][0],
        canceled["run"]
    );
    fs::write(work.join("finish"), "ok")?;
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let turn = chats.history(run, None, 1)?.pop().unwrap();
        if turn.state == "completed" {
            assert_eq!(turn.answer, "private-late-answer");
            break;
        }
        anyhow::ensure!(
            turn.state == "running" && Instant::now() < until,
            "Late provider did not finish"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert_eq!(fs::read_to_string(work.join("attempts"))?, "started\n");
    assert_eq!(result(&mut peer, CANCEL, args.clone()).await?, canceled);
    assert_eq!(
        result(&mut viewer, "automation.runs", history).await?["runs"][0],
        canceled["run"]
    );
    assert_eq!(chats.schedule_by_id(id)?.next_ms, before.next_ms);
    catalog.remove(&work)?;
    catalog.add_as(&work, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(CANCEL, args).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn cancel_run_checks_the_exact_existing_turn_at_admission() -> Result<()> {
    use rusqlite::{Connection, params};
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let dir = tmp.path().join("work");
    fs::create_dir(&dir)?;
    Store::new(profile.clone()).add_as(&dir, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, &dir, "worker")?;
    chats.save_prompt(bot, "audit", "exact snapshot")?;
    let schedule = chats.schedule(bot, "audit", 3600, false, true)?;
    let db = Connection::open(profile.join("sessions/chats.sqlite3"))?;
    let run = chats.create(&dir, ruca_sessions::chat::Provider::Claude)?;
    let session = Uuid::new_v4();
    db.execute(
        "INSERT INTO bot_work(chat,bot,title,created) VALUES(?,?,'audit',1)",
        params![run.to_string(), bot.to_string()],
    )?;
    db.execute(
        "INSERT INTO scheduled_work(schedule,slot,chat) VALUES(?,1,?)",
        params![schedule.to_string(), run.to_string()],
    )?;
    db.execute("INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'exact snapshot','queued',1)",
        params![run.to_string(),session.to_string()])?;
    let link = profile.join("runtime");
    let _host = cancel_host(&profile, &link, None, schedule, run)?;
    let mut peer = Peer::open(&link).await?;
    let args = json!({"automationId":schedule,"runId":run});
    assert_eq!(
        peer.call(CANCEL, args.clone()).await?["error"]["code"],
        "schedule_run_starting"
    );
    db.execute(
        "UPDATE turns SET session=?,state='running' WHERE chat=?",
        params![Uuid::new_v4().to_string(), run.to_string()],
    )?;
    assert_eq!(
        peer.call(CANCEL, args.clone()).await?["error"]["code"],
        "permission_denied"
    );
    db.execute(
        "UPDATE turns SET session=? WHERE chat=?",
        params![session.to_string(), run.to_string()],
    )?;
    db.execute(
        "UPDATE bot_schedules SET name='changed' WHERE id=?",
        [schedule.to_string()],
    )?;
    assert_eq!(
        peer.call(CANCEL, args).await?["error"]["code"],
        "permission_denied"
    );
    assert!(!db.table_exists(None, "schedule_run_cancellations")?);
    Ok(())
}
