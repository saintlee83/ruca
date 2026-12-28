use super::{peer::Peer, *};
use ruca_transport::offer::ParsedOffer;
use serde_json::json;
use std::{net::TcpListener, path::PathBuf};

/// The parent treats the file's existence as a ready signal. Publish it
/// only once both port numbers have been written, including on Windows.
pub(super) fn publish_ports(ready: &Path, sockets: &[TcpListener; 2]) -> Result<()> {
    let ports = [
        sockets[0].local_addr()?.port(),
        sockets[1].local_addr()?.port(),
    ];
    let pending = ready.with_extension("pending");
    fs::write(&pending, serde_json::to_vec(&ports)?)?;
    fs::rename(pending, ready)?;
    Ok(())
}

#[test]
fn workspace_ports_listener_fixture() {
    let Some(file) = std::env::var_os("RUCA_TEST_PORT_PUBLICATION") else {
        return;
    };
    let sockets = [
        TcpListener::bind(("127.0.0.1", 0)).unwrap(),
        TcpListener::bind(("::1", 0)).unwrap(),
    ];
    publish_ports(Path::new(&file), &sockets).unwrap();
    std::thread::sleep(Duration::from_secs(45));
}
fn listen(cwd: &Path, home: &Path) -> Result<(Host, Vec<u16>)> {
    let ready: PathBuf = home.join(uuid::Uuid::new_v4().to_string());
    let mut cmd = Command::new(std::env::current_exe()?);
    let mut child = Host(
        cmd.args(["--exact", "ports::workspace_ports_listener_fixture"])
            .env("RUCA_TEST_PORT_PUBLICATION", &ready)
            .current_dir(cwd)
            .stdout(Stdio::null())
            .spawn()?,
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    while !ready.is_file() {
        anyhow::ensure!(child.0.try_wait()?.is_none() && Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let ports = serde_json::from_slice(&fs::read(ready)?)?;
    Ok((child, ports))
}

#[tokio::test]
async fn workspace_ports_grant_filters_projects_and_registration_generations() -> Result<()> {
    #[cfg(unix)]
    if Command::new("lsof").arg("-v").output().is_err() {
        return Ok(());
    }
    let area = tempdir()?;
    // The listener's observed cwd must use the same long path as the
    // registered checkout, even when Windows gives TEMP an 8.3 alias.
    let base = ruca_workspace::canonical_path(area.path())?;
    let root = base.join("선택");
    let nested = root.join("nested");
    let private = base.join("foreign");
    let home = base.join("profile");
    for dir in [&home, &root.join("src"), &nested, &private] {
        fs::create_dir_all(dir)?;
    }
    let store = Store::new(home.clone());
    for path in [&root, &nested, &private] {
        store.add_as(path, ProjectKind::Folder)?;
    }
    let link = home.join("runtime");
    let phone = home.join("phone");
    let host_params = json!({"worktree":root});
    let method = "workspacePorts.scanHost";
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&phone),
        false,
        &[("--share-ports", &root)],
    )?;
    let mut client = Peer::open(&link).await?;
    let mut mobile = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(&phone)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        mobile.call(method, host_params.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        mobile.call("workspacePorts.scan", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    let empty = client.call(method, host_params.clone()).await?;
    assert_eq!(empty["result"]["ports"], json!([]), "{empty}");
    assert!(empty["result"].get("unavailableReason").is_none());
    let (listener, ports) = listen(&root.join("src"), &home)?;
    let (_nested, _) = listen(&nested, &home)?;
    let (_private, _) = listen(&private, &home)?;
    let rows = client.call(method, host_params.clone()).await?;
    let result = &rows["result"];
    assert_eq!(result["executionHostId"], "local", "{rows}");
    assert!(result["scannedAt"].as_u64().unwrap() > 0);
    let found = result["ports"].as_array().unwrap();
    assert_eq!(found.len(), 2, "{rows}");
    let names = found
        .iter()
        .map(|row| row["connectHost"].as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(names, ["127.0.0.1", "::1"].into_iter().collect());
    for row in found {
        assert_eq!(row["kind"], "workspace");
        assert_eq!(row["pid"], listener.0.id());
        assert!(ports.contains(&(row["port"].as_u64().unwrap() as u16)));
        assert_eq!(
            row["owner"]["path"],
            json!(ruca_workspace::canonical_path(&root)?)
        );
        assert_eq!(row["owner"]["confidence"], "cwd");
        assert!(row.get("cwd").is_none() && row.get("commandLine").is_none());
    }
    let repo = &found[0]["owner"]["repoId"];
    for p in [json!({"repoId":repo}), json!({})] {
        let v = client.call("workspacePorts.scan", p).await?;
        assert!(v["result"].get("executionHostId").is_none());
        assert_eq!(v["result"]["ports"], result["ports"]);
    }
    for (m, p) in [
        (method, json!({"worktree":private})),
        (method, json!({"worktree":nested})),
        ("workspacePorts.scan", json!({"repoId":"unregistered"})),
    ] {
        assert_eq!(
            client.call(m, p).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        client
            .call(method, json!({"worktree":root,"pid":1}))
            .await?["error"]["code"],
        "invalid_params"
    );
    drop(listener);
    assert_eq!(
        client.call(method, host_params.clone()).await?["result"]["ports"],
        json!([])
    );
    store.remove(&root)?;
    store.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        client.call(method, host_params).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[tokio::test]
async fn stop_grants_bind_a_live_process_port_and_checkout() -> Result<()> {
    #[cfg(unix)]
    if Command::new("lsof").arg("-v").output().is_err() {
        return Ok(());
    }
    let area = tempdir()?;
    let base = ruca_workspace::canonical_path(area.path())?;
    let root = base.join("checkout");
    let home = base.join("profile");
    fs::create_dir(&root)?;
    fs::create_dir(&home)?;
    let store = Store::new(home.clone());
    store.add_as(&root, ProjectKind::Folder)?;
    let (mut first, ports) = listen(&root, &home)?;
    let (mut second, more) = listen(&root, &home)?;
    let (mut unshared, private) = listen(&root, &home)?;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    for (pid, port) in [(first.0.id(), ports[0]), (second.0.id(), more[0])] {
        cmd.arg("--stop-worktree-port")
            .arg(&root)
            .args([pid.to_string(), port.to_string()]);
    }
    let link = home.join("runtime");
    let phone = home.join("phone");
    let _host = start_command(
        cmd,
        &home,
        "127.0.0.1:0",
        &link,
        Some(&phone),
        &[("--share-ports", &root)],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut mobile = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(phone)?, "mobile")?,
        false,
    )
    .await?;
    let kill = "workspacePorts.kill";
    let on_host = "workspacePorts.killHost";
    let params = json!({"pid":first.0.id(),"port":ports[0]});
    assert_eq!(
        mobile.call(kill, params.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let mut wrong_repo = params.clone();
    wrong_repo["repoId"] = "another-project".into();
    assert_eq!(
        peer.call(kill, wrong_repo).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(kill, json!({"pid":unshared.0.id(),"port":private[0]}))
            .await?["error"]["code"],
        "permission_denied"
    );
    let mut scoped = json!({"pid":first.0.id(),"port":ports[0],"worktree":root,"executionHostId":"another-host"});
    assert_eq!(
        peer.call(on_host, scoped.clone()).await?["result"]["ok"],
        false
    );
    assert!(first.0.try_wait()?.is_none());
    scoped["executionHostId"] = "local".into();
    assert_eq!(peer.call(on_host, scoped).await?["result"]["ok"], true);
    let until = Instant::now() + Duration::from_secs(4);
    while first.0.try_wait()?.is_none() {
        anyhow::ensure!(Instant::now() < until, "Approved listener survived");
        std::thread::sleep(Duration::from_millis(20));
    }
    store.remove(&root)?;
    store.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(kill, json!({"pid":second.0.id(),"port":more[0]}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert!(second.0.try_wait()?.is_none() && unshared.0.try_wait()?.is_none());
    Ok(())
}
