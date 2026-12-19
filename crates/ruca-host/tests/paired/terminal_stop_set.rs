use super::{peer::Peer, *};
use ruca_remote::RuntimeRequest;
use ruca_sessions::{Session, State, Uuid};
use serde_json::json;

struct Pty(Session);
impl Drop for Pty {
    fn drop(&mut self) {
        let _ = self.0.stop();
    }
}

#[tokio::test]
async fn stop_set_previews_only_current_approved_ptys_and_replays_without_stopping_later_arrivals()
-> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("home");
    let root = tmp.path().join("workspace");
    let link = home.join("runtime");
    let mobile = home.join("mobile");
    fs::create_dir(&root)?;
    let catalog = Store::new(home.clone());
    catalog.add_as(&root, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&home)?;
    let worker = std::env::current_exe()?;
    let launch = |cwd: &Path| {
        sessions
            .start(
                cwd,
                &[
                    "/bin/sh".into(),
                    "-c".into(),
                    "echo ready; exec sleep 90".into(),
                ],
                &worker,
            )
            .map(Pty)
    };
    let first = launch(&root)?;
    let second = launch(&root)?;
    let other = launch(tmp.path())?;
    let mut approved = [first.0.id(), second.0.id()];
    approved.sort_unstable();
    let request = |approval| RuntimeRequest::TerminalStop {
        worktree: root.to_str().unwrap().into(),
        approval,
    };
    let single = home.join("single");
    let single_host = start(
        &home,
        "127.0.0.1:0",
        &single,
        None,
        false,
        &[("--stop-terminals", &root)],
    )?;
    assert!(
        inspect(Offer::read_file(&single)?, request(None))
            .await
            .is_err()
    );
    let mut old = Peer::open(&single).await?;
    assert_eq!(
        old.call(
            "terminal.stop",
            json!({"worktree":root,"approval":Uuid::new_v4()})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    drop(single_host);
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[("--stop-terminal-set", &root)],
    )?;
    let query = |approval| inspect(Offer::read_file(&link).unwrap(), request(approval));
    let preview = query(None).await?["result"].clone();
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["livePtyIds"], json!(approved));
    assert_eq!(preview["keepHistory"], true);
    let key: Uuid = serde_json::from_value(preview["approval"].clone())?;
    let apply = json!({"worktree":root,"approval":key});
    let mut peer = Peer::open(&link).await?;
    let credential =
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?;
    let mut phone = Peer::authenticate(credential, false).await?;
    for (method, params) in [
        ("ruca.terminal.stopPreview", json!({"worktree":root})),
        ("terminal.stop", apply.clone()),
    ] {
        assert_eq!(
            phone.call(method, params).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        peer.call("terminal.stop", json!({"worktree":root})).await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        peer.call(
            "terminal.stop",
            json!({"worktree":root,"approval":key,"force":true})
        )
        .await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        peer.call(
            "terminal.stop",
            json!({"worktree":tmp.path(),"approval":key})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        query(Some(Uuid::new_v4())).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(
            "terminal.stopExact",
            json!({"worktree":root,"expectedPtyIds":[approved[0]],"targetOnly":true})
        )
        .await?["error"]["code"],
        "permission_denied"
    );

    // A late arrival invalidates the current set, even with the right approval.
    let late = launch(&root)?;
    assert_eq!(
        query(Some(key)).await?["error"]["code"],
        "terminal_stop_pty_set_mismatch"
    );
    assert_eq!(late.0.info()?.state, State::Running);
    late.0.stop()?;
    late.0
        .wait_stopped(Instant::now() + Duration::from_secs(6))?;
    assert_eq!(query(None).await?["result"], preview);

    // A second database failing to reserve its writer must roll back the
    // previous prepared stop. Use the same order as the coordinator.
    let db = |i: usize| {
        rusqlite::Connection::open(
            home.join("sessions")
                .join(approved[i].to_string())
                .join("session.sqlite3"),
        )
    };
    let mut locked = db(1)?;
    let write = locked.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    assert_eq!(
        query(Some(key)).await?["error"]["code"],
        "terminal_liveness_unavailable"
    );
    assert_eq!(
        db(0)?.query_row("SELECT stop FROM session", [], |row| row.get::<_, u32>(0))?,
        0
    );
    drop(write);
    for session in [&first, &second, &other] {
        assert_eq!(session.0.info()?.state, State::Running);
    }
    let answer = query(Some(key)).await?["result"].clone();
    assert_eq!(answer["replayed"], false);
    assert_eq!(answer["postStopVerified"], true);
    assert_eq!(answer["stoppedPtyIds"], json!(approved));
    assert_eq!(answer["requestedPtyIds"], json!(approved));
    assert_eq!(answer["unconfirmedPtyIds"], json!([]));
    for session in [&first, &second] {
        assert_eq!(session.0.info()?.state, State::Stopped);
        assert!(String::from_utf8_lossy(&session.0.transcript()?).contains("ready"));
    }
    let replacement = launch(&root)?;
    let mut replay = answer;
    replay["replayed"] = true.into();
    assert_eq!(query(Some(key)).await?["result"], replay);
    assert_eq!(query(None).await?["result"], replay);
    assert_eq!(replacement.0.info()?.state, State::Running);
    assert_eq!(other.0.info()?.state, State::Running);
    catalog.remove(&root)?;
    catalog.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        query(Some(key)).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
