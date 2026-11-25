use super::{peer::Peer, *};
use cap_fs_ext::MetadataExt;
use cap_std::fs::Dir;
use ruca_transport::offer::ParsedOffer;
use serde_json::json;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

fn directory_id(path: &Path) -> std::io::Result<(u64, u64)> {
    let metadata = Dir::open_ambient_dir(path, cap_std::ambient_authority())?.dir_metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}

#[tokio::test]
async fn original_directory_rename_consumes_the_exact_approval_and_preserves_conflicts()
-> Result<()> {
    let tmp = tempdir()?;
    let base = tmp.path().canonicalize()?;
    let home = base.join("profile");
    let root = base.join("worktree");
    fs::create_dir(&home)?;
    #[cfg(unix)]
    fs::set_permissions(&home, fs::Permissions::from_mode(0o700))?;
    for p in ["source/한글", "changed", "empty", "revoked", "out"] {
        fs::create_dir_all(root.join(p))?;
    }
    fs::write(root.join("source/한글/bytes"), [255, 0, 127])?;
    fs::write(root.join("changed/file"), "before")?;
    let original = directory_id(&root.join("source"))?;
    let store = Store::new(home.clone());
    store.add_as(&root, ProjectKind::Folder)?;
    let (link, mobile, broad) = (
        home.join("runtime"),
        home.join("mobile"),
        home.join("broad"),
    );
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    for name in ["source", "changed", "empty", "revoked"] {
        cmd.arg("--allow-rename-directory")
            .arg(&root)
            .arg(name)
            .arg(format!("out/{name}"));
    }
    let _host = start_command(cmd, &home, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let _ordinary = start(
        &home,
        "127.0.0.1:0",
        &broad,
        None,
        false,
        &[("--transfer-files", &root)],
    )?;
    let (mut a, mut b) = (Peer::open(&link).await?, Peer::open(&link).await?);
    let mut phone = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let raw = "files.rename";
    let typed = "ruca.files.renameDirectory";
    let req = |name: &str| json!({"worktree":root,"oldRelativePath":name,"newRelativePath":format!("out/{name}")});
    assert_eq!(
        phone.call(raw, req("source")).await?["error"]["code"],
        "permission_denied"
    );
    let mut other = Peer::open(&broad).await?;
    assert!(other.call(raw, req("source")).await?.get("error").is_some());
    assert_eq!(
        other.call(typed, req("source")).await?["error"]["code"],
        "permission_denied"
    );
    let mut wrong = req("source");
    wrong["newRelativePath"] = "out/different".into();
    assert_eq!(
        a.call(raw, wrong).await?["error"]["code"],
        "permission_denied"
    );
    let mut foreign = req("source");
    foreign["expectedSshTargetId"] = "elsewhere".into();
    assert!(a.call(raw, foreign).await?.get("error").is_some());
    fs::write(root.join("changed/file"), "after!")?;
    assert_eq!(
        a.call(raw, req("changed")).await?["error"]["code"],
        "disk_conflict"
    );
    assert!(root.join("changed").is_dir() && !root.join("out/changed").exists());
    fs::write(root.join("out/empty"), "keep")?;
    assert_eq!(
        a.call(raw, req("empty")).await?["error"]["code"],
        "already_exists"
    );
    assert_eq!(fs::read(root.join("out/empty"))?, b"keep");
    fs::remove_file(root.join("out/empty"))?;
    let mut expected = req("empty");
    expected["expectedExecutionHostId"] = "local".into();
    assert_eq!(a.call(raw, expected).await?["result"], json!({"ok":true}));
    assert!(root.join("out/empty").is_dir() && !root.join("empty").exists());
    let (first, second) = tokio::join!(a.call(raw, req("source")), b.call(typed, req("source")));
    let replies = [first?, second?];
    assert_eq!(
        replies
            .iter()
            .filter(|r| r["result"] == json!({"ok":true}))
            .count(),
        1,
        "{replies:?}"
    );
    assert!(replies.iter().any(|r|r["error"]["code"]=="busy" || r["error"]["code"]=="rename_already_applied"));
    assert_eq!(directory_id(&root.join("out/source"))?, original);
    assert_eq!(fs::read(root.join("out/source/한글/bytes"))?, [255, 0, 127]);
    fs::write(root.join("source"), "replacement")?;
    fs::write(root.join("out/source/한글/bytes"), "local edit")?;
    assert_eq!(
        a.call(raw, req("source")).await?["error"]["code"],
        "rename_already_applied"
    );
    assert_eq!(fs::read(root.join("source"))?, b"replacement");
    assert_eq!(fs::read(root.join("out/source/한글/bytes"))?, b"local edit");
    store.remove(&root)?;
    store.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        a.call(raw, req("revoked")).await?["error"]["code"],
        "permission_denied"
    );
    assert!(root.join("revoked").is_dir() && !root.join("out/revoked").exists());
    Ok(())
}
