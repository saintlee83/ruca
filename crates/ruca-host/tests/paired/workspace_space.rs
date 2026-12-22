use super::{peer::Peer, *};
use ruca_remote::{RuntimeRequest, workspace_space::Command as Space};
use serde_json::json;

const ANALYZE: &str = "workspaceSpace.analyze";
const STREAM: &str = "workspaceSpace.analyzeStream";
const CACHED: &str = "workspaceSpace.getCachedAnalysis";
const CANCEL: &str = "workspaceSpace.cancel";
const PAGE: &str = "workspaceSpace.getAnalysisPage";

async fn request(path: &Path, cmd: Space) -> Result<Value> {
    inspect(Offer::read_file(path)?, RuntimeRequest::WorkspaceSpace(cmd)).await
}

#[tokio::test]
async fn storage_scan_counts_only_the_approved_tree_and_drops_stale_results() -> Result<()> {
    let temp = tempdir()?;
    let home = temp.path().join("profile");
    let root = temp.path().join("project");
    let hidden = temp.path().join("not-shared");
    let nested = root.join("private-project");
    for path in [&root, &hidden, &nested] {
        fs::create_dir(path)?;
    }
    let store = Store::new(home.clone());
    for path in [&root, &hidden, &nested] {
        store.add_as(path, ProjectKind::Folder)?;
    }
    fs::write(root.join("public.bin"), vec![1u8; 16384])?;
    fs::write(nested.join("undisclosed.bin"), vec![2u8; 128 * 1024])?;
    fs::write(hidden.join("other"), vec![3u8; 128 * 1024])?;
    fs::create_dir(root.join(".git"))?;
    fs::write(root.join(".git").join("private-metadata"), "never list")?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&hidden, root.join("external-link"))?;
        std::os::unix::fs::symlink(&root, root.join("loop"))?;
        fs::hard_link(hidden.join("other"), root.join("private-link"))?;
    }
    let link = home.join("runtime");
    let invite = home.join("mobile");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&invite),
        false,
        &[("--share-workspace-space", &root)],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mobile = ruca_transport::offer::ParsedOffer::read_for(fs::File::open(invite)?, "mobile")?;
    let mut mobile = Peer::authenticate(mobile, false).await?;
    for method in [ANALYZE, STREAM, CACHED, CANCEL, PAGE] {
        assert_eq!(
            mobile.call(method, json!({})).await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            peer.call(method, json!({"worktree":hidden})).await?["error"]["code"],
            "invalid_params"
        );
    }
    assert!(request(&link, Space::Cached).await?["result"].is_null());
    assert_eq!(
        peer.call(PAGE, json!({})).await?["result"],
        json!({"empty":true})
    );
    let reply = request(
        &link,
        Space::Analyze {
            scan_id: Some("initial".into()),
        },
    )
    .await?;
    assert_eq!(reply["result"]["ok"], true, "{reply}");
    let analysis = &reply["result"]["analysis"];
    assert_eq!(analysis["worktreeCount"], 1);
    assert_eq!(analysis["scannedWorktreeCount"], 1);
    assert_eq!(analysis["reclaimableBytes"], 0);
    assert_eq!(
        analysis["totalSizeBytes"],
        analysis["repos"][0]["totalSizeBytes"]
    );
    let row = &analysis["worktrees"][0];
    assert_eq!(row["sizeBytes"], analysis["totalSizeBytes"]);
    assert_eq!(row["status"], "ok");
    let items = row["topLevelItems"].as_array().unwrap();
    assert!(
        items
            .iter()
            .any(|r| r["name"] == "public.bin" && r["kind"] == "file")
    );
    assert!(row["excludedEntryCount"].as_u64().unwrap() >= 2);
    for secret in [
        "private-link",
        "private-project",
        "not-shared",
        "undisclosed",
        ".git",
        "private-metadata",
    ] {
        assert!(!analysis.to_string().contains(secret), "{analysis}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let blocks = |path: &Path| fs::symlink_metadata(path).unwrap().blocks() * 512;
        assert_eq!(
            row["sizeBytes"],
            blocks(&root)
                + blocks(&root.join("public.bin"))
                + blocks(&root.join("loop"))
                + blocks(&root.join("external-link"))
        );
    }
    let cached = peer.call(CACHED, json!({})).await?;
    assert_eq!(cached["result"]["scannedAt"], analysis["scannedAt"]);
    assert_eq!(cached["result"]["worktrees"][0]["topLevelItems"], json!([]));
    assert!(!cached.to_string().contains("public.bin"));
    assert_eq!(
        peer.call(CANCEL, json!({})).await?["result"]["cancelled"],
        false
    );
    if root_pin::try_move_pinned_root(&root, &temp.path().join("moved"))? {
        fs::create_dir(&root)?;
    } else {
        // A pinned Windows root can still be revoked and registered anew.
        store.remove(&root)?;
        store.add_as(&root, ProjectKind::Folder)?;
    }
    for method in [ANALYZE, STREAM, CACHED, PAGE, CANCEL] {
        assert_eq!(
            peer.call(method, json!({})).await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}

#[tokio::test]
async fn same_connection_cancellation_keeps_other_consumers_and_the_previous_cache() -> Result<()> {
    let temp = tempdir()?;
    let root = temp.path().join("root");
    let home = temp.path().join("profile");
    fs::create_dir(&root)?;
    Store::new(home.clone()).add_as(&root, ProjectKind::Folder)?;
    let link = home.join("runtime");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-workspace-space", &root)],
    )?;
    let mut first = Peer::open(&link).await?;
    let mut second = Peer::open(&link).await?;
    let before = first.call(ANALYZE, json!({})).await?["result"]["analysis"]["scannedAt"].clone();
    for shared in [false, true] {
        // Hold the fixture catalog while both requests arrive so the worker
        // cannot finish a small directory before the cancellation is sent.
        let gate = fs::File::options()
            .read(true)
            .write(true)
            .open(home.join("projects.lock"))?;
        gate.lock()?;
        let scan = json!({"scanId":"same"});
        first.send("measure", ANALYZE, scan.clone()).await?;
        if shared {
            second.send("other", ANALYZE, scan.clone()).await?;
        }
        first.send("cancel", CANCEL, scan).await?;
        assert!(
            tokio::time::timeout(Duration::from_millis(150), first.recv())
                .await
                .is_err()
        );
        drop(gate);
        let mut replies = [first.recv().await?, first.recv().await?];
        replies.sort_by_key(|v| v["id"].as_str().unwrap().to_owned());
        assert_eq!(replies[0]["id"], "cancel");
        assert_eq!(replies[0]["result"], json!({"cancelled":true}));
        assert_eq!(replies[1]["id"], "measure");
        assert_eq!(replies[1]["result"], json!({"ok":false,"cancelled":true}));
        if shared {
            let other = second.recv().await?;
            assert_eq!(other["id"], "other");
            assert_eq!(other["result"]["ok"], true);
        } else {
            assert_eq!(
                first.call(CACHED, json!({})).await?["result"]["scannedAt"],
                before
            );
        }
        assert_eq!(
            first.call(CANCEL, json!({})).await?["result"]["cancelled"],
            false
        );
    }
    Ok(())
}

#[tokio::test]
async fn page_cursors_keep_one_snapshot_across_rescans_and_expire_on_revoke() -> Result<()> {
    let temp = tempdir()?;
    let home = temp.path().join("profile");
    let store = Store::new(home.clone());
    let dirs = (0..5)
        .map(|i| temp.path().join(format!("workspace-{i}")))
        .collect::<Vec<_>>();
    for dir in &dirs {
        fs::create_dir(dir)?;
        store.add_as(dir, ProjectKind::Folder)?;
        fs::write(dir.join("visible"), [42u8; 8192])?;
    }
    let grants = dirs
        .iter()
        .map(|d| ("--share-workspace-space", d.as_path()))
        .collect::<Vec<_>>();
    let link = home.join("runtime");
    let _host = start(&home, "127.0.0.1:0", &link, None, false, &grants)?;
    let mut peer = Peer::open(&link).await?;
    let first = peer.call(ANALYZE, json!({})).await?;
    assert_eq!(first["result"]["analysis"]["worktreeCount"], 5);
    let reply = request(
        &link,
        Space::Page {
            analysis_id: None,
            repo_offset: None,
            worktree_offset: None,
        },
    )
    .await?;
    let page = &reply["result"]["page"];
    assert_eq!(page["header"]["repoCount"], 5);
    assert_eq!(page["nextRepoOffset"], 5);
    assert_eq!(page["nextWorktreeOffset"], 3);
    assert_eq!(page["done"], false);
    let resume = json!({"analysisId":page["analysisId"],"repoOffset":5,"worktreeOffset":3});
    fs::write(dirs[0].join("new"), vec![8u8; 64 * 1024])?;
    peer.call(ANALYZE, json!({})).await?;
    let result = peer.call(PAGE, resume.clone()).await?;
    let second = &result["result"]["page"];
    assert_eq!(second["header"], page["header"]);
    assert_eq!(second["done"], true);
    assert_eq!(second["worktrees"].as_array().unwrap().len(), 2);
    assert_eq!(
        peer.call(PAGE, resume).await?["error"]["code"],
        "workspace_space_page_expired"
    );
    let page = peer.call(PAGE, json!({})).await?;
    let resume = json!({"analysisId":page["result"]["page"]["analysisId"],"repoOffset":5,"worktreeOffset":3});
    let project = store.get(&dirs[1])?;
    store.remove(&project.path)?;
    store.add_as(&dirs[1], ProjectKind::Folder)?;
    assert_eq!(
        peer.call(PAGE, resume).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

async fn receive_stream(peer: &mut Peer, id: &str, key: &str) -> Result<Value> {
    let mut measurements = std::collections::HashSet::new();
    loop {
        let reply = peer.recv().await?;
        assert_eq!(reply["id"], id, "{reply}");
        assert_eq!(reply["streaming"], true, "{reply}");
        match reply["result"]["kind"].as_str() {
            Some("progress") => {
                let progress = &reply["result"]["progress"];
                assert_eq!(progress["scanId"], key);
                assert_eq!(progress["state"], "running");
                if let Some(items) = progress["completedMeasurements"].as_array() {
                    for item in items {
                        assert!(item["sizeBytes"].is_u64());
                        assert!(
                            measurements.insert(item["worktreeId"].as_str().unwrap().to_owned())
                        );
                    }
                }
                assert_eq!(progress["scannedWorktreeCount"], measurements.len());
            }
            Some("result") => {
                let result = &reply["result"]["result"];
                assert_eq!(result["ok"], true);
                assert_eq!(result["analysis"]["worktreeCount"], measurements.len());
                return Ok(result.clone());
            }
            _ => anyhow::bail!("Unexpected frame {reply}"),
        }
    }
}

#[tokio::test]
async fn storage_stream_cancellation_is_local_to_an_open_connection_and_a_retry_can_reuse_its_name()
-> Result<()> {
    let temp = tempdir()?;
    let root = temp.path().join("work");
    let home = temp.path().join("profile");
    fs::create_dir(&root)?;
    fs::write(root.join("included"), "a")?;
    Store::new(home.clone()).add_as(&root, ProjectKind::Folder)?;
    let link = home.join("runtime");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-workspace-space", &root)],
    )?;
    let mut first = Peer::open(&link).await?;
    let mut second = Peer::open(&link).await?;
    let scan = json!({"scanId":"reused"});
    let gate = fs::File::options()
        .read(true)
        .write(true)
        .open(home.join("projects.lock"))?;
    gate.lock()?;
    first.send("scan", STREAM, scan.clone()).await?;
    second.send("other", STREAM, scan.clone()).await?;
    first.send("stop", CANCEL, scan.clone()).await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(150), first.recv())
            .await
            .is_err()
    );
    drop(gate);
    let mut pair = [first.recv().await?, first.recv().await?];
    pair.sort_by_key(|frame| frame["id"].as_str().unwrap().to_owned());
    assert_eq!(pair[0]["id"], "scan");
    assert_eq!(pair[0]["streaming"], true);
    assert_eq!(
        pair[0]["result"],
        json!({"kind":"result","result":{"ok":false,"cancelled":true}})
    );
    assert_eq!(pair[1]["id"], "stop");
    assert_eq!(pair[1]["result"]["cancelled"], true);
    let finished = receive_stream(&mut second, "other", "reused").await?;
    assert_eq!(
        finished["analysis"]["worktrees"][0]["topLevelItems"][0]["name"],
        "included"
    );
    drop(first);
    let mut again = Peer::open(&link).await?;
    assert_eq!(
        again.call(CANCEL, scan.clone()).await?["result"]["cancelled"],
        false
    );
    again.send("scan", STREAM, scan).await?;
    receive_stream(&mut again, "scan", "reused").await?;
    assert_eq!(
        again.call(CANCEL, json!({})).await?["result"]["cancelled"],
        false
    );
    Ok(())
}

#[tokio::test]
async fn remote_storage_stream_finishes_with_one_typed_result() -> Result<()> {
    let temp = tempdir()?;
    let root = temp.path().join("work");
    let home = temp.path().join("profile");
    fs::create_dir(&root)?;
    Store::new(home.clone()).add_as(&root, ProjectKind::Folder)?;
    let link = home.join("runtime");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-workspace-space", &root)],
    )?;
    let mut frames = Vec::new();
    ruca_remote::workspace_space::stream(
        Offer::read_file(&link)?,
        ruca_remote::terminal_follow::Route::Direct,
        Some("read".into()),
        |event| {
            frames.push(event);
            Ok(())
        },
    )
    .await?;
    let last = frames.pop().unwrap();
    assert_eq!(last["kind"], "result");
    assert_eq!(last["result"]["analysis"]["worktreeCount"], 1);
    assert_eq!(
        frames.first().unwrap()["progress"]["scannedWorktreeCount"],
        0
    );
    assert_eq!(
        frames.last().unwrap()["progress"]["scannedWorktreeCount"],
        1
    );
    assert!(
        frames
            .iter()
            .all(|event| event["kind"] == "progress" && event["progress"]["scanId"] == "read")
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_large_storage_stream_yields_live_pages_with_names_but_only_summaries_in_cache()
-> Result<()> {
    let temp = tempdir()?;
    let home = temp.path().join("profile");
    let store = Store::new(home.clone());
    let mut parent = temp.path().to_path_buf();
    // Grow the serialized paths, without allocating a large file or a large number of entries.
    for _ in 0..4 {
        parent.push("component-".repeat(10));
    }
    let mut roots = Vec::new();
    for index in 0..18 {
        let root = parent.join(format!("workspace-{index:02}"));
        fs::create_dir_all(&root)?;
        store.add_as(&root, ProjectKind::Folder)?;
        for item in 0..48 {
            fs::write(
                root.join(format!("visible-{item:02}-{}", "x".repeat(164))),
                [],
            )?;
        }
        roots.push(root);
    }
    let grants = roots
        .iter()
        .map(|p| ("--share-workspace-space", p.as_path()))
        .collect::<Vec<_>>();
    let link = home.join("runtime");
    let _host = start(&home, "127.0.0.1:0", &link, None, false, &grants)?;
    let mut frames = Vec::new();
    ruca_remote::workspace_space::stream(
        Offer::read_file(&link)?,
        ruca_remote::terminal_follow::Route::Direct,
        None,
        |frame| {
            frames.push(frame);
            Ok(())
        },
    )
    .await?;
    let final_frame = frames.pop().unwrap();
    assert_eq!(final_frame["kind"], "result-ready");
    let id = final_frame["analysisId"].as_str().unwrap().to_owned();
    assert_eq!(
        frames.last().unwrap()["progress"]["scannedWorktreeCount"],
        18
    );
    let mut ro = 0;
    let mut wo = 0;
    let mut ids = std::collections::HashSet::new();
    loop {
        let reply = request(
            &link,
            Space::Page {
                analysis_id: Some(id.clone()),
                repo_offset: Some(ro),
                worktree_offset: Some(wo),
            },
        )
        .await?;
        let page = &reply["result"]["page"];
        assert_eq!(page["analysisId"], id);
        assert!(serde_json::to_vec(page)?.len() <= 512 * 1024);
        for row in page["worktrees"].as_array().unwrap() {
            assert!(
                row["topLevelItems"][0]["name"]
                    .as_str()
                    .unwrap()
                    .starts_with("visible-")
            );
            assert!(ids.insert(row["worktreeId"].as_str().unwrap().to_owned()));
        }
        let next = (
            page["nextRepoOffset"].as_u64().unwrap(),
            page["nextWorktreeOffset"].as_u64().unwrap(),
        );
        assert!(next > (ro, wo));
        (ro, wo) = next;
        if page["done"] == true {
            break;
        }
    }
    assert_eq!(ids.len(), 18);
    let cached = request(&link, Space::Cached).await?;
    assert!(!cached.to_string().contains("visible-"));
    assert_eq!(cached["result"]["worktreeCount"], 18);
    let expired = request(
        &link,
        Space::Page {
            analysis_id: Some(id),
            repo_offset: None,
            worktree_offset: None,
        },
    )
    .await?;
    assert_eq!(expired["error"]["code"], "workspace_space_page_expired");
    Ok(())
}
