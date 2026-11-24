use super::{peer::Peer, *};
use base64::engine::general_purpose::STANDARD;
use orca_remote::terminal_follow::{Route, follow_from};
use orca_sessions::{State, Store as Sessions, Uuid};
use serde_json::json;

#[tokio::test]
async fn approved_terminal_creation_is_scoped_durable_and_replays_its_byte_journal() -> Result<()> {
    let home = tempdir()?;
    let project = tempdir()?;
    let other = tempdir()?;
    let root = project.path();
    let catalog = Store::new(home.path().to_owned());
    for p in [root, other.path()] {
        catalog.add_as(p, ProjectKind::Folder)?;
    }
    let sessions = Sessions::at(home.path())?;
    sessions.capacity(Some(Some(1)))?;
    let link = home.path().join("runtime.link");
    let mobile = home.path().join("mobile.link");
    let host_with = |program: &str, script: &str| -> Result<Host> {
        let _ = fs::remove_file(&link);
        let _ = fs::remove_file(&mobile);
        let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        command
            .args(["--terminal-program", program, "--terminal-arg=-c"])
            .arg(format!("--terminal-arg={script}"));
        start_command(
            command,
            home.path(),
            "127.0.0.1:0",
            &link,
            Some(&mobile),
            &[("--start-terminal", root), ("--share-terminals", root)],
        )
    };
    let script = r#"test -t 0 && test -t 1 || exit 9; printf 'approved-once\n'; pwd -P; IFS= read -r line; printf 'finished\n'"#;
    let host = host_with("/bin/sh", script)?;
    let id = Uuid::new_v4();
    let request = json!({"worktree":root,"clientMutationId":id});
    let mut first = Peer::open(&link).await?;
    let mut second = Peer::open(&link).await?;
    let phone_offer =
        orca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?;
    let mut phone = Peer::authenticate(phone_offer, false).await?;
    assert_eq!(
        phone.call("terminal.create", request.clone()).await?["error"]["code"],
        "permission_denied"
    );
    for field in [
        "command",
        "cwd",
        "shell",
        "env",
        "launchAgent",
        "launchConfig",
        "executionHostId",
        "expectedSshTargetId",
    ] {
        let mut bad = request.clone();
        bad[field] = json!("ignored");
        assert_eq!(
            first.call("terminal.create", bad).await?["error"]["code"],
            "invalid_params",
            "{field}"
        );
    }
    assert_eq!(
        first
            .call(
                "terminal.create",
                json!({"worktree":other.path(),"clientMutationId":id})
            )
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        first
            .call("terminal.create", json!({"worktree":root}))
            .await?["error"]["code"],
        "invalid_params"
    );
    let (a, b) = tokio::join!(
        first.call("terminal.create", request.clone()),
        second.call("terminal.create", request.clone())
    );
    for reply in [a?, b?] {
        assert_eq!(reply["result"]["ptyId"], id.to_string(), "{reply}");
    }
    assert_eq!(sessions.list()?.len(), 1);
    assert_eq!(
        first
            .call(
                "terminal.create",
                json!({"worktree":root,"clientMutationId":Uuid::new_v4()})
            )
            .await?["error"]["code"],
        "terminal_capacity"
    );
    assert_eq!(
        first
            .call("terminal.send", json!({"terminal":id,"text":"unapproved"}))
            .await?["error"]["code"],
        "permission_denied"
    );
    let mut terminal = sessions.open(id)?;
    let until = Instant::now() + Duration::from_secs(5);
    let prefix = fs::canonicalize(root)?.display().to_string();
    while !String::from_utf8_lossy(&terminal.transcript()?).contains(&prefix) {
        anyhow::ensure!(
            Instant::now() < until,
            "Approved command did not print its PTY cwd"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    terminal.send(b"complete\n")?;
    terminal.wait_stopped(Instant::now() + Duration::from_secs(5))?;
    assert_eq!(terminal.info()?.state, State::Exited);
    let journal = terminal.transcript()?;
    assert_eq!(
        String::from_utf8_lossy(&journal)
            .matches("approved-once")
            .count(),
        1
    );
    let mut pages = Vec::new();
    follow_from(
        Offer::read_file(&link)?,
        Route::Direct,
        id,
        0,
        Some(4),
        |event| {
            if let Some(data) = event["base64"].as_str() {
                pages.extend(STANDARD.decode(data)?);
            }
            Ok(())
        },
    )
    .await?;
    assert_eq!(pages, journal[4..]);
    drop(host);
    let host = host_with("/bin/sh", script)?;
    let mut retry = Peer::open(&link).await?;
    assert_eq!(
        retry.call("terminal.create", request.clone()).await?["result"]["state"],
        "exited"
    );
    assert_eq!(sessions.list()?.len(), 1);
    drop(host);
    let _host = host_with("/bin/sh", "exit 0")?;
    let mut retry = Peer::open(&link).await?;
    assert_eq!(
        retry.call("terminal.create", request.clone()).await?["error"]["code"],
        "terminal_request_conflict"
    );
    catalog.remove(root)?;
    assert_eq!(
        retry.call("terminal.create", request).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(sessions.list()?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn changed_approved_program_and_unrelated_session_ids_cannot_start_a_terminal() -> Result<()>
{
    use std::os::unix::fs::PermissionsExt;
    let home = tempdir()?;
    let repo = tempdir()?;
    let bin = tempdir()?;
    let root = repo.path();
    let catalog = Store::new(home.path().to_owned());
    catalog.add_as(root, ProjectKind::Folder)?;
    let program = bin.path().join("approved-tool");
    fs::write(&program, "#!/bin/sh\nexit 0\n")?;
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700))?;
    let link = home.path().join("runtime.link");
    let _host = start(
        home.path(),
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--start-terminal", root), ("--terminal-program", &program)],
    )?;
    let mut runtime = Peer::open(&link).await?;
    let sessions = Sessions::at(home.path())?;
    let unrelated = sessions.start(
        root,
        &["/usr/bin/true".into()],
        Path::new(env!("CARGO_BIN_EXE_ruca-host")),
    )?;
    unrelated.wait_stopped(Instant::now() + Duration::from_secs(5))?;
    assert_eq!(
        runtime
            .call(
                "terminal.create",
                json!({"worktree":root,"clientMutationId":unrelated.id()})
            )
            .await?["error"]["code"],
        "terminal_request_conflict"
    );
    let lost_id = Uuid::new_v4();
    let lost_request = json!({"worktree":root,"clientMutationId":lost_id});
    let partial = home.path().join("sessions").join(format!(".new-{lost_id}"));
    fs::create_dir(&partial)?;
    fs::set_permissions(&partial, fs::Permissions::from_mode(0o700))?;
    fs::write(
        partial.join("session.sqlite3"),
        b"abandoned unpublished data",
    )?;
    let mut disconnected = Peer::open(&link).await?;
    disconnected
        .send("lost-reply", "terminal.create", lost_request.clone())
        .await?;
    drop(disconnected);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !sessions.list()?.iter().any(|s| s.id == lost_id) {
        anyhow::ensure!(
            Instant::now() < deadline,
            "Unacknowledged launch was not published"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        runtime.call("terminal.create", lost_request).await?["result"]["ptyId"],
        lost_id.to_string()
    );
    sessions
        .open(lost_id)?
        .wait_stopped(Instant::now() + Duration::from_secs(5))?;
    assert!(!partial.exists());
    fs::write(&program, "#!/bin/sh\nprintf changed > forbidden\n")?;
    assert_eq!(
        runtime
            .call(
                "terminal.create",
                json!({"worktree":root,"clientMutationId":Uuid::new_v4()})
            )
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(sessions.list()?.len(), 2);
    assert!(!root.join("forbidden").exists());
    Ok(())
}

#[test]
fn approved_program_must_be_outside_the_worktree_and_other_file_mutation_grants() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let home = tempdir()?;
    let workspace = tempdir()?;
    let writable = tempdir()?;
    let catalog = Store::new(home.path().to_owned());
    for root in [workspace.path(), writable.path()] {
        catalog.add_as(root, ProjectKind::Folder)?;
    }
    let link = home.path().join("runtime.link");
    for root in [workspace.path(), writable.path()] {
        let program = root.join("tool");
        fs::write(&program, "#!/bin/sh\nexit 0\n")?;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700))?;
        let mut child = Host(
            Command::new(env!("CARGO_BIN_EXE_ruca-host"))
                .env("RUCA_HOME", home.path())
                .args(["--listen", "127.0.0.1:0", "--pairing-file"])
                .arg(&link)
                .arg("--start-terminal")
                .arg(workspace.path())
                .arg("--edit-files")
                .arg(writable.path())
                .arg("--terminal-program")
                .arg(program)
                .stderr(Stdio::piped())
                .spawn()?,
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = child.0.try_wait()? {
                break status;
            }
            anyhow::ensure!(
                Instant::now() < deadline,
                "Host accepted an executable in a mutable worktree"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(!status.success());
        let error = std::io::read_to_string(child.0.stderr.take().unwrap())?;
        assert!(error.contains("outside worktrees"), "{error}");
        assert!(!link.exists());
    }
    Ok(())
}
