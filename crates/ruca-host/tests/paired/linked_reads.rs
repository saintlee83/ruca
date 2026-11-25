use super::{peer::Peer, *};
use ruca_remote::{FileOperation, RuntimeRequest};
use ruca_transport::offer::ParsedOffer;
use serde_json::json;

fn directory_link(to: &Path, link: &Path) -> Result<()> {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, link)?;
    #[cfg(windows)]
    anyhow::ensure!(
        Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link)
            .arg(to)
            .status()?
            .success(),
        "could not create test junction"
    );
    Ok(())
}

#[tokio::test]
async fn contained_links_only_read_with_both_owner_and_runtime_opt_ins() -> Result<()> {
    let tmp = tempdir()?;
    let home = tempdir()?;
    let store = Store::new(home.path().into());
    let base = ruca_workspace::canonical_path(tmp.path())?;
    let root = base.join("work");
    let other = base.join("other");
    let inside = root.join("actual");
    let nested = root.join("nested");
    let stage = root.join("renamed-stage");
    for path in [&inside, &nested, &stage, &other, &root.join(".git")] {
        fs::create_dir_all(path)?;
    }
    // A nested independent checkout must not be shared through its parent's link.
    fs::create_dir_all(root.join("separate/.git"))?;
    fs::write(stage.join(".orca-create-stage-payload"), "staging")?;
    for dir in [
        &inside,
        &nested,
        &stage,
        &other,
        &root.join(".git"),
        &root.join("separate"),
    ] {
        fs::write(
            dir.join("doc"),
            if dir == &inside {
                "한글 test"
            } else {
                "private marker"
            },
        )?;
    }
    fs::write(inside.join("second"), "two")?;
    fs::hard_link(other.join("doc"), inside.join("two-names"))?;
    let root = store.add_as(&root, ProjectKind::Folder)?.path;
    store.add_as(&other, ProjectKind::Folder)?;
    store.add_as(&nested, ProjectKind::Folder)?;
    for (name, dest) in [
        ("folder", &inside),
        ("outside", &other),
        ("other-grant", &nested),
        ("stage", &stage),
        ("admin", &root.join(".git")),
        ("git-project", &root.join("separate")),
    ] {
        directory_link(dest, &root.join(name))?;
    }
    #[cfg(unix)]
    for (name, target) in [
        ("document", "folder/doc"),
        ("invalid-directory", "actual/doc/."),
        ("cycle", "cycle"),
        ("reentry", "../work/actual/doc"),
        ("classified", "actual"),
        ("protected-target", "actual/data.pdf"),
    ] {
        std::os::unix::fs::symlink(target, root.join(name))?;
    }
    fs::write(inside.join("data.pdf"), "binary extension")?;
    let link = home.path().join("runtime");
    let mobile = home.path().join("mobile");
    let _host = start(
        home.path(),
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--edit-files", &root),
            ("--share-file-links", &root),
            ("--share-files", &other),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    let request = |path: &str| json!({"worktree":root,"relativePath":path,"resolveSymlinks":true});
    let token = fs::read_to_string(&link)?;
    let direct = |operation, path: &str| {
        let req = RuntimeRequest::File {
            operation,
            worktree: root.to_string_lossy().into_owned(),
            relative_path: path.into(),
        };
        let offer = Offer::read(token.as_bytes());
        async move { inspect(offer?, req).await }
    };
    let read = direct(FileOperation::ReadThroughLinks, "folder/doc").await?;
    assert_eq!(read["result"]["content"], "한글 test", "{read}");
    assert!(read["result"].get("diskSignature").is_none());
    let stat = direct(FileOperation::StatThroughLinks, "folder/doc").await?;
    assert_eq!(stat["result"]["size"], "한글 test".len());
    assert_eq!(stat["result"]["isDirectory"], false);
    assert!(stat["result"]["ctime"].is_number());
    assert_eq!(
        direct(FileOperation::StatThroughLinks, "folder").await?["result"]["isDirectory"],
        true
    );
    let page = direct(
        FileOperation::ReadDirThroughLinks {
            limit: Some(1),
            after: None,
            classify: true,
        },
        "folder",
    )
    .await?;
    assert_eq!(page["result"]["hasMore"], true, "{page}");
    let entry = &page["result"]["entries"][0];
    let next = direct(
        FileOperation::ReadDirThroughLinks {
            limit: Some(10),
            after: Some((entry["name"].as_str().unwrap().into(), false)),
            classify: true,
        },
        "folder",
    )
    .await?;
    assert!(
        next["result"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == "second")
    );
    for (method, path) in [
        ("files.read", "folder/doc"),
        ("files.stat", "folder"),
        ("files.readDir", "folder"),
    ] {
        let mut plain = request(path);
        plain.as_object_mut().unwrap().remove("resolveSymlinks");
        assert!(peer.call(method, plain).await?.get("error").is_some());
        assert_eq!(
            phone.call(method, request(path)).await?["error"]["code"],
            "permission_denied"
        );
    }
    let mut foreign = request("doc");
    foreign["worktree"] = json!(other);
    assert_eq!(
        peer.call("files.read", foreign).await?["error"]["code"],
        "permission_denied"
    );
    for path in [
        "outside/doc",
        "other-grant/doc",
        "stage/doc",
        "admin/doc",
        "git-project/doc",
        "folder/two-names",
        "../other/doc",
    ] {
        for method in ["files.read", "files.stat"] {
            assert!(
                peer.call(method, request(path))
                    .await?
                    .get("error")
                    .is_some(),
                "{method} {path}"
            );
        }
    }
    let mut write = request("folder/doc");
    write["content"] = "draft".into();
    assert!(
        peer.call("files.write", write)
            .await?
            .get("error")
            .is_some()
    );
    assert_eq!(fs::read_to_string(inside.join("doc"))?, "한글 test");
    #[cfg(unix)]
    {
        assert_eq!(
            peer.call("files.read", request("document")).await?["result"]["content"],
            "한글 test"
        );
        for bad in ["cycle", "invalid-directory", "reentry", "protected-target"] {
            assert!(
                peer.call("files.read", request(bad))
                    .await?
                    .get("error")
                    .is_some(),
                "{bad}"
            );
        }
        let names=peer.call("files.readDir", json!({"worktree":root,"relativePath":"","resolveSymlinks":true,"followSymlinks":true})).await?;
        assert!(
            names["result"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["name"] == "classified" && e["isDirectory"] == true)
        );
        fs::remove_file(root.join("document"))?;
        std::os::unix::fs::symlink(other.join("doc"), root.join("document"))?;
        assert!(
            peer.call("files.read", request("document"))
                .await?
                .get("error")
                .is_some()
        );
    }
    store.remove(&root)?;
    store.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        peer.call("files.read", request("folder/doc")).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn contained_links_recheck_a_target_while_the_owner_retargets_it() -> Result<()> {
    use std::{os::unix::fs::symlink, sync::mpsc};
    let tmp = tempdir()?;
    let home = tempdir()?;
    let store = Store::new(home.path().into());
    let root = tmp.path().join("work");
    fs::create_dir(&root)?;
    let root = store.add_as(&root, ProjectKind::Folder)?.path;
    fs::write(root.join("inside"), "owned")?;
    fs::write(tmp.path().join("outside"), "private marker")?;
    symlink("inside", root.join("link"))?;
    let endpoint = home.path().join("pair");
    let _host = start(
        home.path(),
        "127.0.0.1:0",
        &endpoint,
        None,
        false,
        &[("--share-files", &root), ("--share-file-links", &root)],
    )?;
    let mut peer = Peer::open(&endpoint).await?;
    let args = json!({"worktree":root,"relativePath":"link","resolveSymlinks":true});
    let (stop, stop_rx) = mpsc::channel::<()>();
    let (started, ready) = mpsc::channel();
    let changer = std::thread::spawn(move || -> std::io::Result<()> {
        let mut outside = true;
        let mut swaps = 0;
        loop {
            symlink(
                if outside { "../outside" } else { "inside" },
                root.join("next"),
            )?;
            fs::rename(root.join("next"), root.join("link"))?;
            swaps += 1;
            if swaps == 1 {
                let _ = started.send(());
            }
            outside = !outside;
            match stop_rx.recv_timeout(Duration::from_millis(1)) {
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                _ => break,
            }
        }
        Ok(())
    });
    ready.recv_timeout(Duration::from_secs(4))?;
    for _ in 0..24 {
        let reply = peer.call("files.read", args.clone()).await?;
        if let Some(result) = reply.get("result") {
            assert_eq!(result["content"], "owned", "{reply}");
        } else {
            assert!(reply.get("error").is_some(), "{reply}");
        }
    }
    drop(stop);
    changer.join().unwrap()?;
    Ok(())
}
