use super::{peer::Peer, *};
use ruca_sessions::{Session, Store as Sessions};
use serde_json::json;

struct Running(Session);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.stop();
    }
}
#[tokio::test]
async fn active_terminal_selects_only_live_registered_interactive_sessions() -> Result<()> {
    let temp = tempdir()?;
    let root = temp.path().join("selected");
    let hidden = temp.path().join("private");
    let home = temp.path().join("profile");
    for path in [&root, &hidden, &home] {
        fs::create_dir(path)?;
    }
    let catalog = Store::new(home.clone());
    for path in [&root, &hidden] {
        catalog.add_as(path, ProjectKind::Folder)?;
    }
    let sessions = Sessions::at(&home)?;
    let worker = std::env::current_exe()?;
    let start_pty = |cwd: &Path| -> Result<Running> {
        Ok(Running(sessions.start(
            cwd,
            &[
                "/bin/sh".into(),
                "-c".into(),
                "test -t 0 && exec sleep 90".into(),
            ],
            &worker,
        )?))
    };
    let link = home.join("link");
    let invite = home.join("mobile");
    let host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&invite),
        false,
        &[("--share-terminals", &root), ("--control-terminals", &root)],
    )?;
    let mut peer = Peer::open(&link).await?;
    let strict = json!({"worktree":root,"requireUnambiguous":true});
    let method = "terminal.resolveActive";
    let private = start_pty(&hidden)?;
    assert_eq!(
        peer.call(method, json!({})).await?["error"]["code"],
        "no_active_terminal"
    );
    assert_eq!(
        peer.call(method, json!({"worktree":hidden})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(method, json!({"requireUnambiguous":"true"}))
            .await?["error"]["code"],
        "invalid_params"
    );
    let mobile_offer =
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(invite)?, "mobile")?;
    let mut mobile = Peer::authenticate(mobile_offer, false).await?;
    assert_eq!(
        mobile.call(method, strict.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let first = start_pty(&root)?;
    assert_eq!(
        peer.call(method, strict.clone()).await?["result"],
        json!({"handle":first.0.id()})
    );
    let identity = "terminal.resolveIdentity";
    let handle = |pty: &Running| json!({"terminal":pty.0.id()});
    assert_eq!(
        peer.call(identity, handle(&first)).await?["result"],
        json!({"identity":{"live":true,"handle":first.0.id()}})
    );
    assert_eq!(
        peer.call(identity, handle(&private)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        mobile.call(identity, handle(&first)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(identity, json!({"terminal":first.0.id(), "input":"hello"}))
            .await?["error"]["code"],
        "invalid_params"
    );
    let wait = |pty: &Running, ms: u64| json!({"terminal":pty.0.id(),"for":"exit","timeoutMs":ms});
    assert_eq!(
        peer.call("terminal.wait", wait(&private, 0)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call("terminal.wait", wait(&first, 0)).await?["result"]["wait"]["satisfied"],
        false
    );
    let finished = start_pty(&root)?;
    let (response, stopped) =
        tokio::join!(peer.call("terminal.wait", wait(&finished, 3000)), async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            finished.0.stop()
        });
    stopped?;
    assert_eq!(response?["result"]["wait"]["satisfied"], true);
    finished
        .0
        .wait_stopped(Instant::now() + Duration::from_secs(5))?;
    assert_eq!(
        peer.call(identity, handle(&finished)).await?["result"],
        json!({"identity":{"live":false,"handle":finished.0.id()}})
    );
    let second = start_pty(&root)?;
    assert_eq!(
        peer.call(method, json!({})).await?["result"],
        json!({"handle":second.0.id()})
    );
    assert_eq!(
        peer.call(method, strict.clone()).await?["error"]["code"],
        "no_active_terminal"
    );
    // An older live folder worker has a physical ID but cannot attest its registration.
    let db = rusqlite::Connection::open(
        home.join("sessions")
            .join(second.0.id().to_string())
            .join("session.sqlite3"),
    )?;
    db.execute_batch("DROP TABLE terminal_registration")?;
    assert_eq!(
        peer.call(identity, handle(&second)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(method, json!({})).await?["result"],
        json!({"handle":first.0.id()})
    );
    assert_eq!(
        peer.call(method, strict.clone()).await?["error"]["code"],
        "no_active_terminal"
    );
    second.0.stop()?;
    second
        .0
        .wait_stopped(Instant::now() + Duration::from_secs(5))?;
    assert_eq!(
        peer.call(method, strict.clone()).await?["result"],
        json!({"handle":first.0.id()})
    );
    catalog.remove(&root)?;
    catalog.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(method, strict.clone()).await?["error"]["code"],
        "permission_denied"
    );
    drop(host);
    fs::remove_file(&link)?;
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-terminals", &root)],
    )?;
    let mut peer = Peer::open(&link).await?;
    assert_eq!(
        peer.call(method, strict.clone()).await?["error"]["code"],
        "no_active_terminal"
    );
    assert_eq!(
        peer.call(identity, handle(&first)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call("terminal.wait", wait(&first, 0)).await?["error"]["code"],
        "permission_denied"
    );
    let fresh = start_pty(&root)?;
    assert_eq!(
        peer.call(method, strict.clone()).await?["result"],
        json!({"handle":fresh.0.id()})
    );
    // One that runs there and cannot be read hides no other, but nothing is certain with it.
    let damaged = start_pty(&root)?;
    let db = rusqlite::Connection::open(
        home.join("sessions")
            .join(damaged.0.id().to_string())
            .join("session.sqlite3"),
    )?;
    db.execute_batch("ALTER TABLE session RENAME COLUMN state TO lost")?;
    let list = peer.call("terminal.list", json!({})).await?;
    let active = peer.call(method, json!({})).await?;
    let certain = peer.call(method, strict).await?;
    // Its own worker has to write there to end.
    db.execute_batch("ALTER TABLE session RENAME COLUMN lost TO state")?;
    let shown = list["result"]["terminals"].to_string();
    assert!(shown.contains(&fresh.0.id().to_string()), "{list}");
    assert!(!shown.contains(&damaged.0.id().to_string()), "{list}");
    assert_eq!(active["result"], json!({"handle":fresh.0.id()}));
    assert!(certain.get("error").is_some(), "{certain}");
    Ok(())
}

#[tokio::test]
async fn process_inspection_uses_launch_identity_and_rechecks_native_process_birth() -> Result<()> {
    use ruca_remote::RuntimeRequest;
    let tmp = tempdir()?;
    let work = tmp.path().join("project");
    let profile = tmp.path().join("profile");
    fs::create_dir(&work)?;
    let store = Store::new(profile.clone());
    store.add_as(&work, ProjectKind::Folder)?;
    let link = profile.join("link");
    let _host = start(
        &profile,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-terminals", &work)],
    )?;
    let program = tmp.path().join("claude");
    fs::write(
        &program,
        "#!/bin/sh\n(echo PRIVATE_OUTPUT; exec /bin/sleep 90) &\nwait \"$!\"\n",
    )?;
    crate::program::executable(&program)?;
    let sessions = Sessions::at(&profile)?;
    let pty = Running(sessions.start(
        &work,
        &[
            "/usr/bin/env".into(),
            "EXAMPLE=PRIVATE_VALUE".into(),
            program.into_os_string(),
            "PRIVATE_ARG".into(),
        ],
        &std::env::current_exe()?,
    )?);
    // The shell can be recorded as running before its child is scheduled.
    // Start the observation window only after the child itself has written.
    anyhow::ensure!(
        matches!(
            pty.0
                .wait_for(Some("PRIVATE_OUTPUT"), Duration::from_secs(60))?,
            ruca_sessions::Waited::Found(_)
        ),
        "the terminal fixture child did not start"
    );
    let id = pty.0.id();
    let db = rusqlite::Connection::open(
        profile
            .join("sessions")
            .join(id.to_string())
            .join("session.sqlite3"),
    )?;
    db.execute("UPDATE session SET title='codex'", [])?;
    let mut peer = Peer::open(&link).await?;
    let request = |q| inspect(Offer::read_file(&link).unwrap(), q);
    let report = request(RuntimeRequest::TerminalAgentStatus(id)).await?;
    assert_eq!(
        report["result"]["agentStatus"]["launchAgent"], "claude",
        "{report}"
    );
    assert_eq!(report["result"]["agentStatus"]["isRunningAgent"], true);
    let until = Instant::now() + Duration::from_secs(6);
    loop {
        let inspection = request(RuntimeRequest::TerminalInspectProcess {
            terminal: id,
            scan_children: true,
        })
        .await?;
        assert!(!inspection.to_string().contains("PRIVATE"));
        if inspection["result"]["process"]["childProcessEvidence"] == "children" {
            break;
        }
        anyhow::ensure!(
            Instant::now() < until,
            "no live child observed: {inspection}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let params = json!({"terminal":id});
    assert_eq!(
        peer.call("terminal.isRunningAgent", params.clone()).await?["result"]["isRunningAgent"],
        true
    );
    assert_eq!(
        peer.call(
            "terminal.inspectProcess",
            json!({"terminal":id,"expectedIncarnationId":"stale"})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    db.execute("UPDATE resource_root SET born=born+1", [])?;
    let stale = pty.0.inspect_process(true)?;
    assert!(!stale.verified);
    assert!(!stale.is_running_agent);
    assert_eq!(stale.child_process_evidence, "unverifiable");
    db.execute("UPDATE resource_root SET born=born-1", [])?;
    store.remove(&work)?;
    store.add_as(&work, ProjectKind::Folder)?;
    assert_eq!(
        peer.call("terminal.agentStatus", params).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
