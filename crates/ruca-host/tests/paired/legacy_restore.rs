use super::{peer::Peer, *};
use ruca_sessions::{Store as Sessions, Uuid};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

#[tokio::test]
async fn legacy_restore_refusal_retains_the_source_and_concurrent_retry_starts_one_provider_pty()
-> Result<()> {
    let home = tempdir()?;
    let project = tempdir()?;
    let cli = tempdir()?;
    let root = project.path();
    let program = cli.path().join("codex");
    fs::write(
        &program,
        "#!/bin/sh\ntest -t 0 && test -t 1 && printf 'fixture %s %s\\n' \"$1\" \"$2\"\n",
    )?;
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700))?;
    let source = Uuid::new_v4();
    let thread = Uuid::new_v4();
    let link = home.path().join("runtime.link");
    let catalog = Store::new(home.path().to_owned());
    catalog.add_as(root, ProjectKind::Folder)?;
    let sessions = Sessions::at(home.path())?;
    let boot = |restore: bool| -> Result<Host> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        cmd.arg("--terminal-program").arg(&program).args([
            "--terminal-arg",
            "resume",
            "--terminal-arg",
            &thread.to_string(),
            "--allow-resume-automatic-work",
        ]);
        if restore {
            cmd.arg("--restore-terminal-source").arg(source.to_string());
        }
        let _ = fs::remove_file(&link);
        start_command(
            cmd,
            home.path(),
            "127.0.0.1:0",
            &link,
            None,
            &[("--start-terminal", root)],
        )
    };
    let initial = boot(false)?;
    let mut peer = Peer::open(&link).await?;
    assert_eq!(
        peer.call(
            "terminal.create",
            json!({"worktree":root,"clientMutationId":source})
        )
        .await?["result"]["ptyId"],
        source.to_string()
    );
    let original = sessions.open(source)?;
    original.wait_stopped(Instant::now() + Duration::from_secs(8))?;
    let bytes = original.transcript()?;
    assert!(String::from_utf8_lossy(&bytes).contains(&format!("fixture resume {thread}")));
    drop(initial);
    let _host = boot(true)?;
    let mut a = Peer::open(&link).await?;
    let mut b = Peer::open(&link).await?;
    let req = json!({"worktree":root,"rucaRestoreSource":source});
    let mut malicious = req.clone();
    malicious["command"] = json!("not used");
    assert_eq!(
        a.call("terminal.create", malicious).await?["error"]["code"],
        "permission_denied"
    );
    let cap = sessions.start(
        root,
        &["/bin/sleep".into(), "8".into()],
        Path::new(env!("CARGO_BIN_EXE_ruca-host")),
    )?;
    sessions.capacity(Some(Some(1)))?;
    assert_eq!(
        a.call("terminal.create", req.clone()).await?["error"]["code"],
        "terminal_restore_retryable"
    );
    let rows = a.call("runtime.automaticWork.resume", json!({})).await?;
    let record = &rows["result"]["automaticWork"]["legacyRestores"][0];
    assert_eq!(record["sessionId"], source.to_string());
    assert_eq!(record["reason"], "host_cap");
    assert_eq!(record["command"], format!("codex resume {thread}"));
    cap.stop()?;
    cap.wait_stopped(Instant::now() + Duration::from_secs(8))?;
    let (first, second) = tokio::join!(
        a.call("terminal.create", req.clone()),
        b.call("terminal.create", req)
    );
    let target = first?["result"]["ptyId"]
        .as_str()
        .unwrap()
        .parse::<Uuid>()?;
    assert_ne!(target, source);
    assert_eq!(second?["result"]["ptyId"], target.to_string());
    let recovered = sessions.open(target)?;
    recovered.wait_stopped(Instant::now() + Duration::from_secs(8))?;
    assert_eq!(recovered.transcript()?, bytes);
    assert_eq!(original.transcript()?, bytes);
    assert_eq!(sessions.list()?.len(), 3);
    assert_eq!(
        a.call("runtime.automaticWork.status", json!({})).await?["result"]["automaticWork"]["legacyRestores"],
        json!([])
    );
    Ok(())
}
