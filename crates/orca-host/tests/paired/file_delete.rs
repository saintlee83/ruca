use super::{peer::Peer, *};
use orca_transport::offer::ParsedOffer;
use serde_json::json;
use std::os::unix::fs::{PermissionsExt, symlink};

#[tokio::test]
async fn exact_regular_delete_pins_bytes_identity_registration_and_one_shot_authority() -> Result<()>
{
    let t = tempdir()?;
    let path = t.path().canonicalize()?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    let profile = path.join("profile");
    let work = path.join("work");
    for d in [&work, &profile] {
        fs::create_dir(d)?;
        fs::set_permissions(d, fs::Permissions::from_mode(0o700))?;
    }
    let store = Store::new(profile.clone());
    store.add_as(&work, ProjectKind::Folder)?;
    let names = [
        "selected",
        "changed",
        "same",
        "symbol",
        "hard",
        "nested/inside",
        "registration",
        "external-removal",
    ];
    fs::create_dir(work.join("nested"))?;
    for name in names {
        fs::write(work.join(name), b"approved")?;
    }
    fs::write(work.join("other"), b"unshared")?;
    let rt = profile.join("runtime");
    let mobile = profile.join("mobile");
    let off = profile.join("off");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    for name in names {
        command.arg("--allow-delete-file").arg(&work).arg(name);
    }
    let _host = start_command(command, &profile, "127.0.0.1:0", &rt, Some(&mobile), &[])?;
    let _off = start(
        &profile,
        "127.0.0.1:0",
        &off,
        None,
        false,
        &[("--transfer-files", &work)],
    )?;
    let mut a = Peer::open(&rt).await?;
    let mut b = Peer::open(&rt).await?;
    let mut mobile = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let del = "files.delete";
    let req = |f: &str| json!({"worktree":work,"relativePath":f});
    assert_eq!(
        mobile.call(del, req("selected")).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        Peer::open(&off).await?.call(del, req("selected")).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call(del, req("other")).await?["error"]["code"],
        "permission_denied"
    );
    let mut stale = req("selected");
    stale["diskPrecondition"] = json!({"expectedSignature":"sha256:wrong"});
    assert_eq!(a.call(del, stale).await?["error"]["code"], "disk_conflict");
    let mut wrong = req("selected");
    wrong["expectedExecutionHostId"] = "elsewhere".into();
    assert_eq!(a.call(del, wrong).await?["error"]["code"], "invalid_params");
    let (one, two) = tokio::join!(a.call(del, req("selected")), b.call(del, req("selected")));
    for r in [one?, two?] {
        assert_eq!(r["result"], json!({"ok":true}), "{r}");
    }
    assert!(!work.join("selected").try_exists()?);
    fs::write(work.join("selected"), b"replacement after success")?;
    assert_eq!(
        a.call(del, req("selected")).await?["error"]["code"],
        "disk_conflict"
    );
    fs::write(work.join("changed"), b"different")?;
    fs::rename(work.join("same"), work.join("original"))?;
    fs::write(work.join("same"), b"approved")?;
    fs::remove_file(work.join("symbol"))?;
    symlink(work.join("other"), work.join("symbol"))?;
    fs::hard_link(work.join("hard"), work.join("hard-alias"))?;
    store.add_as(&work.join("nested"), ProjectKind::Folder)?;
    for name in ["changed", "same", "symbol", "hard", "nested/inside"] {
        assert_eq!(a.call(del, req(name)).await?["ok"], false, "{name}");
    }
    fs::remove_file(work.join("external-removal"))?;
    assert_eq!(
        a.call(del, req("external-removal")).await?["result"],
        json!({"ok":true})
    );
    fs::write(work.join("external-removal"), b"recreated")?;
    assert_eq!(a.call(del, req("external-removal")).await?["ok"], false);
    store.remove(&work)?;
    store.add_as(&work, ProjectKind::Folder)?;
    assert_eq!(
        a.call(del, req("registration")).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(fs::read(work.join("registration"))?, b"approved");
    assert_eq!(
        fs::read(work.join("selected"))?,
        b"replacement after success"
    );
    assert_eq!(fs::read(work.join("same"))?, b"approved");
    assert_eq!(fs::read(work.join("symbol"))?, b"unshared");
    assert_eq!(fs::read(work.join("hard-alias"))?, b"approved");
    assert_eq!(fs::read(work.join("nested/inside"))?, b"approved");
    Ok(())
}
