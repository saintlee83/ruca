#[path = "schedules/cancel.rs"]
mod cancel;
use super::{
    bots::{register, result},
    peer::Peer,
    *,
};
use ruca_remote::{RuntimeRequest, schedules::Command as Schedule};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn schedule_plans_remain_disabled_and_owner_actions_are_independent() -> Result<()> {
    let temp = tempdir()?;
    let work = temp.path().join("work");
    let profile = temp.path().join("profile");
    fs::create_dir(&work)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&work, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, &work, "planner")?;
    chats.save_prompt(bot, "report", "PRIVATE_INSTRUCTIONS")?;
    let active = chats.schedule(bot, "report", 3600, false, true)?;
    let options = ruca_sessions::chat::schedule::Options {
        precheck: Some(ruca_sessions::chat::schedule::Precheck {
            command: "PRIVATE_CHECK".into(),
            timeout_seconds: 60,
        }),
        extra_args: Some("--model PRIVATE_MODEL".into()),
        ..Default::default()
    };
    chats.set_schedule_options(active, &options)?;
    let private = chats.schedule(bot, "report", 3600, false, false)?;
    let removable = chats.schedule(bot, "report", 3600, false, false)?;
    let read = chats.schedule(bot, "report", 3600, false, false)?;
    let runtime = profile.join("link");
    let mobile = profile.join("mobile");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command
        .arg("--manage-schedule")
        .arg(active.to_string())
        .arg("--remove-schedule")
        .arg(removable.to_string())
        .arg("--share-schedule")
        .arg(read.to_string())
        .arg("--plan-schedule")
        .arg(bot.to_string())
        .arg("report");
    let _host = start_command(
        command,
        &profile,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        &[],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call("automation.list", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    let list = inspect(
        Offer::read_file(&runtime)?,
        RuntimeRequest::Schedule(Box::new(Schedule::List {})),
    )
    .await?;
    assert_eq!(list["result"]["automations"].as_array().unwrap().len(), 3);
    assert!(!list.to_string().contains("PRIVATE_"));
    assert!(!list.to_string().contains(&private.to_string()));
    for (method, p) in [
        ("automation.show", json!({"id":private})),
        ("automation.update", json!({"id":read,"enabled":true})),
        ("automation.delete", json!({"id":active})),
        (
            "automation.runNow",
            json!({"id":active,"requestId":Uuid::new_v4()}),
        ),
    ] {
        assert_eq!(
            peer.call(method, p).await?["error"]["code"],
            "permission_denied"
        )
    }
    let set = "automation.update";
    let disabled = result(&mut peer, set, json!({"id":active,"enabled":false})).await?;
    assert_eq!(disabled["automation"]["enabled"], false);
    assert!(!chats.schedule_by_id(active)?.enabled);
    let enable = json!({"id":active,"enabled":true});
    let enabled = result(&mut peer, set, enable.clone()).await?;
    assert_eq!(enabled, result(&mut peer, set, enable).await?);
    assert_eq!(enabled["automation"]["enabled"], true);
    assert!(!enabled.to_string().contains("PRIVATE_"));
    // Only this computer's owner sets what runs. A paired edit neither changes nor drops it.
    for (field, value) in [
        ("precheck", json!({"command":"other","timeoutSeconds":5})),
        ("extraAgentArgs", json!("--model other")),
        ("missedRunGraceMinutes", json!(0)),
    ] {
        let mut edit = json!({"id":active,"enabled":true});
        edit[field] = value;
        peer.call(set, edit).await?;
    }
    let kept = chats.schedule_by_id(active)?;
    assert!(kept.enabled);
    assert_eq!(kept.options, options);
    result(&mut peer, "automation.delete", json!({"id":removable})).await?;
    assert!(chats.schedule_by_id(removable).is_err());
    let create = "automation.create";
    let mut plan = json!({"bot":bot,"saved":"report","rrule":"FREQ=MONTHLY;BYMONTHDAY=-1","timezone":"Asia/Seoul","creationKey":Uuid::new_v4()});
    let saved = result(&mut peer, create, plan.clone()).await?;
    assert_eq!(result(&mut peer, create, plan.clone()).await?, saved);
    let id = saved["id"].as_str().unwrap().parse()?;
    let planned = chats.schedule_by_id(id)?;
    assert!(!planned.enabled);
    assert_eq!(planned.options, Default::default());
    assert_eq!(
        peer.call(set, json!({"id":id,"enabled":true})).await?["error"]["code"],
        "permission_denied"
    );
    plan["timezone"] = json!("UTC");
    assert_eq!(peer.call(create, plan.clone()).await?["ok"], false);
    plan["creationKey"] = json!(Uuid::new_v4());
    chats.save_prompt(bot, "report", "different")?;
    assert_eq!(peer.call(create, plan).await?["ok"], false);
    assert_eq!(chats.schedules(None)?.len(), 4);
    catalog.remove(&work)?;
    catalog.add_as(&work, ProjectKind::Folder)?;
    assert_eq!(
        peer.call("automation.show", json!({"id":active})).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn schedule_run_now_keeps_the_next_slot_deduplicates_and_preserves_history() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempdir()?;
    let work = temp.path().join("work");
    let profile = temp.path().join("profile");
    fs::create_dir(&work)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&work, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, &work, "worker")?;
    chats.save_prompt(bot, "report", "PRIVATE_INSTRUCTIONS")?;
    let id = chats.schedule(bot, "report", 3600, false, true)?;
    let next = chats.schedule_by_id(id)?.next_ms;
    let bin = temp.path().join("bin");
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
printf '{"type":"result","subtype":"success","is_error":false,"session_id":"2bf93430-f394-4fc1-8769-bb49ee59e99a","result":"done"}\n'
"#,
    )?;
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o700))?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command
        .env(
            "PATH",
            std::env::join_paths([bin.as_path(), Path::new("/bin"), Path::new("/usr/bin")])?,
        )
        .arg("--run-schedule")
        .arg(id.to_string())
        .arg("--schedule-worker")
        .arg(&worker)
        .arg("--remove-schedule")
        .arg(id.to_string());
    let link = profile.join("link");
    let _host = start_command(command, &profile, "127.0.0.1:0", &link, None, &[])?;
    let mut peer = Peer::open(&link).await?;
    let run = "automation.runNow";
    let p = json!({"id":id,"requestId":Uuid::new_v4()});
    chats.pause_scheduler()?;
    assert_eq!(
        peer.call(run, p.clone()).await?["error"]["code"],
        "schedule_busy"
    );
    chats.resume_scheduler()?;
    let first = result(&mut peer, run, p.clone()).await?;
    let mut retry = Peer::open(&link).await?;
    assert_eq!(first, result(&mut retry, run, p).await?);
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let page = result(&mut peer, "automation.runs", json!({"automationId":id})).await?;
        assert_eq!(page["runs"].as_array().unwrap().len(), 1);
        assert!(!page.to_string().contains("PRIVATE_INSTRUCTIONS"));
        if page["runs"][0]["state"] == "completed" {
            break;
        }
        anyhow::ensure!(Instant::now() < until, "schedule did not finish: {page}");
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert_eq!(chats.schedule_by_id(id)?.next_ms, next);
    assert_eq!(fs::read_to_string(work.join("count"))?, "run\n");
    result(&mut peer, "automation.delete", json!({"id":id})).await?;
    assert_eq!(
        chats.history(first["chat"].as_str().unwrap().parse()?, None, 1)?[0].answer,
        "done"
    );
    Ok(())
}

#[tokio::test]
async fn editing_the_owner_schedule_keeps_its_id_but_revokes_old_definition_grants() -> Result<()> {
    use ruca_sessions::chat::schedule::local::{BotTarget, Save, Target, Timing};
    let temp = tempdir()?;
    let work = temp.path().join("work");
    let profile = temp.path().join("profile");
    fs::create_dir(&work)?;
    let catalog = Store::new(profile.clone());
    catalog.add_as(&work, ProjectKind::Folder)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let owner = BotTarget::capture(&chats.bot(register(&chats, &work, "original")?)?)?;
    let next = BotTarget::capture(&chats.bot(register(&chats, &work, "destination")?)?)?;
    let first = chats.save_local_schedule(
        Save::Create { enabled: false },
        Target::Bot(&owner),
        "audit",
        "review notes",
        Timing::Interval(60),
    )?;
    let id = first.id;
    let runtime = profile.join("runtime");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command
        .arg("--manage-schedule")
        .arg(id.to_string())
        .arg("--remove-schedule")
        .arg(id.to_string());
    let _host = start_command(command, &profile, "127.0.0.1:0", &runtime, None, &[])?;
    let mut peer = Peer::open(&runtime).await?;
    let shown = result(&mut peer, "automation.show", json!({"id":id})).await?;
    assert_eq!(shown["automation"]["bot"], owner.id.to_string());
    let updated = chats.save_local_schedule(
        Save::Edit(&first),
        Target::Bot(&next),
        "audit",
        "different snapshot",
        Timing::Interval(60),
    )?;
    assert_eq!(updated.id, id);
    for (method, params) in [
        ("automation.show", json!({"id":id})),
        ("automation.runs", json!({"automationId":id})),
        ("automation.update", json!({"id":id,"enabled":true})),
        ("automation.delete", json!({"id":id})),
    ] {
        let response = peer.call(method, params).await?;
        assert_eq!(response["error"]["code"], "permission_denied");
        assert!(!response.to_string().contains("different snapshot"));
    }
    assert_eq!(chats.schedule_by_id(id)?, updated);
    assert!(!updated.enabled);
    assert!(chats.list()?.is_empty());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn run_now_creates_the_worktree_of_a_new_run_and_sets_it_up_first() -> Result<()> {
    use ruca_sessions::chat::{
        Provider,
        schedule::{
            Options, Setup,
            local::{Save, Target, Timing},
        },
    };
    use std::os::unix::fs::PermissionsExt;
    let temp = tempdir()?;
    let work = temp.path().canonicalize()?.join("work");
    let profile = temp.path().join("profile");
    fs::create_dir(&work)?;
    fs::write(
        work.join("orca.yaml"),
        "scripts:\n  setup: touch prepared\n",
    )?;
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["add", "."],
        &["commit", "-q", "-m", "initial"],
    ] {
        let status = Command::new("git")
            .current_dir(&work)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .status()?;
        anyhow::ensure!(status.success(), "git {args:?}");
    }
    let catalog = Store::new(profile.clone());
    let project = catalog.add(&work)?;
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let job = chats.save_schedule(
        Save::Create { enabled: true },
        Target::NewRun {
            project: &work,
            provider: Provider::Claude,
            base: None,
        },
        "Audit",
        "PRIVATE_INSTRUCTIONS",
        Timing::Interval(3600),
        Some(Options {
            setup: Some(Setup {
                project: work.clone(),
                script: "touch prepared".into(),
            }),
            ..Default::default()
        }),
    )?;
    let bin = temp.path().join("bin");
    fs::create_dir(&bin)?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
    let worker = bin.join("ruca-session");
    // This test's binary can be the worker of a chat, but not the one of a setup script.
    fs::write(
        &worker,
        "#!/bin/sh\nif [ \"$1\" = --ruca-setup-worker ]; then exec touch prepared; fi\nexec \"$RUCA_TEST_SESSION\" \"$@\"\n",
    )?;
    let agent = bin.join("claude");
    fs::write(
        &agent,
        "#!/bin/sh\ncat >/dev/null\ntest -e prepared && touch started\nexit 7\n",
    )?;
    for file in [&worker, &agent] {
        fs::set_permissions(file, fs::Permissions::from_mode(0o700))?;
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command
        .env(
            "PATH",
            std::env::join_paths(
                std::iter::once(bin.clone())
                    .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
            )?,
        )
        .env("RUCA_TEST_SESSION", std::env::current_exe()?)
        .arg("--run-schedule")
        .arg(job.id.to_string())
        .arg("--schedule-worker")
        .arg(&worker);
    let link = profile.join("link");
    let _host = start_command(command, &profile, "127.0.0.1:0", &link, None, &[])?;
    let mut peer = Peer::open(&link).await?;
    let params = json!({"id":job.id,"requestId":Uuid::new_v4()});
    let first = result(&mut peer, "automation.runNow", params.clone()).await?;
    assert_eq!(first, result(&mut peer, "automation.runNow", params).await?);
    let made = catalog.workspaces(&project, false)?;
    assert_eq!(made.len(), 2);
    let chat = first["chat"].as_str().unwrap().parse()?;
    assert_eq!(chats.info(chat)?.cwd, made[1].path);
    // This host has no scheduler, and starts the agent itself once the script ended.
    let made = |name| made[1].path.join(name).exists();
    let until = Instant::now() + Duration::from_secs(90);
    while !made("prepared") {
        anyhow::ensure!(Instant::now() < until, "the setup did not start");
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    assert!(!made("started"));
    // Also when the database was busy for longer than one try waits.
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3"))?;
    db.busy_timeout(Duration::from_secs(10))?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    let ended = db.execute("UPDATE schedule_run_setups SET state='passed'", [])?;
    assert_eq!(ended, 1);
    tokio::time::sleep(Duration::from_secs(6)).await;
    db.execute_batch("COMMIT")?;
    while !made("started") {
        anyhow::ensure!(Instant::now() < until, "no agent started after the setup");
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    Ok(())
}
