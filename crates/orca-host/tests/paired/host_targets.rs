use super::*;
use orca_remote::RuntimeRequest;
use orca_workspace::Environment;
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
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--share-host-diagnostics").env("PATH", &tools);
    let runtime = root.join("allowed.link");
    let _host = start_command(command, root, "127.0.0.1:0", &runtime, None, &[])?;
    let read = |req| inspect(Offer::read_file(&runtime).unwrap(), req);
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
