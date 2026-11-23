use anyhow::Result;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use orca_remote::{MobileProfile, Offer, Query, inspect};
use orca_workspace::{ProjectKind, Store};
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tempfile::tempdir;

struct Host(Child);
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn start(
    home: &Path,
    addr: &str,
    runtime: &Path,
    mobile: Option<&Path>,
    share: bool,
) -> Result<Host> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_orca-host"));
    command
        .env("ORCA_RUST_HOME", home)
        .args(["--listen", addr, "--identity-file"])
        .arg(home.join("host.db"))
        .arg("--pairing-file")
        .arg(runtime);
    if share {
        command.arg("--share-activity");
    }
    if let Some(mobile) = mobile {
        command.arg("--mobile-pairing-file").arg(mobile);
    }
    let mut host = Host(command.stdout(Stdio::null()).spawn()?);
    let until = Instant::now() + Duration::from_secs(10);
    while !(runtime.is_file() && mobile.is_none_or(Path::is_file)) {
        anyhow::ensure!(
            host.0.try_wait()?.is_none() && Instant::now() < until,
            "Host failed to publish links"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(host)
}

#[tokio::test]
async fn pair_read_restart_revoke() -> Result<()> {
    let temp = tempdir()?;
    let home = temp.path();
    let folder = tempdir()?;
    Store::new(home.to_owned()).add_as(folder.path(), ProjectKind::Folder)?;
    let runtime = home.join("runtime.link");
    let mobile = home.join("mobile.link");
    let host = start(home, "127.0.0.1:0", &runtime, Some(&mobile), false)?;
    let link = fs::read_to_string(&runtime)?;
    let wire: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(link.trim().strip_prefix("orca://pair?code=").unwrap())?,
    )?;
    let addr = wire["endpoint"]
        .as_str()
        .unwrap()
        .strip_prefix("ws://")
        .unwrap();
    let status = inspect(Offer::read(link.as_bytes())?, Query::Status).await?;
    assert_eq!(status["result"]["deviceScope"], "runtime");
    let projects = inspect(Offer::read(link.as_bytes())?, Query::Repositories).await?;
    assert_eq!(
        projects["result"]["repos"][0]["path"],
        orca_workspace::canonical_path(folder.path())?
            .to_str()
            .unwrap()
    );
    let invite = fs::read_to_string(mobile)?;
    let pending = MobileProfile::prepare(&invite)?;
    let paired = pending.finish().await?;
    let profile = serde_json::to_string(&paired)?;
    let mobile_status = paired.inspect(Query::Status).await?;
    assert_eq!(
        paired.inspect(Query::Activity).await?["error"]["code"],
        "permission_denied"
    );
    let id = mobile_status["result"]["pairedDeviceId"].as_str().unwrap();
    assert_eq!(mobile_status["result"]["deviceScope"], "mobile");
    assert!(MobileProfile::prepare(&invite)?.finish().await.is_err());
    let interrupted: MobileProfile = serde_json::from_str(&serde_json::to_string(&pending)?)?;
    let recovered = interrupted.finish().await?;
    assert_eq!(
        recovered.inspect(Query::Worktrees).await?["result"]["totalCount"],
        1
    );
    drop(host);

    let new_runtime = home.join("next.link");
    let _host = start(home, addr, &new_runtime, None, true)?;
    let chats = orca_sessions::Store::at(home)?.chats()?;
    chats.create(folder.path(), orca_sessions::chat::Provider::Codex)?;
    chats.create(home, orca_sessions::chat::Provider::Claude)?;
    let paired: MobileProfile = serde_json::from_str(&profile)?;
    let activity = paired.inspect(Query::Activity).await?;
    assert_eq!(activity["result"]["totalCount"], 1);
    let row = &activity["result"]["items"][0];
    assert_eq!(row["displayName"], "codex");
    assert!(row.get("title").is_none() && row.get("prompt").is_none());
    assert_eq!(
        paired.inspect(Query::Status).await?["result"]["runtimeId"],
        status["result"]["runtimeId"]
    );
    assert!(
        inspect(Offer::read(link.as_bytes())?, Query::Status)
            .await
            .is_err()
    );
    let revoked = Command::new(env!("CARGO_BIN_EXE_orca-host"))
        .arg("--identity-file")
        .arg(home.join("host.db"))
        .args(["revoke", id])
        .status()?;
    assert!(revoked.success());
    assert!(paired.inspect(Query::Status).await.is_err());
    Ok(())
}
