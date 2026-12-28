use super::{peer::Peer, *};
use ruca_transport::offer::ParsedOffer;
use serde_json::json;
use std::{os::unix::fs::PermissionsExt, path::PathBuf};

struct Tmux {
    program: PathBuf,
    socket: PathBuf,
}
impl Tmux {
    fn run(&self, args: &[&str]) -> Result<String> {
        let out = Command::new(&self.program)
            .env_remove("TMUX")
            .arg("-S")
            .arg(&self.socket)
            .args(args)
            .output()?;
        anyhow::ensure!(
            out.status.success(),
            "fixture tmux: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(String::from_utf8(out.stdout)?.trim().to_owned())
    }
    fn start(&self, dir: &Path) -> Result<String> {
        self.run(&[
            "-f",
            "/dev/null",
            "new-session",
            "-d",
            "-P",
            "-F",
            "#{pane_id}",
            "-s",
            "fixture",
            "-c",
            dir.to_str().unwrap(),
            "/bin/cat",
            "-u",
        ])
    }
}
impl Drop for Tmux {
    fn drop(&mut self) {
        let _ = self.run(&["kill-server"]);
    }
}

async fn compat(peer: &mut Peer, env: &Value, args: &[&str]) -> Result<Value> {
    peer.call("agentTeams.tmuxCompat",json!({"teamId":env["ORCA_AGENT_TEAMS_TEAM_ID"],"token":env["ORCA_AGENT_TEAMS_TOKEN"],"envPane":"%1","argv":args})).await
}

async fn wait_for_capture(peer: &mut Peer, env: &Value, text: &str) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        let capture = compat(peer, env, &["capture-pane", "-p", "-t", "%2"]).await?;
        let tmux = &capture["result"]["tmux"];
        anyhow::ensure!(tmux["ok"] == true, "team pane capture failed");
        if tmux["stdout"].as_str().is_some_and(|s| s.contains(text)) {
            return Ok(());
        }
        anyhow::ensure!(Instant::now() < until, "timed out waiting for pane output");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
#[ignore = "set RUCA_TEST_TEAM_TMUX to an installed tmux 3.3 or newer"]
async fn isolated_team_panes_authenticate_preserve_leader_and_reject_replaced_server() -> Result<()>
{
    let temp = tempfile::Builder::new()
        .prefix("team-")
        .tempdir_in("/tmp")?;
    let root = temp.path().canonicalize()?;
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
    let home = root.join("profile");
    let folder = root.join("checkout");
    for p in [&home, &folder] {
        fs::create_dir(p)?;
        fs::set_permissions(p, fs::Permissions::from_mode(0o700))?;
    }
    let store = Store::new(home.clone());
    store.add_as(&folder, ProjectKind::Folder)?;
    let tmux = Tmux {
        program: root.join("tmux"),
        socket: root.join("team.sock"),
    };
    fs::copy(
        std::env::var_os("RUCA_TEST_TEAM_TMUX").expect("set RUCA_TEST_TEAM_TMUX"),
        &tmux.program,
    )?;
    fs::set_permissions(&tmux.program, fs::Permissions::from_mode(0o700))?;
    let leader = tmux.start(&folder)?;
    let claude = root.join("claude");
    fs::write(
        &claude,
        "#!/bin/sh\n[ \"$#\" = 2 ] && [ \"$1\" = --teammate-mode ] && [ \"$2\" = auto ] || exit 22\nprintf 'approved-worker-arguments\\n'\nexec /bin/cat -u\n",
    )?;
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700))?;
    let host_cmd = |write| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        c.arg("--share-agent-team")
            .arg(&folder)
            .arg("--agent-team-socket")
            .arg(&tmux.socket)
            .arg("--agent-team-tmux")
            .arg(&tmux.program)
            .arg("--agent-team-leader")
            .arg(&leader);
        if write {
            c.arg("--allow-agent-team-panes")
                .arg("--agent-team-worker")
                .arg(&claude);
        }
        c
    };
    let runtime = home.join("runtime");
    let mobile = home.join("mobile");
    let readonly = home.join("readonly");
    let off = home.join("off");
    let _host = start_command(
        host_cmd(true),
        &home,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        &[],
    )?;
    let ro_host = start_command(host_cmd(false), &home, "127.0.0.1:0", &readonly, None, &[])?;
    let _off = start(&home, "127.0.0.1:0", &off, None, false, &[])?;
    let prepare = "agentTeams.prepareLaunch";
    let setup = json!({"paneKey":leader,"prepareAuth":true,"env":{"PRIVATE_INPUT":"do-not-echo"}});
    let mut peer = Peer::open(&runtime).await?;
    let mut limited = Peer::open(&readonly).await?;
    let mut mobile = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        Peer::open(&off).await?.call(prepare, setup.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        mobile.call(prepare, setup.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(prepare, json!({"paneKey":"%9999"})).await?["error"]["code"],
        "permission_denied"
    );
    let launch = peer.call(prepare, setup.clone()).await?;
    let env = &launch["result"]["launch"]["env"];
    assert_eq!(env["TMUX_PANE"], "%1");
    assert!(!launch.to_string().contains("do-not-echo"));
    let other = limited.call(prepare, setup.clone()).await?;
    let ro_env = &other["result"]["launch"]["env"];
    assert_eq!(
        compat(&mut peer, ro_env, &["list-panes"]).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        compat(&mut mobile, env, &["list-panes"]).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        compat(&mut limited, ro_env, &["split-window", "cat"]).await?["result"]["tmux"]["ok"],
        false
    );
    assert_eq!(
        compat(
            &mut peer,
            env,
            &["list-panes", "-F", "#{pane_id}:#{pane_active}"]
        )
        .await?["result"]["tmux"]["stdout"],
        "%1:1\n"
    );
    for args in [
        &["capture-pane", "-p", "-t", "%1"][..],
        &["kill-pane", "-t", "%1"],
        &["split-window", "/bin/sh"],
        &["select-pane", "-t", "%907"],
        &["run-shell", "false"],
    ] {
        assert_eq!(
            compat(&mut peer, env, args).await?["result"]["tmux"]["ok"],
            false,
            "{args:?}"
        );
    }
    let split = compat(
        &mut peer,
        env,
        &["split-window", "-dhP", "-F", "#{pane_id}", "cat"],
    )
    .await?;
    assert_eq!(split["result"]["tmux"]["stdout"], "%2\n", "{split}");
    for args in [
        &["send-keys", "-l", "-t", "%2", "team-π✓"][..],
        &["send-keys", "-t", "%2", "Enter"],
        &["select-pane", "-t", "%2"],
        &["select-layout", "tiled"],
    ] {
        let v = compat(&mut peer, env, args).await?;
        assert_eq!(v["result"]["tmux"]["ok"], true, "{args:?} {v}");
    }
    wait_for_capture(&mut peer, env, "team-π✓").await?;
    let respawn = compat(
        &mut peer,
        env,
        &["respawn-pane", "-k", "-t", "%2", "claude"],
    )
    .await?;
    assert_eq!(respawn["result"]["tmux"]["ok"], true, "{respawn}");
    wait_for_capture(&mut peer, env, "approved-worker-arguments").await?;
    assert_eq!(
        compat(&mut peer, env, &["send-keys", "-t", "%2", "unsafe"]).await?["result"]["tmux"]["ok"],
        false
    );
    assert_eq!(
        compat(&mut peer, env, &["kill-pane", "-t", "%2"]).await?["result"]["tmux"]["ok"],
        true
    );
    tmux.run(&["kill-server"])?;
    for _ in 0..50 {
        if !tmux.socket.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tmux.start(&folder)?;
    assert_eq!(
        compat(&mut peer, env, &["list-panes"]).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(prepare, setup).await?["error"]["code"],
        "permission_denied"
    );
    drop(ro_host);
    let fresh = home.join("fresh");
    let _fresh_host = start_command(host_cmd(false), &home, "127.0.0.1:0", &fresh, None, &[])?;
    let mut fresh = Peer::open(&fresh).await?;
    let ready = fresh.call(prepare, json!({"paneKey":leader})).await?;
    let fresh_env = &ready["result"]["launch"]["env"];
    assert_eq!(fresh_env["TMUX_PANE"], "%1");
    store.remove(&folder)?;
    store.add_as(&folder, ProjectKind::Folder)?;
    assert_eq!(
        compat(&mut fresh, fresh_env, &["list-panes"]).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
