#[path = "upload/staged.rs"]
mod staged;
use super::{peer::Peer, *};
use ruca_remote::{terminal_follow::Route, upload::create};
use ruca_transport::catalog::{UPLOAD_CHUNK_BYTES, UPLOAD_MAX_BYTES};
use serde_json::json;

#[tokio::test]
async fn staged_binary_upload_verifies_chunks_scopes_and_exclusive_commit() -> Result<()> {
    let home = tempdir()?;
    let dir = tempdir()?;
    let outside = tempdir()?;
    let root = dir.path();
    fs::create_dir(root.join("nested"))?;
    fs::create_dir(root.join(".ssh"))?;
    fs::write(root.join(".env"), "secret")?;
    let store = Store::new(home.path().into());
    for p in [root, &root.join("nested"), outside.path()] {
        store.add_as(p, ProjectKind::Folder)?;
    }
    let link = home.path().join("runtime.link");
    let mobile = home.path().join("mobile.link");
    let _host = start(
        home.path(),
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[("--upload-files", root), ("--create-files", outside.path())],
    )?;
    let mut a = Peer::open(&link).await?;
    let mut b = Peer::open(&link).await?;
    let begin = |path: &str, n: u64| json!({"worktree":root,"relativePath":path,"totalBytes":n});
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call("files.saveBegin", begin("mobile", 0)).await?["error"]["code"],
        "permission_denied"
    );
    for path in [
        "../escape",
        "/absolute",
        "nested/unshared",
        ".git/config",
        ".ssh/authorized_keys",
        ".env",
    ] {
        assert_eq!(
            a.call("files.saveBegin", begin(path, 0)).await?["ok"],
            false,
            "{path}"
        );
    }
    assert_eq!(fs::read(root.join(".env"))?, b"secret");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.path(), root.join("redirect"))?;
        assert_eq!(
            a.call("files.saveBegin", begin("redirect/escaped", 0))
                .await?["ok"],
            false
        );
        assert!(!outside.path().join("escaped").exists());
    }
    assert_eq!(
        a.call(
            "files.saveBegin",
            json!({"worktree":outside.path(),"relativePath":"no-grant","totalBytes":0})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        a.call("files.saveBegin", begin("large", UPLOAD_MAX_BYTES + 1))
            .await?["ok"],
        false
    );
    let id = a.call("files.saveBegin", begin("verified", 3)).await?["result"]["saveId"].clone();
    let chunk = |n: u64, s: &str| json!({"saveId":id,"offset":n,"contentBase64":s});
    let done = json!({"saveId":id});
    assert_eq!(
        b.call("files.saveAbort", done.clone()).await?["error"]["code"],
        "unknown_save"
    );
    assert_eq!(
        a.call("files.saveBegin", begin("other", 1)).await?["error"]["code"],
        "upload_busy"
    );
    assert_eq!(
        a.call("files.saveChunk", chunk(1, "YQ==")).await?["error"]["code"],
        "upload_offset"
    );
    assert_eq!(a.call("files.saveChunk", chunk(0, ".")).await?["ok"], false);
    assert_eq!(
        a.call("files.saveChunk", chunk(0, "YQ==")).await?["result"]["bytesReceived"],
        1
    );
    assert_eq!(
        a.call("files.saveChunk", chunk(0, "YQ==")).await?["error"]["code"],
        "upload_offset"
    );
    assert_eq!(
        a.call("files.saveCommit", done.clone()).await?["error"]["code"],
        "upload_incomplete"
    );
    assert_eq!(
        a.call("files.saveChunk", chunk(1, "YmNk")).await?["ok"],
        false
    );
    assert_eq!(
        a.call("files.saveChunk", chunk(1, "YmM=")).await?["result"]["bytesReceived"],
        3
    );
    assert_eq!(
        a.call(
            "files.saveCommit",
            json!({"saveId":id,"expectedSha256":"0".repeat(64)})
        )
        .await?["error"]["code"],
        "upload_hash_mismatch"
    );
    assert!(!root.join("verified").exists());
    let receipt = a.call("files.saveCommit", done.clone()).await?;
    assert_eq!(
        receipt["result"]["sha256"],
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(fs::read(root.join("verified"))?, b"abc");
    assert_eq!(
        a.call("files.saveCommit", done).await?["error"]["code"],
        "unknown_save"
    );
    let id = a.call("files.saveBegin", begin("race", 0)).await?["result"]["saveId"].clone();
    fs::write(root.join("race"), b"local")?;
    assert_eq!(
        a.call("files.saveCommit", json!({"saveId":id})).await?["error"]["code"],
        "already_exists"
    );
    assert_eq!(fs::read(root.join("race"))?, b"local");
    assert_eq!(
        a.call("files.saveAbort", json!({"saveId":id})).await?["ok"],
        true
    );
    let id = a.call("files.saveBegin", begin("gone", 3)).await?["result"]["saveId"].clone();
    assert_eq!(
        a.call(
            "files.saveChunk",
            json!({"saveId":id,"offset":0,"contentBase64":"YWJj"})
        )
        .await?["ok"],
        true
    );
    drop(a);
    assert_eq!(
        b.call("files.saveCommit", json!({"saveId":id})).await?["error"]["code"],
        "unknown_save"
    );
    assert!(!root.join("gone").exists());
    fs::create_dir(root.join("moved"))?;
    let id = b.call("files.saveBegin", begin("moved/never", 0)).await?["result"]["saveId"].clone();
    match fs::rename(root.join("moved"), outside.path().join("old")) {
        Ok(()) => {
            fs::create_dir(root.join("moved"))?;
            assert_eq!(
                b.call("files.saveCommit", json!({"saveId":id})).await?["error"]["code"],
                "permission_denied"
            );
            assert!(
                !root.join("moved/never").exists() && !outside.path().join("old/never").exists()
            );
        }
        // Windows may pin the parent with a share mode that prevents a local rename.
        #[cfg(windows)]
        Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33)) => {
            assert!(!root.join("moved/never").exists());
        }
        Err(e) => return Err(e.into()),
    }
    assert_eq!(
        b.call("files.saveAbort", json!({"saveId":id})).await?["ok"],
        true
    );
    let id = b.call("files.saveBegin", begin("empty", 0)).await?["result"]["saveId"].clone();
    assert_eq!(
        b.call("files.saveCommit", json!({"saveId":id})).await?["result"]["bytesWritten"],
        0
    );
    assert_eq!(fs::read(root.join("empty"))?, b"");

    let id = b.call("files.saveBegin", begin("lost-receipt", 3)).await?["result"]["saveId"].clone();
    assert_eq!(
        b.call(
            "files.saveChunk",
            json!({"saveId":id, "offset":0, "contentBase64":"YWJj"})
        )
        .await?["ok"],
        true
    );
    b.send("unread-commit", "files.saveCommit", json!({"saveId":id}))
        .await?;
    let published = root.join("lost-receipt");
    tokio::time::timeout(Duration::from_secs(4), async {
        while !published.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    drop(b); // The caller never consumed the successful commit response.
    let mut retry = Peer::open(&link).await?;
    assert_eq!(
        retry
            .call("files.saveBegin", begin("lost-receipt", 3))
            .await?["error"]["code"],
        "already_exists"
    );
    assert_eq!(fs::read(published)?, b"abc");
    let input = outside.path().join("source");
    let payload: Vec<_> = (0..UPLOAD_CHUNK_BYTES + 17).map(|i| i as u8).collect();
    fs::write(&input, &payload)?;
    let upload = |path: &'static str, expected| {
        create(
            Offer::read_file(&link).unwrap(),
            Route::Direct,
            root.to_str().unwrap(),
            path,
            &input,
            expected,
        )
    };
    let wrong = "0".repeat(64);
    assert!(upload("bad", Some(wrong.as_str())).await.is_err());
    assert!(!root.join("bad").exists());
    assert_eq!(
        upload("new.bin", None).await?["result"]["bytesWritten"],
        payload.len()
    );
    assert_eq!(fs::read(root.join("new.bin"))?, payload);
    assert!(upload("new.bin", None).await.is_err());
    Ok(())
}

#[tokio::test]
async fn inline_binary_create_never_replaces_or_consumes_an_open_stage() -> Result<()> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let home = tempdir()?;
    let dir = tempdir()?;
    let root = dir.path();
    Store::new(home.path().into()).add_as(root, ProjectKind::Folder)?;
    let link = home.path().join("runtime");
    let mobile = home.path().join("mobile");
    let _host = start(
        home.path(),
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[("--upload-files", root)],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let method = "files.writeBase64";
    let send = |path: &str, content: &str| json!({"worktree":root,"relativePath":path,"contentBase64":content});
    assert_eq!(
        phone.call(method, send("denied", "")).await?["error"]["code"],
        "permission_denied"
    );
    for bad in [
        send("invalid", "?"),
        send("invalid", "a"),
        send("../escape", ""),
        send(".hidden", ""),
        send(
            "oversize",
            &STANDARD.encode(vec![0; UPLOAD_CHUNK_BYTES + 1]),
        ),
        json!({"worktree":root,"relativePath":"invalid"}),
        json!({"worktree":root,"relativePath":"invalid","contentBase64":"","createOnly":false}),
        json!({"worktree":root,"relativePath":"invalid","contentBase64":"","expectedSha256":"0".repeat(64)}),
        json!({"worktree":root,"relativePath":"invalid","contentBase64":"YQ==","expectedSshTargetId":"other"}),
    ] {
        assert_eq!(peer.call(method, bad).await?["ok"], false);
    }
    assert_eq!(fs::read_dir(root)?.count(), 0);
    let stage = peer
        .call(
            "files.saveBegin",
            json!({"worktree":root,"relativePath":"long","totalBytes":0}),
        )
        .await?["result"]["saveId"]
        .clone();
    assert_eq!(
        peer.call(method, send("other", "YQ==")).await?["error"]["code"],
        "upload_busy"
    );
    assert_eq!(
        peer.call("files.saveCommit", json!({"saveId":stage}))
            .await?["ok"],
        true
    );
    assert_eq!(
        peer.call(method, send("zero", "")).await?["result"]["bytesWritten"],
        0
    );
    assert_eq!(
        peer.call(method, send("one", "YQ")).await?["result"]["bytesWritten"],
        1
    );
    assert_eq!(
        peer.call(method, send("one", "Yg==")).await?["error"]["code"],
        "already_exists"
    );
    assert_eq!(fs::read(root.join("one"))?, b"a");
    let input = home.path().join("payload");
    let payload: Vec<_> = (0..UPLOAD_CHUNK_BYTES).map(|i| i as u8).collect();
    fs::write(&input, &payload)?;
    let put = |expected| {
        create(
            Offer::read_file(&link).unwrap(),
            Route::Direct,
            root.to_str().unwrap(),
            "binary",
            &input,
            expected,
        )
    };
    let wrong = "0".repeat(64);
    assert!(put(Some(wrong.as_str())).await.is_err());
    assert!(!root.join("binary").exists());
    assert_eq!(put(None).await?["result"]["bytesWritten"], payload.len());
    assert_eq!(fs::read(root.join("binary"))?, payload);
    assert!(put(None).await.is_err());
    Ok(())
}
