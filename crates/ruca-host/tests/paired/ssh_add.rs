use super::*;
use ruca_remote::RuntimeRequest;
use serde_json::json;

#[tokio::test]
async fn paired_ssh_add_is_exact_idempotent_and_does_not_adopt_a_replacement() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("hub");
    let destination = tmp.path().join("destination");
    fs::create_dir(&home)?;
    fs::create_dir(&destination)?;
    let secret = destination.join("private-credential");
    let _destination = start(&destination, "127.0.0.1:0", &secret, None, false, &[])?;
    let address = "ssh://owner@[::1]:2222";
    let name = "새 대상";
    let store = Store::new(home.clone());
    let boot = |link: &Path, phone: &Path| -> Result<Host> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        cmd.args(["--allow-add-ssh-target", name, address])
            .arg(&secret);
        start_command(cmd, &home, "127.0.0.1:0", link, Some(phone), &[])
    };
    let link = home.join("runtime");
    let mobile = home.join("phone");
    let host = boot(&link, &mobile)?;
    let fields = ruca_remote::ssh::editable_fields(address, name).unwrap();
    let params = json!({"target":fields});
    let mut wire = peer::Peer::open(&link).await?;
    let disabled = home.join("ungranted");
    let _other = start(&home, "127.0.0.1:0", &disabled, None, false, &[])?;
    let request = || RuntimeRequest::SshAdd {
        target: name.into(),
        address: address.into(),
    };
    assert!(
        inspect(Offer::read_file(&disabled)?, request())
            .await
            .unwrap_err()
            .to_string()
            .contains("did not advertise")
    );
    let phone = ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?;
    let mut phone = peer::Peer::authenticate(phone, false).await?;
    assert_eq!(
        phone.call("ssh.addTarget", params.clone()).await?["error"]["code"],
        "permission_denied"
    );
    for (key, value) in [
        ("port", json!(22)),
        ("host", json!("other")),
        ("username", json!("another")),
        ("label", json!("another")),
        ("configHost", json!("not-approved")),
        ("proxyCommand", json!("anything")),
        ("identityFile", json!("other")),
        ("pairingFile", json!("elsewhere")),
        ("allowRemoteCliControl", json!(true)),
    ] {
        let mut other = params.clone();
        other["target"][key] = value;
        let answer = wire.call("ssh.addTarget", other).await?;
        assert_eq!(answer["error"]["code"], "permission_denied", "{answer}");
        assert!(!answer.to_string().contains("private-credential"));
    }
    let original = fs::read(&secret)?;
    let mut changed = original.clone();
    changed.push(b'\n');
    fs::write(&secret, changed)?;
    assert_eq!(
        wire.call("ssh.addTarget", params.clone()).await?["error"]["code"],
        "permission_denied"
    );
    fs::write(&secret, &original)?;
    assert!(store.environments()?.is_empty());
    let a = inspect(Offer::read_file(&link)?, request());
    let b = inspect(Offer::read_file(&link)?, request());
    let (a, b) = tokio::try_join!(a, b)?;
    assert_eq!(a["result"], b["result"]);
    let reply = &a["result"];
    assert_eq!(reply["target"]["id"], name, "{a}");
    assert_eq!(reply["target"]["connected"], false);
    assert_eq!(reply["repoReadoptions"], json!([]));
    assert_eq!(reply["target"]["source"], "manual");
    let saved = store.environments()?.remove(name).unwrap();
    assert_eq!(saved.host_key, Offer::read_file(&secret)?.pinned_host_key());
    assert!(
        !reply.to_string().contains(&saved.host_key)
            && !reply.to_string().contains("private-credential")
    );
    assert_eq!(
        wire.call("ssh.listEditableTargets", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        wire.call("ssh.connect", json!({"targetId":name})).await?["error"]["code"],
        "permission_denied"
    );
    let mut omitted = params.clone();
    omitted["target"]
        .as_object_mut()
        .unwrap()
        .remove("allowRemoteCliControl");
    assert_eq!(wire.call("ssh.addTarget", omitted).await?["result"], *reply);
    drop(host);
    drop(wire);
    let link = home.join("restart");
    let _host = boot(&link, &home.join("restart.mobile"))?;
    let mut wire = peer::Peer::open(&link).await?;
    assert_eq!(
        wire.call("ssh.addTarget", params.clone()).await?["result"],
        *reply
    );
    store.set_ssh_label(
        name,
        "private replacement label",
        &store.pin_ssh_environment(name)?,
    )?;
    let denied = wire.call("ssh.addTarget", params.clone()).await?;
    assert_eq!(denied["error"]["code"], "permission_denied");
    assert!(!denied.to_string().contains("replacement label"));
    store.remove_environment(name)?;
    assert_eq!(
        wire.call("ssh.addTarget", params.clone()).await?["error"]["code"],
        "permission_denied"
    );
    store.add_environment(name, saved.clone())?;
    assert_eq!(
        wire.call("ssh.addTarget", params).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(store.environments()?[name], saved);
    Ok(())
}

#[test]
fn approved_ssh_add_refuses_unpinned_credentials_and_readable_shares() -> Result<()> {
    let tmp = tempdir()?;
    let root = tmp.path();
    let hub = root.join("hub");
    let repo = root.join("repo");
    let dest = root.join("destination");
    for path in [&hub, &repo, &dest] {
        fs::create_dir(path)?;
    }
    Store::new(hub.clone()).add_as(&repo, ProjectKind::Folder)?;
    let runtime = repo.join("destination");
    let phone = dest.join("mobile");
    let _dst = start(&dest, "127.0.0.1:0", &runtime, Some(&phone), false, &[])?;
    let run = |address: &str, credential: &Path, readable: bool| -> Result<bool> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        cmd.env("RUCA_HOME", &hub)
            .args(["--allow-add-ssh-target", "candidate", address])
            .arg(credential)
            .arg("--pairing-file")
            .arg(hub.join("new-link"));
        if readable {
            cmd.arg("--share-files").arg(&repo);
        }
        let mut child = Host(cmd.stdout(Stdio::null()).stderr(Stdio::null()).spawn()?);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = child.0.try_wait()? {
                return Ok(!status.success());
            }
            if hub.join("new-link").exists() || Instant::now() > deadline {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    assert!(run("approved", &runtime, true)?);
    assert!(run("approved", &phone, false)?);
    assert!(run("login with spaces", &runtime, false)?);
    let hard = dest.join("hard.link");
    fs::hard_link(&runtime, &hard)?;
    assert!(run("approved", &hard, false)?);
    assert!(Store::new(hub).environments()?.is_empty());
    Ok(())
}
