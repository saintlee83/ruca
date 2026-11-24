use super::{peer::Peer, *};
use orca_transport::{catalog::disk_signature, offer::ParsedOffer};
use serde_json::json;

#[tokio::test]
async fn guarded_restore_publishes_only_a_missing_selected_file() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tempdir()?;
    let store = Store::new(profile.path().into());
    let root = tmp.path().join("chosen");
    let other = tmp.path().join("other");
    for p in [&root, &other] {
        fs::create_dir(p)?;
        store.add_as(p, ProjectKind::Folder)?;
    }
    let link = profile.path().join("runtime");
    let mobile = profile.path().join("mobile");
    let _host = start(
        profile.path(),
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--edit-files", &root),
            ("--create-files", &root),
            ("--edit-files", &other),
        ],
    )?;
    let mut a = Peer::open(&link).await?;
    let mut b = Peer::open(&link).await?;
    let save = "files.writeIfUnchanged";
    let read = "files.read";
    let req = |dir: &Path, path: &str, text: &str, allow: bool| json!({"worktree":dir,"relativePath":path,"content":text,"diskPrecondition":{"expectedSignature":disk_signature("previous"),"requireLosslessUtf8":true,"allowMissing":allow}});
    let restore = req(&root, "draft.md", "복원 🦀", true);
    assert_eq!(
        a.call(save, req(&root, "draft.md", "복원 🦀", false))
            .await?["result"],
        json!({"ok":false,"diskConflict":"missing"})
    );
    assert_eq!(
        a.call(save, req(&other, "draft.md", "x", true)).await?["error"]["code"],
        "permission_denied"
    );
    assert!(!other.join("draft.md").exists());
    let mut dev = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        dev.call(save, restore.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call(save, restore.clone()).await?["result"],
        json!({"ok":true})
    );
    assert_eq!(fs::read(root.join("draft.md"))?, "복원 🦀".as_bytes());
    assert_eq!(
        a.call(save, restore).await?["result"],
        json!({"ok":true,"unchanged":true})
    );
    assert_eq!(
        a.call(save, req(&root, "draft.md", "stale replacement", true))
            .await?["result"]["diskConflict"],
        "changed"
    );
    let (x, y) = tokio::try_join!(
        a.call(save, req(&root, "race.txt", "first", true)),
        b.call(save, req(&root, "race.txt", "second", true))
    )?;
    assert_eq!(
        [&x, &y]
            .iter()
            .filter(|r| r["result"]["ok"] == true)
            .count(),
        1
    );
    assert!(matches!(
        fs::read_to_string(root.join("race.txt"))?.as_str(),
        "first" | "second"
    ));
    assert_eq!(
        a.call(save, req(&root, "empty.txt", "", true)).await?["result"],
        json!({"ok":true})
    );
    assert_eq!(fs::metadata(root.join("empty.txt"))?.len(), 0);
    let secret = other.join("private");
    fs::write(&secret, "outside")?;
    fs::hard_link(&secret, root.join("alias.txt"))?;
    assert_eq!(
        a.call(read, json!({"worktree":root,"relativePath":"alias.txt"}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call(save, req(&root, "alias.txt", "x", true)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(fs::read(&secret)?, b"outside");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&other, root.join("link"))?;
        assert_eq!(
            a.call(save, req(&root, "link/escape.txt", "x", true))
                .await?["ok"],
            false
        );
        assert!(!other.join("escape.txt").exists());
    }
    let nested = root.join("nested");
    fs::create_dir(&nested)?;
    store.add_as(&nested, ProjectKind::Folder)?;
    assert_eq!(
        a.call(save, req(&root, "nested/denied.txt", "x", true))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert!(!nested.join("denied.txt").exists());
    store.remove(&root)?;
    store.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        a.call(save, req(&root, "old-grant.txt", "x", true)).await?["error"]["code"],
        "permission_denied"
    );
    assert!(!root.join("old-grant.txt").exists());
    Ok(())
}
