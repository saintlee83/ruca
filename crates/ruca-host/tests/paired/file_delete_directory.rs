use super::{peer::Peer, *};
use ruca_transport::offer::ParsedOffer;
use serde_json::json;

#[tokio::test]
async fn directory_delete_requires_exact_recursive_authority_and_preserves_new_occupants()
-> Result<()> {
    let tmp = tempdir()?;
    let base = tmp.path().canonicalize()?;
    let home = base.join("profile");
    let root = base.join("work");
    fs::create_dir(&home)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&home, fs::Permissions::from_mode(0o700))?;
    }
    for path in [
        "tree/empty",
        "tree/하위",
        "changed",
        "empty",
        "revoke",
        "other",
    ] {
        fs::create_dir_all(root.join(path))?;
    }
    fs::write(root.join("tree/하위/test"), [0, 254])?;
    fs::write(root.join("changed/file"), "initial")?;
    fs::write(root.join("other/file"), "preserve")?;
    let store = Store::new(home.clone());
    store.add_as(&root, ProjectKind::Folder)?;
    let (link, mobile, broad) = (
        home.join("runtime"),
        home.join("mobile"),
        home.join("broad"),
    );
    let mut host = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    for path in ["tree", "changed", "empty", "revoke"] {
        host.arg("--allow-delete-directory").arg(&root).arg(path);
    }
    let _host = start_command(host, &home, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let _off = start(
        &home,
        "127.0.0.1:0",
        &broad,
        None,
        false,
        &[("--edit-files", &root)],
    )?;
    let (mut a, mut b) = (Peer::open(&link).await?, Peer::open(&link).await?);
    let mut phone = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let raw = "files.delete";
    let typed = "ruca.files.deleteDirectory";
    let req = |path: &str| json!({"worktree":root,"relativePath":path,"recursive":true});
    assert_eq!(
        phone.call(raw, req("tree")).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        Peer::open(&broad).await?.call(typed, req("tree")).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call(typed, req("other")).await?["error"]["code"],
        "permission_denied"
    );
    let mut bare = req("tree");
    bare.as_object_mut().unwrap().remove("recursive");
    assert!(a.call(raw, bare).await?.get("error").is_some());
    let mut foreign = req("tree");
    foreign["expectedSshTargetId"] = "other".into();
    assert!(a.call(raw, foreign).await?.get("error").is_some());
    assert!(root.join("tree/하위/test").is_file());
    fs::write(root.join("changed/file"), "updated")?;
    assert_eq!(
        a.call(raw, req("changed")).await?["error"]["code"],
        "disk_conflict"
    );
    let (one, two) = tokio::join!(a.call(raw, req("tree")), b.call(typed, req("tree")));
    let replies = [one?, two?];
    assert!(
        replies.iter().any(|r| r["result"] == json!({"ok":true})),
        "{replies:?}"
    );
    assert!(
        replies
            .iter()
            .all(|r| r["result"] == json!({"ok":true}) || r["error"]["code"] == "busy")
    );
    assert!(!root.join("tree").exists());
    assert_eq!(
        a.call(raw, req("tree")).await?["result"],
        json!({"ok":true})
    );
    fs::create_dir(root.join("tree"))?;
    fs::write(root.join("tree/local"), "replacement")?;
    assert_eq!(
        a.call(raw, req("tree")).await?["error"]["code"],
        "disk_conflict"
    );
    assert_eq!(fs::read(root.join("tree/local"))?, b"replacement");
    assert_eq!(
        a.call(typed, req("empty")).await?["result"],
        json!({"ok":true})
    );
    assert!(!root.join("empty").exists());
    assert_eq!(
        fs::read_dir(home.join("directory-delete-recovery"))?.count(),
        0
    );
    assert_eq!(fs::read(root.join("other/file"))?, b"preserve");
    store.remove(&root)?;
    store.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        a.call(raw, req("revoke")).await?["error"]["code"],
        "permission_denied"
    );
    assert!(root.join("revoke").is_dir());
    Ok(())
}
