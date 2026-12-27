use super::*;
use ruca_remote::RuntimeRequest;
use ruca_workspace::Environment;
use serde_json::json;

#[tokio::test]
async fn registered_targets_are_read_through_the_runtime_grant() -> Result<()> {
    let temp = tempdir()?;
    let home = temp.path();
    let runtime = home.join("runtime.link");
    let mobile = home.join("mobile.link");
    let disabled = start(home, "127.0.0.1:0", &runtime, None, false, &[])?;
    for request in [
        RuntimeRequest::SshTargets,
        RuntimeRequest::SshRemovedTargetLabels,
        RuntimeRequest::HostWslDistros,
    ] {
        assert_eq!(
            inspect(Offer::read_file(&runtime)?, request).await?["error"]["code"],
            "permission_denied"
        );
    }
    drop(disabled);
    let store = Store::new(home.to_owned());
    for (name, dest) in [
        ("Dev", Some("ssh://alice@[::1]:2202")),
        ("Local", None),
        ("Office", Some("office-alias")),
    ] {
        store.add_environment(
            name,
            Environment {
                pairing_file: runtime.clone(),
                host_key: Offer::read_file(&runtime)?.pinned_host_key(),
                ssh: dest.map(str::to_owned),
            },
        )?;
    }
    let link = home.join("granted.link");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--share-host-targets");
    let _host = start_command(command, home, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let read = |req| inspect(Offer::read_file(&link).unwrap(), req);
    assert_eq!(
        read(RuntimeRequest::SshTargets).await?["result"]["targets"],
        json!([
            {"id":"Dev","label":"Dev","connected":false,"allowRemoteCliControl":false,"host":"::1","port":2202,"username":"alice"},
            {"id":"Office","label":"Office","connected":false,"allowRemoteCliControl":false,"host":"office-alias","port":22,"username":"","configHost":"office-alias"}
        ])
    );
    assert_eq!(
        read(RuntimeRequest::SshTargetSummaries).await?["result"]["targets"],
        json!([{"id":"Dev","label":"Dev","connected":false},{"id":"Office","label":"Office","connected":false}])
    );
    let mut wire = super::peer::Peer::open(&link).await?;
    assert_eq!(
        wire.call("ssh.listTargets", json!({})).await?["result"],
        read(RuntimeRequest::SshTargetSummaries).await?["result"]
    );
    assert_eq!(
        wire.call("ssh.listRemovedTargetLabels", json!({"unexpected":true}))
            .await?["error"]["code"],
        "invalid_params"
    );
    let saved = store.environments()?["Office"].clone();
    assert_eq!(
        read(RuntimeRequest::SshRemovedTargetLabels).await?["result"],
        json!({"labels":{}})
    );
    store.remove_environment("Office")?;
    store.remove_environment("Local")?;
    assert_eq!(
        read(RuntimeRequest::SshRemovedTargetLabels).await?["result"],
        json!({"labels":{"Office":"Office"}})
    );
    store.add_environment("New office", saved.clone())?;
    store.edit_environment("New office", &saved, "Office", saved.clone())?;
    assert_eq!(
        read(RuntimeRequest::SshRemovedTargetLabels).await?["result"],
        json!({"labels":{"New office":"New office"}})
    );
    let mut direct = saved.clone();
    direct.ssh = None;
    store.edit_environment("Office", &saved, "Office", direct)?;
    assert_eq!(
        read(RuntimeRequest::SshRemovedTargetLabels).await?["result"],
        json!({"labels":{"Office":"Office", "New office":"New office"}})
    );
    assert_eq!(
        read(RuntimeRequest::SshTargetSummaries).await?["result"]["targets"],
        json!([{"id":"Dev","label":"Dev","connected":false}])
    );
    let availability = read(RuntimeRequest::HostWslAvailable).await?;
    let distributions = read(RuntimeRequest::HostWslDistros).await?;
    assert!(availability["result"].is_boolean(), "{availability}");
    assert!(distributions["result"].is_array(), "{distributions}");
    #[cfg(not(windows))]
    {
        assert_eq!(availability["result"], false);
        assert_eq!(distributions["result"], json!([]));
    }
    let code = fs::read_to_string(mobile)?;
    let mut offer: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(code.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    offer["scope"] = json!("runtime");
    let mobile_as_runtime = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(offer.to_string())
    );
    for req in [
        RuntimeRequest::SshTargets,
        RuntimeRequest::SshRemovedTargetLabels,
        RuntimeRequest::HostWslAvailable,
    ] {
        assert_eq!(
            inspect(Offer::read(mobile_as_runtime.as_bytes())?, req).await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn runtime_can_detect_and_refresh_installed_agent_ids_without_starting_any() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempdir()?;
    let root = temp.path();
    let no_grant = root.join("disabled.link");
    let closed = start(root, "127.0.0.1:0", &no_grant, None, false, &[])?;
    let inventory = |worktree_id, repo_id, worktree_host_id| RuntimeRequest::InstalledAgents {
        worktree_id,
        repo_id,
        worktree_host_id,
    };
    assert_eq!(
        inspect(Offer::read_file(&no_grant)?, inventory(None, None, None)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        inspect(
            Offer::read_file(&no_grant)?,
            RuntimeRequest::DetectAgents { refresh: false }
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    drop(closed);
    let tools = root.join("bin");
    fs::create_dir(&tools)?;
    let marker = root.join("ran");
    let install = |name: &str| -> Result<()> {
        let file = tools.join(name);
        fs::write(
            &file,
            format!("#!/bin/sh\necho ran > '{}'\n", marker.display()),
        )?;
        fs::set_permissions(file, fs::Permissions::from_mode(0o700))?;
        Ok(())
    };
    install("cbc")?;
    let workspace = tempdir()?;
    let project_dir = ruca_workspace::canonical_path(workspace.path())?;
    let git =
        ruca_workspace::diagnostics::locate("git", &ruca_workspace::diagnostics::search_path()?)
            .expect("the integration suite requires Git");
    std::os::unix::fs::symlink(git, tools.join("git"))?;
    let store = Store::new(root.to_owned());
    let project = store.add_as(&project_dir, ProjectKind::Folder)?;
    let folder_id = format!(
        "folder:{}",
        store.folder_registration(&project_dir)?.folder_workspace_id
    );
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--share-host-diagnostics").env("PATH", &tools);
    let runtime = root.join("allowed.link");
    let _host = start_command(
        command,
        root,
        "127.0.0.1:0",
        &runtime,
        None,
        &[("--diagnose-workspace", &project_dir)],
    )?;
    let read = |req| inspect(Offer::read_file(&runtime).unwrap(), req);
    assert_eq!(
        read(inventory(None, None, None)).await?["result"],
        json!({"agents":["codebuddy"],"settings":{"defaultTuiAgent":null,"disabledTuiAgents":[]}})
    );
    store.update_agent_preferences(
        Some("codebuddy"),
        &[],
        &["grok".into()],
        ruca_terminal::agents::supported,
    )?;
    let scoped = read(inventory(
        Some(folder_id.clone()),
        Some(project.runtime_id()),
        Some("local".into()),
    ))
    .await?;
    let detect = |id: String, host: &str| {
        RuntimeRequest::DetectWorkspaceAgents(ruca_remote::AgentScope {
            worktree_id: Some(id),
            repo_id: Some(project.runtime_id()),
            worktree_host_id: Some(host.into()),
        })
    };
    assert_eq!(
        read(detect(folder_id.clone(), "local")).await?["result"],
        json!(["codebuddy"])
    );
    assert_eq!(
        read(detect(folder_id.clone(), "runtime:foreign")).await?["error"]["code"],
        "worktree_execution_host_unresolved"
    );
    assert_eq!(
        read(detect("folder:unregistered".into(), "local")).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        read(detect("global-floating-terminal".into(), "local")).await?["error"]["code"],
        "invalid_params"
    );
    let context = |repo: String| RuntimeRequest::ProjectLaunchContext { repo };
    let info = read(context(project.runtime_id())).await?;
    let runtime = &info["result"]["executionContext"]["projectRuntime"]["runtime"];
    assert_eq!(info["result"]["workspaceKind"], "folder");
    assert_eq!(info["result"]["agents"], json!(["codebuddy"]));
    assert_eq!(runtime["kind"], "local-host");
    assert_eq!(
        runtime["projectId"],
        format!("repo:{}", project.runtime_id())
    );
    assert_eq!(
        read(context("missing".to_owned())).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        scoped["result"]["settings"],
        json!({"defaultTuiAgent":"codebuddy","disabledTuiAgents":["grok"]})
    );
    assert_eq!(
        read(inventory(
            Some(folder_id.clone()),
            Some("other".into()),
            None
        ))
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        read(inventory(Some(folder_id), None, Some("ssh:other".into()))).await?["error"]["code"],
        "worktree_execution_host_unresolved"
    );
    let platform = read(RuntimeRequest::HostPlatform).await?["result"]["platform"].clone();
    assert!(matches!(platform.as_str(), Some("linux" | "darwin")));
    assert_eq!(
        read(RuntimeRequest::DetectAgents { refresh: false }).await?["result"],
        json!(["codebuddy"])
    );
    install("codex")?;
    assert_eq!(
        read(RuntimeRequest::DetectAgents { refresh: true }).await?["result"],
        json!(["codebuddy", "codex"])
    );
    assert!(!marker.exists());
    Ok(())
}

#[tokio::test]
async fn removing_approved_ssh_registration_preserves_offline_credentials_and_replacements()
-> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path();
    let store = Store::new(home.to_owned());
    let credential = home.join("offline.link");
    fs::write(&credential, "offline credential")?;
    let saved = ruca_workspace::Environment {
        host_key: "saved key".into(),
        pairing_file: credential.clone(),
        ssh: Some("build.example.invalid".into()),
    };
    for name in ["release", "keep"] {
        store.add_environment(name, saved.clone())?;
    }
    let link = home.join("hub.link");
    let mobile = home.join("mobile.link");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.args(["--allow-remove-ssh-target", "release"]);
    let _host = start_command(cmd, home, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let remove = |name: &str| {
        inspect(
            Offer::read_file(&link).unwrap(),
            RuntimeRequest::SshRemove {
                target: name.into(),
            },
        )
    };
    let mut peer = super::peer::Peer::open(&link).await?;
    let phone = ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?;
    let mut phone = super::peer::Peer::authenticate(phone, false).await?;
    assert_eq!(
        phone
            .call("ssh.removeTarget", json!({"targetId":"release"}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(
            "ssh.removeTarget",
            json!({"targetId":"release","extra":true})
        )
        .await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(remove("keep").await?["error"]["code"], "permission_denied");
    assert_eq!(
        peer.call("ssh.connect", json!({"targetId":"release"}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(remove("release").await?["result"], json!({"removed":true}));
    assert_eq!(remove("release").await?["result"], json!({"removed":true}));
    assert_eq!(
        store
            .removed_ssh_labels()?
            .get("release")
            .map(String::as_str),
        Some("release")
    );
    assert!(store.environments()?.contains_key("keep"));
    assert_eq!(fs::read_to_string(&credential)?, "offline credential");
    store.add_environment("release", saved)?;
    assert_eq!(
        remove("release").await?["error"]["code"],
        "permission_denied"
    );
    assert!(store.environments()?.contains_key("release"));
    Ok(())
}

#[tokio::test]
async fn terminal_capabilities_require_both_destination_grants() -> Result<()> {
    let tmp = tempdir()?;
    for (i, grants) in [
        &[][..],
        &["--share-host-targets"][..],
        &["--share-host-diagnostics"][..],
        &["--share-host-targets", "--share-host-diagnostics"][..],
    ]
    .into_iter()
    .enumerate()
    {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        cmd.args(grants);
        let link = tmp.path().join(format!("terminal-{i}.link"));
        let _host = start_command(cmd, tmp.path(), "127.0.0.1:0", &link, None, &[])?;
        let read = |request| inspect(Offer::read_file(&link).unwrap(), request);
        let mut reply = read(RuntimeRequest::HostTerminalCapabilities).await?;
        if grants.len() < 2 {
            assert_eq!(reply["error"]["code"], "permission_denied");
            continue;
        }
        let expected = json!({
            "hostPlatform":read(RuntimeRequest::HostPlatform).await?["result"]["platform"],
            "wslAvailable":read(RuntimeRequest::HostWslAvailable).await?["result"],
            "wslDistros":read(RuntimeRequest::HostWslDistros).await?["result"],
            "pwshAvailable":read(RuntimeRequest::HostPwshAvailable).await?["result"],
            "gitBashAvailable":read(RuntimeRequest::HostGitBashAvailable).await?["result"],
        });
        // The first start of PowerShell can take longer than the host waits for it.
        if reply["result"]["pwshAvailable"] == false && expected["pwshAvailable"] == true {
            reply = read(RuntimeRequest::HostTerminalCapabilities).await?;
        }
        assert_eq!(reply["result"], expected);
    }
    Ok(())
}

#[tokio::test]
async fn windows_shell_probes_require_the_runtime_diagnostics_grant() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path();
    let no_grant = home.join("disabled-shells.link");
    let disabled = start(home, "127.0.0.1:0", &no_grant, None, false, &[])?;
    let probes = || {
        [
            RuntimeRequest::HostPwshAvailable,
            RuntimeRequest::HostGitBashAvailable,
        ]
    };
    for request in probes() {
        assert_eq!(
            inspect(Offer::read_file(&no_grant)?, request).await?["error"]["code"],
            "permission_denied"
        );
    }
    drop(disabled);
    let tools = home.join("PortableGit").join("usr").join("bin");
    fs::create_dir_all(&tools)?;
    // Neither this file nor the unrelated Bash on the operating system's PATH is a Windows PE.
    fs::write(tools.join("pwsh.exe"), b"ordinary data")?;
    fs::write(tools.join("bash.exe"), b"ordinary data")?;
    let link = home.join("shells.link");
    let mobile = home.join("shells-mobile.link");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--share-host-diagnostics").env("PATH", &tools);
    for key in [
        "ProgramFiles",
        "ProgramW6432",
        "ProgramFiles(x86)",
        "LOCALAPPDATA",
    ] {
        command.env(key, home.join("unused-root"));
    }
    let _host = start_command(command, home, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    for request in probes() {
        assert_eq!(
            inspect(Offer::read_file(&link)?, request).await?["result"],
            false
        );
    }
    #[cfg(windows)]
    {
        let candidate = tools.join("bash.exe");
        fs::remove_file(&candidate)?;
        fs::copy(env!("CARGO_BIN_EXE_ruca-host"), &candidate)?;
        assert_eq!(
            inspect(
                Offer::read_file(&link)?,
                RuntimeRequest::HostGitBashAvailable
            )
            .await?["result"],
            true
        );
    }
    let code = fs::read_to_string(mobile)?;
    let mut offer: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(code.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    offer["scope"] = json!("runtime");
    let forged = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(offer.to_string())
    );
    for request in probes() {
        assert_eq!(
            inspect(Offer::read(forged.as_bytes())?, request).await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}

#[tokio::test]
async fn workspace_doctor_checks_only_the_registered_grant_without_running_project_code()
-> Result<()> {
    let home = tempdir()?;
    let workspace = tempdir()?;
    let other = tempdir()?;
    let store = Store::new(home.path().to_owned());
    let registered = store.add_as(workspace.path(), ProjectKind::Folder)?;
    store.add_as(other.path(), ProjectKind::Folder)?;
    fs::write(workspace.path().join("Cargo.toml"), "")?;
    fs::write(
        workspace.path().join("package.json"),
        r#"{"packageManager":"pnpm@10","scripts":{"install":"exit 1"}}"#,
    )?;
    let runtime = home.path().join("runtime.link");
    let mobile = home.path().join("mobile.link");
    let empty_path = tempdir()?;
    let mut host = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    host.env("PATH", empty_path.path());
    let _host = start_command(
        host,
        home.path(),
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        &[("--diagnose-workspace", workspace.path())],
    )?;
    let doctor = |path: &Path| RuntimeRequest::EnvironmentDoctor {
        path: path.to_string_lossy().into_owned(),
    };
    let read = |req| inspect(Offer::read_file(&runtime).unwrap(), req);
    let reply = read(doctor(workspace.path())).await?;
    let result = &reply["result"];
    assert_eq!(result["worktreePath"], json!(registered.path));
    assert_eq!(result["ok"], false);
    let checks = result["checks"].as_array().unwrap();
    for id in ["tool.git", "tool.cargo", "tool.node", "tool.pnpm"] {
        assert!(
            checks
                .iter()
                .any(|c| c["id"] == id && c["status"] == "fail" && c["remediation"].is_string())
        );
    }
    assert!(
        checks
            .iter()
            .any(|c| c["id"] == "disk.free" && c["message"].as_str().unwrap().contains("GiB"))
    );
    assert!(
        !result
            .to_string()
            .contains(&*empty_path.path().to_string_lossy())
    );
    assert_eq!(
        read(doctor(other.path())).await?["error"]["code"],
        "permission_denied"
    );
    let code = fs::read_to_string(mobile)?;
    let mut offer: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(code.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    offer["scope"] = json!("runtime");
    let mobile_token = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(offer.to_string())
    );
    assert_eq!(
        inspect(
            Offer::read(mobile_token.as_bytes())?,
            doctor(workspace.path())
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    fs::remove_file(workspace.path().join("package.json"))?;
    let manifest = other.path().join("external.json");
    fs::write(&manifest, r#"{"packageManager":"yarn@4"}"#)?;
    fs::hard_link(manifest, workspace.path().join("package.json"))?;
    let reply = read(doctor(workspace.path())).await?;
    assert!(
        reply["result"]["checks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["id"] != "tool.yarn")
    );
    store.remove(workspace.path())?;
    assert_eq!(
        read(doctor(workspace.path())).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn opening_an_ssh_target_requires_the_current_grant_and_redacts_transport_errors()
-> Result<()> {
    use ruca_workspace::Environment;
    use std::os::unix::fs::PermissionsExt;
    let profile = tempdir()?;
    let root = profile.path();
    let origin = root.join("remote.link");
    let origin_host = start(root, "127.0.0.1:0", &origin, None, false, &[])?;
    let store = Store::new(root.to_owned());
    let saved = Environment {
        pairing_file: origin.clone(),
        host_key: Offer::read_file(&origin)?.pinned_host_key(),
        ssh: Some("test.example.invalid".into()),
    };
    store.add_environment("My Build", saved.clone())?;
    store.add_environment("Other", saved.clone())?;
    assert_eq!(
        inspect(
            Offer::read_file(&origin)?,
            RuntimeRequest::SshState {
                target: "My Build".into()
            }
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert!(
        inspect(
            Offer::read_file(&origin)?,
            RuntimeRequest::SshConnect {
                target: "My Build".into()
            }
        )
        .await
        .is_err()
    );
    drop(origin_host);
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    let bin = root.join("bin");
    fs::create_dir(&bin)?;
    let marker = bin.join("attempts");
    let ssh = bin.join("ssh");
    fs::write(
        &ssh,
        "#!/bin/sh\nfor last do :; done\n[ \"$last\" = -V ] && exit 0\necho attempted >> \"$ATTEMPTS\"\necho private-debug >&2\nexit 1\n",
    )?;
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700))?;
    command.env("ATTEMPTS", &marker).env("PATH", &bin).args([
        "--share-host-targets",
        "--connect-ssh-target",
        "My Build",
        "--allow-browse-ssh-target",
        "My Build",
    ]);
    let link = root.join("hub.link");
    let mobile = root.join("mobile-for-ssh.link");
    let _host = start_command(command, root, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let read = |r| inspect(Offer::read_file(&link).unwrap(), r);
    let state = || RuntimeRequest::SshState {
        target: "My Build".into(),
    };
    let connect = || RuntimeRequest::SshConnect {
        target: "My Build".into(),
    };
    assert_eq!(
        read(state()).await?["result"]["state"]["status"],
        "disconnected"
    );
    assert_eq!(
        read(RuntimeRequest::SshConnect {
            target: "Other".into()
        })
        .await?["error"]["code"],
        "permission_denied"
    );
    let mut peer = super::peer::Peer::open(&link).await?;
    for (params, code) in [
        (
            json!({"targetId":"My Build", "dirPath":"~"}),
            "ssh_connection_unavailable",
        ),
        (
            json!({"targetId":"Other", "dirPath":"~"}),
            "permission_denied",
        ),
        (
            json!({"targetId":"My Build", "dirPath":""}),
            "invalid_params",
        ),
        (
            json!({"targetId":"My Build", "dirPath":"~", "followSymlinks":true}),
            "invalid_params",
        ),
    ] {
        assert_eq!(
            peer.call("ssh.browseDir", params).await?["error"]["code"],
            code
        );
    }
    assert_eq!(
        peer.call(
            "preflight.detectRemoteAgents",
            json!({"connectionId":"My Build"})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(
            "ssh.connect",
            json!({"targetId":"My Build","host":"unexpected"})
        )
        .await?["error"]["code"],
        "invalid_params"
    );
    let phone_offer =
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?;
    let mut phone = super::peer::Peer::authenticate(phone_offer, false).await?;
    assert_eq!(
        phone
            .call("ssh.connect", json!({"targetId":"My Build"}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        phone
            .call(
                "ssh.browseDir",
                json!({"targetId":"My Build","dirPath":"~"})
            )
            .await?["error"]["code"],
        "permission_denied"
    );
    assert!(!marker.exists());
    let err = read(connect()).await?;
    assert_eq!(err["error"]["code"], "ssh_connection_unavailable");
    assert!(
        !err.to_string().contains("test.example") && !err.to_string().contains("private-debug")
    );
    assert_eq!(read(state()).await?["result"]["state"]["status"], "error");
    assert_eq!(fs::read_to_string(&marker)?, "attempted\n");
    let local_signal = "#!/bin/sh\nfor last do :; done\n[ \"$last\" = -V ] && exit 0\necho retried >> \"$ATTEMPTS\"\necho 'debug1: sshconnect2.c:authmethod_get():92 (pid=12): No more authentication methods to try.' >&2\n";
    for (exit, code, status) in [
        (1, "ssh_connection_unavailable", "error"),
        (255, "ssh_authentication_failed", "auth-failed"),
    ] {
        fs::write(&ssh, format!("{local_signal}exit {exit}\n"))?;
        assert_eq!(read(connect()).await?["error"]["code"], code);
        assert_eq!(read(state()).await?["result"]["state"]["status"], status);
        let targets = read(RuntimeRequest::SshTargetSummaries).await?;
        let row = targets["result"]["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == "My Build")
            .unwrap();
        assert_eq!(row["connectionStatus"], status);
    }
    store.remove_environment("My Build")?;
    store.add_environment("My Build", saved)?;
    for req in [state(), connect()] {
        assert_eq!(read(req).await?["error"]["code"], "permission_denied");
    }
    assert_eq!(
        fs::read_to_string(&marker)?,
        "attempted\nretried\nretried\n"
    );
    Ok(())
}

#[tokio::test]
async fn paired_memory_requires_its_own_runtime_grant_and_returns_only_aggregate_measurements()
-> Result<()> {
    let profile = tempdir()?;
    let home = profile.path();
    let public = home.join("default.link");
    let _default = start(home, "127.0.0.1:0", &public, None, false, &[])?;
    assert_eq!(
        inspect(Offer::read_file(&public)?, RuntimeRequest::HostMemory).await?["error"]["code"],
        "permission_denied"
    );
    let link = home.join("memory.link");
    let mobile = home.join("memory-mobile.link");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--share-runtime-memory");
    let _host = start_command(command, home, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let reply = inspect(Offer::read_file(&link)?, RuntimeRequest::HostMemory).await?;
    assert_eq!(reply["result"]["rucaScope"], "host-process", "{reply}");
    assert!(
        reply["result"]["host"]["totalMemory"]
            .as_u64()
            .is_some_and(|n| n > 0)
    );
    assert!(reply["result"]["worktrees"].as_array().unwrap().is_empty());
    let offer = ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?;
    let mut phone = super::peer::Peer::authenticate(offer, false).await?;
    assert_eq!(
        phone.call("diagnostics.memory", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn a_granted_ssh_label_preserves_address_connection_id_and_removal_label() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path();
    let store = Store::new(home.to_owned());
    let credential = home.join("offline.link");
    fs::write(&credential, "offline")?;
    let address = "ssh://alice@[::1]:2223";
    let saved = Environment {
        host_key: "key".into(),
        pairing_file: credential,
        ssh: Some(address.into()),
    };
    for name in ["build", "keep"] {
        store.add_environment(name, saved.clone())?;
    }
    let link = home.join("hub.link");
    let mobile = home.join("mobile.link");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.args(["--allow-label-ssh-target", "build", "--share-host-targets"]);
    let _host = start_command(cmd, home, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut peer = super::peer::Peer::open(&link).await?;
    let phone = ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?;
    let mut phone = super::peer::Peer::authenticate(phone, false).await?;
    let fields = ruca_remote::ssh::editable_fields(address, "서울 빌드").unwrap();
    let request = json!({"targetId":"build","target":fields});
    assert_eq!(
        phone.call("ssh.updateTarget", request.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(
            "ssh.updateTarget",
            json!({"targetId":"keep","target":fields})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    for (key, value) in [
        ("host", json!("other")),
        ("username", json!("other")),
        ("port", json!(22)),
        ("allowRemoteCliControl", json!(true)),
        ("identityFile", json!("file")),
        ("label", json!(" bad")),
    ] {
        let mut invalid = request.clone();
        invalid["target"][key] = value;
        assert_eq!(
            peer.call("ssh.updateTarget", invalid).await?["error"]["code"],
            "invalid_params"
        );
    }
    let before = store.pinned_ssh_environments()?;
    for _ in 0..2 {
        let reply = inspect(
            Offer::read_file(&link)?,
            RuntimeRequest::SshUpdateLabel {
                target: "build".into(),
                address: address.into(),
                label: "서울 빌드".into(),
            },
        )
        .await?;
        assert_eq!(reply["result"]["target"]["id"], "build", "{reply}");
        assert_eq!(reply["result"]["target"]["label"], "서울 빌드");
        assert_eq!(reply["result"]["target"]["port"], 2223);
    }
    assert_eq!(store.pinned_ssh_environments()?, before);
    for method in [
        "ssh.listEditableTargets",
        "ssh.listTargetSummaries",
        "ssh.listTargets",
    ] {
        let response = peer.call(method, json!({})).await?;
        assert_eq!(response["result"]["targets"][0]["label"], "서울 빌드");
    }
    store.remove_environment("build")?;
    assert_eq!(store.removed_ssh_labels()?["build"], "서울 빌드");
    store.add_environment("build", saved)?;
    assert_eq!(store.ssh_targets()?["build"].0, "build");
    assert_eq!(
        peer.call("ssh.updateTarget", request).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn login_shell_refresh_reuses_the_selected_path_and_keeps_old_clients_compatible()
-> Result<()> {
    use super::peer::Peer;
    use std::os::unix::fs::PermissionsExt;
    let data = tempdir()?;
    let home = data.path();
    let seed = home.join("seed");
    let login = home.join("login");
    for d in [&seed, &login] {
        fs::create_dir(d)?;
    }
    let runnable = |path: &Path, script: &str| -> Result<()> {
        fs::write(path, script)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        Ok(())
    };
    let shell = home.join("bash");
    let mode = home.join("mode");
    runnable(
        &shell,
        r#"#!/bin/sh
test "$RUCA_SHELL_PATH_PROBE" = "1" && test "$1" = "-lic" || exit 2
if test -f "$MODE"; then exit 3; fi
printf 'banner\n\000RUCA_PATH\000%s:%s:relative:%s\000' "$LOGIN" "$LOGIN" "$PATH"
"#,
    )?;
    for (dir, name) in [(&seed, "codex"), (&login, "cbc")] {
        runnable(&dir.join(name), "#!/bin/sh\nexit 33\n")?;
    }
    let link = home.join("link");
    let mobile = home.join("phone");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--share-host-diagnostics")
        .arg("--agent-login-shell")
        .arg(&shell)
        .env("PATH", &seed)
        .env("HOME", home)
        .env("LOGIN", &login)
        .env("MODE", &mode);
    let _host = start_command(cmd, home, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut peer = Peer::open(&link).await?;
    let report = json!({"includePathReport":true,"userInitiated":true});
    let refresh = "preflight.refreshAgents";
    let current = "preflight.installedAgents";
    assert_eq!(
        peer.call(current, json!({})).await?["result"]["agents"],
        json!(["codex"])
    );
    let first = peer.call(refresh, report.clone()).await?;
    assert_eq!(
        first["result"],
        json!({"agents":["codebuddy","codex"],"addedPathSegments":[login],"shellHydrationOk":true,"pathSource":"shell_hydrate","pathFailureReason":"none"})
    );
    assert_eq!(
        peer.call(current, json!({})).await?["result"]["agents"],
        first["result"]["agents"]
    );
    assert_eq!(
        peer.call(refresh, json!({"userInitiated":true})).await?["result"],
        first["result"]["agents"]
    );
    assert_eq!(
        peer.call(refresh, report.clone()).await?["result"]["addedPathSegments"],
        json!([])
    );
    assert_eq!(
        peer.call(
            refresh,
            json!({"repoId":"missing","includePathReport":true})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(refresh, json!({"shell":"/bin/sh"})).await?["error"]["code"],
        "invalid_params"
    );
    fs::write(mode, b"fail")?;
    let failed = peer.call(refresh, report.clone()).await?;
    assert_eq!(failed["result"]["pathFailureReason"], "spawn_error");
    assert_eq!(failed["result"]["agents"], json!(["codex"]));
    fs::rename(&shell, home.join("old-shell"))?;
    runnable(&shell, "#!/bin/sh\nexit 0\n")?;
    assert_eq!(
        peer.call(refresh, report.clone()).await?["result"]["pathFailureReason"],
        "spawn_error"
    );
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call(refresh, report.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let other = home.join("no-shell");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--share-host-diagnostics").env("PATH", &seed);
    let _off = start_command(cmd, home, "127.0.0.1:0", &other, None, &[])?;
    assert_eq!(
        Peer::open(&other).await?.call(refresh, report).await?["result"]["pathFailureReason"],
        "no_shell"
    );
    Ok(())
}

#[tokio::test]
async fn activity_stats_share_only_the_summary_on_an_enabled_runtime() -> Result<()> {
    use super::peer::Peer;
    let tmp = tempdir()?;
    let store = Store::new(tmp.path().to_owned());
    let link = tmp.path().join("stats.link");
    let disabled_home = tempdir()?;
    let plain = disabled_home.path().join("plain.link");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--share-activity-stats");
    let _host = start_command(cmd, tmp.path(), "127.0.0.1:0", &link, None, &[])?;
    let _other = start_command(
        Command::new(env!("CARGO_BIN_EXE_ruca-host")),
        disabled_home.path(),
        "127.0.0.1:0",
        &plain,
        None,
        &[],
    )?;
    let mut allowed = Peer::open(&link).await?;
    let mut denied = Peer::open(&plain).await?;
    assert_eq!(
        denied.call("stats.summary", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    let init = allowed.call("stats.summary", json!({})).await?;
    assert_eq!(
        init["result"],
        json!({"totalAgentsSpawned":0,"totalPRsCreated":0,"totalAgentTimeMs":0,"firstEventAt":null})
    );
    store.record_created_review("https://example.invalid/private/repo/pull/9")?;
    let v = allowed.call("stats.summary", json!({})).await?;
    assert_eq!(v["result"]["totalPRsCreated"], 1);
    assert!(!v.to_string().contains("private"));
    assert_eq!(
        allowed.call("stats.summary", json!({"extra":true})).await?["error"]["code"],
        "invalid_params"
    );
    Ok(())
}
