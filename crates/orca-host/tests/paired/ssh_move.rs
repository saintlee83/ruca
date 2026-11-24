use super::*;
use orca_remote::RuntimeRequest;
use orca_workspace::Environment;
use serde_json::json;

#[tokio::test]
async fn paired_ssh_address_move_preserves_credentials_and_fences_older_ssh_grants() -> Result<()> {
    let tmp = tempdir()?;
    let hub = tmp.path().join("hub");
    let dest = tmp.path().join("dest");
    fs::create_dir(&hub)?;
    fs::create_dir(&dest)?;
    let secret = dest.join("private-pairing");
    let _dst = start(&dest, "127.0.0.1:0", &secret, None, false, &[])?;
    let name = "box";
    let label = "Approved label";
    let from = "old-alias";
    let to = "ssh://next@127.0.0.1:2255";
    let store = Store::new(hub.clone());
    let old = Environment {
        pairing_file: orca_workspace::canonical_path(&secret)?,
        host_key: Offer::read_file(&secret)?.pinned_host_key(),
        ssh: Some(from.into()),
    };
    store.add_environment(name, old.clone())?;
    let epoch = store.pin_ssh_environment(name)?;
    store.set_ssh_label(name, label, &epoch)?;
    let start_move =
        |tag: &str, enabled: bool| -> Result<(Host, std::path::PathBuf, std::path::PathBuf)> {
            let link = hub.join(format!("{tag}.link"));
            let mobile = hub.join(format!("{tag}.mobile"));
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
            cmd.args(["--connect-ssh-target", name]);
            if enabled {
                cmd.args(["--allow-move-ssh-target", name, to]);
            } else {
                cmd.arg("--share-host-targets");
            }
            if tag == "restart" {
                cmd.args(["--allow-label-ssh-target", name]);
            }
            Ok((
                start_command(cmd, &hub, "127.0.0.1:0", &link, Some(&mobile), &[])?,
                link,
                mobile,
            ))
        };
    let (_prior, prior, _) = start_move("previous", false)?;
    let (_mover, link, phone) = start_move("move", true)?;
    let typed = || RuntimeRequest::SshUpdateAddress {
        target: name.into(),
        address: to.into(),
        label: label.into(),
    };
    assert!(
        inspect(Offer::read_file(&prior)?, typed())
            .await
            .unwrap_err()
            .to_string()
            .contains("did not advertise")
    );
    let mut wire = peer::Peer::open(&link).await?;
    let fields = orca_remote::ssh::editable_fields(to, label).unwrap();
    let raw = json!({"targetId":name,"target":fields});
    let phone = orca_transport::offer::ParsedOffer::read_for(fs::File::open(&phone)?, "mobile")?;
    let mut phone = peer::Peer::authenticate(phone, false).await?;
    assert_eq!(
        phone.call("ssh.updateTarget", raw.clone()).await?["error"]["code"],
        "permission_denied"
    );
    for (field, value) in [
        ("port", json!(22)),
        ("username", json!("other")),
        ("host", json!("other")),
        ("label", json!("new label")),
        ("identityFile", json!("/secret")),
        ("proxyCommand", json!("not allowed")),
        ("allowRemoteCliControl", json!(true)),
    ] {
        let mut bad = raw.clone();
        bad["target"][field] = value;
        assert_eq!(
            wire.call("ssh.updateTarget", bad).await?["error"]["code"],
            "permission_denied"
        );
    }
    let original = fs::read(&secret)?;
    let mut changed = original.clone();
    changed.push(b'\n');
    fs::write(&secret, changed)?;
    assert_eq!(
        wire.call("ssh.updateTarget", raw.clone()).await?["error"]["code"],
        "permission_denied"
    );
    fs::write(&secret, &original)?;
    assert_eq!(store.environments()?[name], old);
    let a = inspect(Offer::read_file(&link)?, typed());
    let b = inspect(Offer::read_file(&link)?, typed());
    let (a, b) = tokio::try_join!(a, b)?;
    assert_eq!(a["result"], b["result"]);
    let reply = &a["result"]["target"];
    assert_eq!(reply["id"], name, "{a}");
    assert_eq!(reply["label"], label);
    assert_eq!(reply["port"], 2255);
    assert_eq!(reply["username"], "next");
    assert_eq!(reply["connected"], false);
    assert!(
        !reply.to_string().contains("private-pairing")
            && !reply.to_string().contains(&old.host_key)
    );
    let saved = store.environments()?.remove(name).unwrap();
    assert_eq!(saved.pairing_file, old.pairing_file);
    assert_eq!(saved.host_key, old.host_key);
    assert_eq!(saved.ssh.as_deref(), Some(to));
    assert_ne!(store.pin_ssh_environment(name)?.0, epoch.0);
    assert!(store.set_ssh_label(name, "unexpected", &epoch).is_err());
    for old_host in [&prior, &link] {
        let denied = inspect(
            Offer::read_file(old_host)?,
            RuntimeRequest::SshState {
                target: name.into(),
            },
        )
        .await?;
        assert_eq!(denied["error"]["code"], "permission_denied");
    }
    let observed = inspect(Offer::read_file(&prior)?, RuntimeRequest::SshTargets).await?;
    assert_eq!(observed["result"]["targets"][0]["port"], 2255);
    assert_eq!(observed["result"]["targets"][0]["connected"], false);
    let (_new, restart, _) = start_move("restart", true)?;
    let fresh = inspect(Offer::read_file(&restart)?, typed()).await?;
    assert_eq!(fresh["result"], a["result"]);
    fs::write(&secret, fs::read(&restart)?)?;
    let refused = inspect(Offer::read_file(&restart)?, typed()).await?;
    assert_eq!(refused["error"]["code"], "permission_denied");
    fs::write(&secret, &original)?;
    for next_label in ["Separately approved label", label] {
        let edit = RuntimeRequest::SshUpdateLabel {
            target: name.into(),
            address: to.into(),
            label: next_label.into(),
        };
        let response = inspect(Offer::read_file(&restart)?, edit).await?;
        assert_eq!(
            response["result"]["target"]["label"], next_label,
            "{response}"
        );
    }

    store.remove_environment(name)?;
    store.add_environment(name, saved.clone())?;
    assert_eq!(
        wire.call("ssh.updateTarget", raw).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(store.environments()?[name], saved);
    Ok(())
}
