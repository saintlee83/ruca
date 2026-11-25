use super::{peer::Peer, *};
use ruca_transport::{catalog::disk_signature, offer::ParsedOffer};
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

#[tokio::test]
async fn original_files_write_consumes_an_exact_read_on_the_same_connection() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tempdir()?;
    let store = Store::new(profile.path().into());
    let work = tmp.path().canonicalize()?.join("work");
    let other = tmp.path().canonicalize()?.join("other");
    for path in [&work, &other] {
        fs::create_dir(path)?;
        store.add_as(path, ProjectKind::Folder)?;
    }
    fs::write(work.join("doc"), "before")?;
    fs::write(other.join("doc"), "before")?;
    let link = profile.path().join("runtime");
    let _host = start(
        profile.path(),
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--edit-files", &work), ("--edit-files", &other)],
    )?;
    let mut a = Peer::open(&link).await?;
    let mut b = Peer::open(&link).await?;
    let target = |w: &Path, name: &str| json!({"worktree":w,"relativePath":name});
    let write = |w: &Path, text: &str| json!({"worktree":w,"relativePath":"doc","content":text});
    let missing = "disk_precondition_required";
    a.call("files.read", target(&work, "doc")).await?;
    assert_eq!(
        b.call("files.write", write(&work, "before")).await?["error"]["code"],
        missing
    );
    assert_eq!(
        a.call("files.write", write(&other, "new")).await?["error"]["code"],
        missing
    );
    assert_eq!(
        a.call("files.write", write(&work, "before")).await?["result"],
        json!({"ok":true,"unchanged":true})
    );
    assert_eq!(
        a.call("files.write", write(&work, "repeat")).await?["error"]["code"],
        missing
    );
    a.call("files.read", target(&work, "doc")).await?;
    fs::write(work.join("doc"), "external update")?;
    assert_eq!(
        a.call("files.write", write(&work, "stale draft")).await?["result"]["diskConflict"],
        "changed"
    );
    a.call("files.read", target(&work, "doc")).await?;
    fs::rename(work.join("doc"), work.join("moved"))?;
    fs::write(work.join("doc"), "external update")?;
    assert_eq!(
        a.call("files.write", write(&work, "another inode")).await?["result"]["diskConflict"],
        "changed"
    );
    assert_eq!(fs::read(work.join("doc"))?, b"external update");
    assert_eq!(fs::read(work.join("moved"))?, b"external update");
    #[cfg(unix)]
    {
        a.call("files.read", target(&work, "doc")).await?;
        assert_eq!(
            a.call("files.write", write(&work, "new text")).await?["result"],
            json!({"ok":true})
        );
        assert_eq!(fs::read(work.join("doc"))?, b"new text");
    }
    a.call("files.read", target(&work, "doc")).await?;
    drop(a);
    let mut fresh = Peer::open(&link).await?;
    assert_eq!(
        fresh
            .call("files.write", write(&work, "new connection"))
            .await?["error"]["code"],
        missing
    );
    b.call("files.read", target(&work, "doc")).await?;
    store.remove(&work)?;
    store.add_as(&work, ProjectKind::Folder)?;
    assert_eq!(
        b.call("files.write", write(&work, "revoked")).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
