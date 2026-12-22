use super::{peer::Peer, *};
use serde_json::json;

async fn subscribe(p: &mut Peer, id: &str, root: &Path) -> Result<String> {
    p.send(
        id,
        "files.watch",
        json!({"worktree":root,"batchCadence":"interval"}),
    )
    .await?;
    let start = p.recv().await?;
    assert_eq!(start["id"], id);
    assert_eq!(start["result"]["type"], "starting");
    let key = start["result"]["subscriptionId"]
        .as_str()
        .unwrap()
        .to_owned();
    let ready = p.recv().await?;
    assert_eq!(ready["id"], id);
    assert_eq!(
        ready["result"],
        json!({"type":"ready","subscriptionId":key})
    );
    Ok(key)
}
async fn batch(p: &mut Peer, id: &str, root: &Path, path: &Path, kind: &str) -> Result<()> {
    let e = p.recv().await?;
    assert_eq!(e["id"], id);
    assert_eq!(
        e["result"],
        json!({"type":"changed","worktree":root,"events":[{"absolutePath":path,"kind":kind,"isDirectory":false}]})
    );
    Ok(())
}
#[tokio::test]
async fn file_watch_delivers_only_authorized_names_and_is_owned_by_the_connection() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("project");
    let visible = root.join("src");
    let nested = visible.join("other");
    fs::create_dir_all(&nested)?;
    let target = tmp.path().join("external");
    fs::create_dir_all(&target)?;
    let store = Store::new(home.clone());
    let root = store.add_as(&root, ProjectKind::Folder)?.path;
    store.add_as(&nested, ProjectKind::Folder)?;
    store.add_as(&target, ProjectKind::Folder)?;
    let visible = root.join("src");
    let link = home.join("runtime");
    let mobile = home.join("mobile");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--watch-files").arg(&root).arg("src");
    let host = start_command(command, &home, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call("files.watch", json!({"worktree":root})).await?["error"]["code"],
        "permission_denied"
    );
    let mut a = Peer::open(&link).await?;
    let mut b = Peer::open(&link).await?;
    assert_eq!(
        b.call("files.watch", json!({"worktree":target})).await?["error"]["code"],
        "permission_denied"
    );
    let key = subscribe(&mut a, "one", &root).await?;
    assert_eq!(
        b.call("files.unwatch", json!({"subscriptionId":key}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call("files.watch", json!({"worktree":root})).await?["error"]["code"],
        "watch_limit"
    );
    fs::write(root.join("outside-grant.txt"), "outside")?;
    fs::write(nested.join("other-project.txt"), "private")?;
    fs::write(visible.join(".env"), "hidden")?;
    fs::write(target.join("target.txt"), "secret")?;
    fs::hard_link(target.join("target.txt"), visible.join("hardlink"))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, visible.join("symlink"))?;
    let file = visible.join("변경.txt");
    fs::write(&file, "MUST NEVER APPEAR IN EVENTS")?;
    batch(&mut a, "one", &root, &file, "create").await?;
    fs::write(&file, "another content string")?;
    batch(&mut a, "one", &root, &file, "update").await?;
    fs::remove_file(&file)?;
    batch(&mut a, "one", &root, &file, "delete").await?;
    a.send("cancel", "files.unwatch", json!({"subscriptionId":key}))
        .await?;
    let end = a.recv().await?;
    assert_eq!(end["id"], "one");
    assert_eq!(end["result"]["type"], "end");
    let ack = a.recv().await?;
    assert_eq!(ack["id"], "cancel");
    assert_eq!(ack["result"], json!({"unsubscribed":true}));
    fs::write(&file, "after cancellation")?;
    tokio::time::sleep(Duration::from_millis(850)).await;
    assert!(a.call("status.get", json!({})).await?["ok"] == true);
    let key2 = subscribe(&mut a, "two", &root).await?;
    assert_ne!(key, key2);
    store.remove(&root)?;
    assert_eq!(a.recv().await?["result"]["type"], "error");
    assert_eq!(a.recv().await?["result"], json!({"type":"end"}));
    drop(host);
    store.add_as(&root, ProjectKind::Folder)?;
    let next = home.join("restart");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--watch-files").arg(&root).arg("src");
    let _host = start_command(command, &home, "127.0.0.1:0", &next, None, &[])?;
    let mut p = Peer::open(&next).await?;
    assert_eq!(
        p.call("files.unwatch", json!({"subscriptionId":key2}))
            .await?["error"]["code"],
        "permission_denied"
    );
    let key3 = subscribe(&mut p, "new", &root).await?;
    assert_ne!(key2, key3);
    drop(p); // The socket owns the lease.
    Ok(())
}

#[tokio::test]
async fn watching_from_the_remote_client_batches_overflow_and_explicitly_unsubscribes() -> Result<()>
{
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("project");
    fs::create_dir(&root)?;
    let store = Store::new(home.clone());
    let root = store.add_as(&root, ProjectKind::Folder)?.path;
    let link = home.join("runtime");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--watch-files").arg(&root).arg(".");
    let _host = start_command(command, &home, "127.0.0.1:0", &link, None, &[])?;
    // The client stops after one batch. Creating individual files inside
    // the watch can cross a scan boundary on a busy runner. Publish exactly
    // 129 entries (the directory and its children) in one same-volume rename.
    let staged = tmp.path().join("incoming");
    fs::create_dir(&staged)?;
    for i in 0..128 {
        fs::write(staged.join(format!("file-{i}")), "no contents are sent")?;
    }
    let mut observed = Vec::new();
    let offer = Offer::read_file(&link)?;
    let window = ruca_remote::file_watch::follow(
        offer,
        ruca_remote::terminal_follow::Route::Direct,
        root.to_str().unwrap(),
        Some(1),
        |event| {
            if event["type"] == "ready" {
                fs::rename(&staged, root.join("batch"))?;
            }
            observed.push(event);
            Ok(())
        },
    );
    tokio::time::timeout(Duration::from_secs(15), window).await??;
    let types: Vec<_> = observed
        .iter()
        .map(|e| e["type"].as_str().unwrap())
        .collect();
    assert_eq!(types, ["starting", "ready", "changed", "end"]);
    assert_eq!(
        observed[2]["events"],
        json!([{"kind":"overflow","absolutePath":root}])
    );
    Ok(())
}

#[tokio::test]
async fn startup_cancel_capacity_and_replaced_directory_never_switch_the_watch_target() -> Result<()>
{
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("project");
    fs::create_dir_all(root.join("src"))?;
    let store = Store::new(home.clone());
    let root = store.add_as(&root, ProjectKind::Folder)?.path;
    let link = home.join("runtime");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--watch-files").arg(&root).arg("src");
    let _host = start_command(command, &home, "127.0.0.1:0", &link, None, &[])?;
    let mut slots = Vec::new();
    for _ in 0..4 {
        let mut peer = Peer::open(&link).await?;
        subscribe(&mut peer, "watch", &root).await?;
        slots.push(peer);
    }
    let mut fifth = Peer::open(&link).await?;
    assert_eq!(
        fifth.call("files.watch", json!({"worktree":root})).await?["error"]["code"],
        "watch_limit"
    );
    drop(slots.pop());
    tokio::time::sleep(Duration::from_millis(850)).await;
    fifth
        .send(
            "next",
            "files.watch",
            json!({"worktree":root,"batchCadence":"future"}),
        )
        .await?;
    let starting = fifth.recv().await?;
    assert_eq!(starting["result"]["type"], "starting");
    fifth
        .send(
            "stop",
            "files.unwatch",
            json!({"subscriptionId":starting["result"]["subscriptionId"]}),
        )
        .await?;
    let mut event = fifth.recv().await?;
    if event["result"]["type"] == "ready" {
        event = fifth.recv().await?;
    }
    assert_eq!(event["result"], json!({"type":"end"}));
    assert_eq!(fifth.recv().await?["result"], json!({"unsubscribed":true}));
    fs::rename(root.join("src"), root.join("original"))?;
    fs::create_dir(root.join("src"))?;
    fs::write(root.join("src/foreign-name.txt"), "foreign")?;
    for p in &mut slots {
        let error = p.recv().await?;
        assert_eq!(error["result"]["type"], "error");
        assert!(!error.to_string().contains("foreign"));
        assert_eq!(p.recv().await?["result"], json!({"type":"end"}));
    }
    Ok(())
}

#[tokio::test]
async fn native_watch_reports_transient_changes_and_omits_unverified_names() -> Result<()> {
    let tmp = tempdir()?;
    let root = tmp.path().join("work");
    let area = root.join("src");
    let nested = area.join("other");
    fs::create_dir_all(&nested)?;
    let stable = area.join("stable.txt");
    fs::write(&stable, "before")?;
    let original_time = fs::metadata(&stable)?.modified()?;
    let home = tmp.path().join("profile");
    let store = Store::new(home.clone());
    let root = store.add_as(&root, ProjectKind::Folder)?.path;
    store.add_as(&nested, ProjectKind::Folder)?;
    let link = home.join("runtime");
    let mut host = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    host.arg("--watch-files").arg(&root).arg("src");
    let _host = start_command(host, &home, "127.0.0.1:0", &link, None, &[])?;
    let mut client = Peer::open(&link).await?;
    let key = subscribe(&mut client, "watch", &root).await?;
    for path in [area.join(".private"), nested.join("hidden-activity")] {
        fs::write(&path, "private contents")?;
        fs::remove_file(path)?;
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(1450), client.recv())
            .await
            .is_err()
    );
    let blink = area.join("fleeting.txt");
    let frame = loop {
        fs::write(&blink, "never sent")?;
        fs::remove_file(&blink)?;
        let frame = tokio::time::timeout(Duration::from_secs(6), client.recv()).await??;
        if frame["result"]["events"][0]["kind"] != "create" {
            break frame;
        }
        // A scan ran while the file existed, so it was not transient. Its removal follows.
        let gone = tokio::time::timeout(Duration::from_secs(6), client.recv()).await??;
        assert_eq!(gone["result"]["events"][0]["kind"], "delete");
    };
    assert_eq!(
        frame["result"],
        json!({"type":"changed","worktree":root,"events":[{"kind":"overflow","absolutePath":root.join("src")}]})
    );
    fs::write(&stable, "after!")?;
    fs::OpenOptions::new()
        .write(true)
        .open(&stable)?
        .set_modified(original_time)?;
    let changed = tokio::time::timeout(Duration::from_secs(6), client.recv()).await??;
    assert_eq!(
        changed["result"],
        json!({"type":"changed","worktree":root,"events":[{"kind":"update","absolutePath":root.join("src").join("stable.txt"),"isDirectory":false}]})
    );
    client
        .send("cancel", "files.unwatch", json!({"subscriptionId":key}))
        .await?;
    assert_eq!(client.recv().await?["result"]["type"], "end");
    assert_eq!(client.recv().await?["result"]["unsubscribed"], true);
    fs::write(&blink, "after unsubscribe")?;
    fs::remove_file(&blink)?;
    assert!(
        tokio::time::timeout(Duration::from_millis(1100), client.recv())
            .await
            .is_err()
    );
    Ok(())
}
