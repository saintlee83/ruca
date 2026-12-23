use super::{bots::result, peer::Peer, *};
use base64::engine::general_purpose::STANDARD;
use ring::signature::{Ed25519KeyPair, KeyPair};
use ruca_remote::{RuntimeRequest, managed::Command as Managed};
use ruca_update::{Release, describe, runtime::Runtime, sign};
use serde_json::json;

#[tokio::test]
async fn signed_runtime_offers_cannot_be_retargeted_or_activated_with_a_status_grant() -> Result<()>
{
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    fs::create_dir(&profile)?;
    let root = temp.path().join("private-runtime");
    let file = temp.path().join("manifest.json");
    let key = temp.path().join("publisher.pub");
    let mut bytes = [0; 32];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes).unwrap();
    let signer = Ed25519KeyPair::from_seed_unchecked(&bytes).unwrap();
    fs::write(&key, STANDARD.encode(signer.public_key().as_ref()))?;
    let platform = ruca_update::target();
    let arch = platform
        .replace("aarch64", "arm64")
        .replace("x86_64", "x64");
    let extension = if cfg!(windows) { "zip" } else { "tar.gz" };
    let archive = temp
        .path()
        .join(format!("ruca-backend-0.1.0-{arch}.{extension}"));
    fs::write(&archive, b"signed but not an executable backend")?;
    let manifest = sign(
        &Release {
            version: "0.1.0".parse()?,
            artifacts: std::collections::BTreeMap::from([(platform, describe(&archive)?)]),
        },
        &signer,
    )?;
    fs::write(&file, &manifest)?;
    let link = profile.join("link");
    let mobile = profile.join("mobile");
    let mut start = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    start
        .arg("--share-managed-runtime")
        .arg(&root)
        .arg("--offer-managed-release")
        .arg(&file)
        .arg(&key)
        .args(["--allow-managed-action", "install"]);
    let _host = start_command(start, &profile, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let status = "managedServer.status";
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call(status, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    let before = result(&mut peer, status, json!({})).await?;
    assert_eq!(before["installed"], false);
    let offer = inspect(
        Offer::read_file(&link)?,
        RuntimeRequest::Managed(Box::new(Managed::Check {})),
    )
    .await?["result"]
        .clone();
    assert_eq!(offer["release"]["version"], "0.1.0");
    assert!(
        !offer.to_string().contains("private-runtime")
            && !offer.to_string().contains("publisher.pub")
    );
    let ok = json!({"approval":offer["approval"]});
    let install = "managedRuntime.install";
    assert_eq!(
        peer.call(
            install,
            json!({"approval":offer["approval"],"path":"other"})
        )
        .await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        peer.call("managedServer.rollback", ok.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call("updater.download", json!({"approval":"old"}))
            .await?["ok"],
        false
    );
    let read = profile.join("read");
    let _read = super::start(
        &profile,
        "127.0.0.1:0",
        &read,
        None,
        false,
        &[("--share-managed-runtime", &root)],
    )?;
    let mut viewer = Peer::open(&read).await?;
    for method in [
        install,
        "managedServer.update",
        "managedServer.recover",
        "managedServer.rollback",
        "updater.download",
    ] {
        assert_eq!(
            viewer.call(method, ok.clone()).await?["error"]["code"],
            "permission_denied"
        );
    }
    let lock = Runtime::try_open(&root)?;
    assert_eq!(
        peer.call(status, json!({})).await?["error"]["code"],
        "runtime_busy"
    );
    drop(lock);
    fs::write(&file, b"wrong manifest")?;
    // A program that another test is just starting still holds a copy of the lock.
    let mut code = Value::Null;
    for _ in 0..100 {
        code = peer.call("updater.check", json!({})).await?["error"]["code"].take();
        if code != "runtime_busy" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(code, "runtime_review_required");
    fs::write(&file, manifest)?;
    assert_eq!(
        result(&mut peer, "updater.download", ok.clone()).await?["staged"],
        true
    );
    assert_eq!(
        result(&mut peer, "updater.getStatus", json!({})).await?["staged"],
        true
    );
    assert_eq!(
        peer.call(install, ok).await?["error"]["code"],
        "runtime_review_required"
    );
    assert!(!root.join("runtime.json").exists());
    assert_eq!(
        result(&mut viewer, status, json!({})).await?["installed"],
        false
    );
    #[cfg(unix)]
    {
        fs::rename(&root, temp.path().join("original"))?;
        ruca_sessions::owner_directory(&root)?;
        assert_eq!(
            peer.call(status, json!({})).await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}
