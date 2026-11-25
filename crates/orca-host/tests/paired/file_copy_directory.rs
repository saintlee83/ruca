use super::{peer::Peer, *};
use orca_transport::offer::ParsedOffer;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

#[tokio::test]
async fn exact_directory_copy_preserves_the_tree_and_consumes_only_its_approved_destination()
-> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().canonicalize()?.join("profile");
    let root = tmp.path().canonicalize()?.join("workspace");
    fs::create_dir(&home)?;
    fs::set_permissions(&home, fs::Permissions::from_mode(0o700))?;
    for p in ["src/빈 폴더", "empty", "changed", "late/nested", "out"] {
        fs::create_dir_all(root.join(p))?;
    }
    fs::write(root.join("src/.fixture"), [255, 0, 1])?;
    fs::set_permissions(root.join("src/.fixture"), fs::Permissions::from_mode(0o751))?;
    fs::write(root.join("changed/leaf"), "original")?;
    let store = Store::new(home.clone());
    store.add_as(&root, ProjectKind::Folder)?;
    let link = home.join("runtime");
    let mobile = home.join("mobile");
    let off = home.join("off");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    for selected in ["src", "empty", "changed", "late"] {
        command
            .arg("--allow-copy-directory")
            .arg(&root)
            .arg(selected)
            .arg(format!("out/{selected}"));
    }
    let _host = start_command(command, &home, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let _off = start(
        &home,
        "127.0.0.1:0",
        &off,
        None,
        false,
        &[("--transfer-files", &root)],
    )?;
    let mut a = Peer::open(&link).await?;
    let mut b = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let method = "ruca.files.copyDirectory";
    let req = |s: &str| json!({"worktree":root,"sourceRelativePath":s,"destinationRelativePath":format!("out/{s}")});
    assert_eq!(
        phone.call(method, req("src")).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        Peer::open(&off).await?.call(method, req("src")).await?["error"]["code"],
        "permission_denied"
    );
    let mut other = req("src");
    other["destinationRelativePath"] = "elsewhere".into();
    assert_eq!(
        a.call(method, other).await?["error"]["code"],
        "permission_denied"
    );
    let (one, two) = tokio::join!(a.call(method, req("src")), b.call(method, req("src")));
    let replies = [one?, two?];
    assert_eq!(
        replies
            .iter()
            .filter(|r| r["result"] == json!({"ok":true}))
            .count(),
        1,
        "{replies:?}"
    );
    assert!(replies.iter().any(|r|r["error"]["code"]=="busy" || r["error"]["code"]=="copy_already_published"));
    assert!(root.join("out/src/빈 폴더").is_dir());
    assert_eq!(fs::read(root.join("out/src/.fixture"))?, [255, 0, 1]);
    assert_eq!(
        fs::metadata(root.join("out/src/.fixture"))?
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    fs::write(root.join("out/src/.fixture"), "local edit")?;
    assert_eq!(
        a.call(method, req("src")).await?["error"]["code"],
        "copy_already_published"
    );
    assert_eq!(fs::read(root.join("out/src/.fixture"))?, b"local edit");
    fs::write(root.join("out/empty"), "occupied")?;
    assert_eq!(
        a.call(method, req("empty")).await?["error"]["code"],
        "already_exists"
    );
    assert_eq!(fs::read(root.join("out/empty"))?, b"occupied");
    fs::remove_file(root.join("out/empty"))?;
    assert_eq!(
        a.call(method, req("empty")).await?["result"],
        json!({"ok":true})
    );
    assert_eq!(fs::read_dir(root.join("out/empty"))?.count(), 0);
    fs::write(root.join("changed/leaf"), "updated!")?;
    assert_eq!(
        a.call(method, req("changed")).await?["error"]["code"],
        "disk_conflict"
    );
    assert!(!root.join("out/changed").exists());
    store.add_as(&root.join("late/nested"), ProjectKind::Folder)?;
    assert_eq!(
        a.call(method, req("late")).await?["error"]["code"],
        "permission_denied"
    );
    assert!(!root.join("out/late").exists());
    store.remove(&root)?;
    store.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        a.call(method, req("empty")).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
