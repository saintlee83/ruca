use super::*;
use base64::engine::general_purpose::STANDARD;
use ruca_transport::catalog::STAGED_UPLOAD;
use std::path::PathBuf;

const BEGIN: &str = "files.uploadBegin";
const CHUNK: &str = "files.saveChunk";
const COMMIT: &str = "files.uploadCommit";
const ABORT: &str = "files.saveAbort";

struct Fixture {
    _host: Host,
    _tmp: tempfile::TempDir,
    store: Store,
    root: PathBuf,
    outside: PathBuf,
    link: PathBuf,
    mobile: PathBuf,
}

impl Fixture {
    fn new() -> Result<Self> {
        let tmp = tempdir()?;
        let home = tmp.path().join("profile");
        let root = tmp.path().join("approved");
        let outside = tmp.path().join("only-edits");
        let store = Store::new(home.clone());
        for dir in [&root, &outside, &root.join("nested")] {
            fs::create_dir(dir)?;
            store.add_as(dir, ProjectKind::Folder)?;
        }
        fs::create_dir(root.join("drop"))?;
        let link = home.join("runtime");
        let mobile = home.join("mobile");
        let host = start(
            &home,
            "127.0.0.1:0",
            &link,
            Some(&mobile),
            false,
            &[
                ("--upload-files", &root),
                ("--edit-files", &root),
                ("--create-files", &root),
                ("--edit-files", &outside),
                ("--create-files", &outside),
            ],
        )?;
        Ok(Self {
            _host: host,
            _tmp: tmp,
            store,
            root,
            outside,
            link,
            mobile,
        })
    }
    fn args(&self, name: &str, size: u64) -> Value {
        json!({"worktree":self.root,"relativePath":name,"totalBytes":size,"expectedExecutionHostId":"local"})
    }
    async fn open(&self) -> Result<Peer> {
        Peer::open(&self.link).await
    }
    async fn begin(&self, peer: &mut Peer, name: &str, size: u64) -> Result<Value> {
        let receipt = peer.call(BEGIN, self.args(name, size)).await?;
        let id = receipt["result"]["saveId"].clone();
        anyhow::ensure!(
            receipt["ok"] == true && id.is_string(),
            "Could not start upload: {receipt}"
        );
        Ok(id)
    }
}

fn chunk(id: &Value, offset: u64, bytes: &[u8]) -> Value {
    json!({"saveId":id,"offset":offset,"contentBase64":STANDARD.encode(bytes)})
}

fn digest(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[tokio::test]
async fn uploads_cannot_inherit_edit_create_mobile_or_another_sockets_authority() -> Result<()> {
    let f = Fixture::new()?;
    let mut owner = f.open().await?;
    let mut other = f.open().await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&f.mobile)?, "mobile")?,
        false,
    )
    .await?;
    let status = owner.call("status.get", json!({})).await?;
    assert!(
        status["result"]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!(STAGED_UPLOAD))
    );
    assert!(
        !phone
            .call("status.get", json!({}))
            .await?
            .to_string()
            .contains(STAGED_UPLOAD)
    );
    assert_eq!(
        phone.call(BEGIN, f.args("mobile", 0)).await?["error"]["code"],
        "permission_denied"
    );
    let mut bad = f.args("out.bin", 0);
    bad["worktree"] = json!(f.outside);
    assert_eq!(
        owner.call(BEGIN, bad).await?["error"]["code"],
        "permission_denied"
    );
    for bad in [
        json!({"totalBytes":UPLOAD_MAX_BYTES+1}),
        json!({"totalBytes":-1}),
        json!({"totalBytes":"3"}),
        json!({"expectedExecutionHostId":"ssh:other"}),
        json!({"expectedSshTargetId":"other"}),
        json!({"createOnly":false}),
        json!({"followSymlinks":true}),
        json!({"diskPrecondition":{"allowMissing":true}}),
    ] {
        let mut args = f.args("drop/test", 3);
        args.as_object_mut()
            .unwrap()
            .extend(bad.as_object().unwrap().clone());
        assert_eq!(
            owner.call(BEGIN, args).await?["error"]["code"],
            "invalid_params",
            "{bad}"
        );
    }
    for name in [
        "../escape",
        "/absolute",
        "drop/../escape",
        "nested/no",
        ".env",
        ".git/HEAD",
        "missing/file",
    ] {
        assert_eq!(
            owner.call(BEGIN, f.args(name, 3)).await?["ok"],
            false,
            "{name}"
        );
    }
    fs::write(f.root.join("existing.txt"), "original")?;
    assert_eq!(
        owner.call(BEGIN, f.args("existing.txt", 0)).await?["error"]["code"],
        "already_exists"
    );
    let legacy = owner
        .call("files.saveBegin", f.args("existing.txt", 0))
        .await?["result"]["saveId"]
        .clone();
    assert!(legacy.is_string());
    assert_eq!(
        owner.call(COMMIT, json!({"saveId":legacy})).await?["error"]["code"],
        "unknown_save"
    );
    assert_eq!(
        owner.call(ABORT, json!({"saveId":legacy})).await?["ok"],
        true
    );
    let id = f.begin(&mut owner, "test.txt", 3).await?;
    let done = json!({"saveId":id});
    for (method, args) in [
        (COMMIT, done.clone()),
        (ABORT, done.clone()),
        (CHUNK, chunk(&id, 0, b"abc")),
    ] {
        assert_eq!(
            other.call(method, args).await?["error"]["code"],
            "unknown_save"
        );
    }
    assert_eq!(
        owner.call("files.saveCommit", done.clone()).await?["error"]["code"],
        "unknown_save"
    );
    assert_eq!(
        owner
            .call(
                COMMIT,
                json!({"saveId":id,"diskPrecondition":{"allowMissing":true}})
            )
            .await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        owner
            .call(COMMIT, json!({"saveId":id,"relativePath":"existing.txt"}))
            .await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        owner.call(BEGIN, f.args("again", 0)).await?["error"]["code"],
        "upload_busy"
    );
    assert_eq!(owner.call(ABORT, done.clone()).await?["ok"], true);
    assert_eq!(
        owner.call(COMMIT, done).await?["error"]["code"],
        "unknown_save"
    );
    assert!(!f.root.join("test.txt").exists());
    assert_eq!(fs::read(f.root.join("existing.txt"))?, b"original");
    Ok(())
}

#[tokio::test]
async fn staged_bytes_are_private_ordered_verified_and_recoverable_after_failure() -> Result<()> {
    let f = Fixture::new()?;
    let mut peer = f.open().await?;
    let payload = [0, 255, 128, 10, 13, 4, 0];
    let path = "drop/데이터.bin";
    let file = f.root.join(path);
    let stage = f.begin(&mut peer, path, payload.len() as u64).await?;
    assert_eq!(
        peer.call(CHUNK, chunk(&stage, 0, &payload[..3])).await?["result"]["bytesReceived"],
        3
    );
    assert_eq!(fs::read_dir(f.root.join("drop"))?.count(), 0);
    for i in [0, 4] {
        assert_eq!(
            peer.call(CHUNK, chunk(&stage, i, &payload[3..])).await?["error"]["code"],
            "upload_offset"
        );
    }
    assert_eq!(
        peer.call(
            CHUNK,
            json!({"saveId":stage,"offset":3,"contentBase64":"?"})
        )
        .await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        peer.call(CHUNK, chunk(&stage, 3, &payload)).await?["error"]["code"],
        "invalid_params"
    );
    let incomplete = json!({"saveId":stage});
    assert_eq!(
        peer.call(COMMIT, incomplete.clone()).await?["error"]["code"],
        "upload_incomplete"
    );
    assert_eq!(
        peer.call(COMMIT, incomplete).await?["error"]["code"],
        "unknown_save"
    );
    assert!(!file.exists());

    let stage = f.begin(&mut peer, path, payload.len() as u64).await?;
    assert_eq!(
        peer.call(CHUNK, chunk(&stage, 0, &payload)).await?["ok"],
        true
    );
    assert_eq!(
        peer.call(
            COMMIT,
            json!({"saveId":stage,"expectedSha256":"0".repeat(64)})
        )
        .await?["error"]["code"],
        "upload_hash_mismatch"
    );
    assert!(!file.exists());
    let stage = f.begin(&mut peer, path, payload.len() as u64).await?;
    assert_eq!(
        peer.call(CHUNK, chunk(&stage, 0, &payload[..2])).await?["ok"],
        true
    );
    assert_eq!(
        peer.call(CHUNK, chunk(&stage, 2, &payload[2..])).await?["result"]["bytesReceived"],
        payload.len()
    );
    assert!(!file.exists());
    let success = peer
        .call(
            COMMIT,
            json!({"saveId":stage,"expectedSha256":digest(&payload)}),
        )
        .await?;
    assert_eq!(
        success["result"],
        json!({"ok":true,"bytesWritten":payload.len(),"sha256":digest(&payload)})
    );
    assert_eq!(fs::read(&file)?, payload);
    assert_eq!(
        peer.call(COMMIT, json!({"saveId":stage})).await?["error"]["code"],
        "unknown_save"
    );
    assert_eq!(
        peer.call(BEGIN, f.args(path, 1)).await?["error"]["code"],
        "already_exists"
    );
    let empty = f.begin(&mut peer, "drop/empty", 0).await?;
    assert_eq!(
        peer.call(COMMIT, json!({"saveId":empty})).await?["result"]["bytesWritten"],
        0
    );
    assert_eq!(fs::read(f.root.join("drop/empty"))?, b"");

    let bytes = vec![0xf8; UPLOAD_CHUNK_BYTES + 79];
    let input = f.outside.join("input");
    fs::write(&input, &bytes)?;
    let send = |target: &'static str, expected| {
        create(
            Offer::read_file(&f.link).unwrap(),
            Route::Direct,
            f.root.to_str().unwrap(),
            target,
            &input,
            expected,
        )
    };
    let wrong = "0".repeat(64);
    assert!(send("bad-upload", Some(wrong.as_str())).await.is_err());
    assert!(!f.root.join("bad-upload").exists());
    let reply = send("fresh.bin", None).await?;
    assert_eq!(reply["result"]["sha256"], digest(&bytes));
    assert_eq!(fs::read(f.root.join("fresh.bin"))?, bytes);
    Ok(())
}

#[tokio::test]
async fn commit_refuses_collisions_parent_changes_and_revoked_registrations() -> Result<()> {
    let f = Fixture::new()?;
    let mut peer = f.open().await?;
    let id = f.begin(&mut peer, "drop/race", 0).await?;
    fs::write(f.root.join("drop/race"), "local")?;
    assert_eq!(
        peer.call(COMMIT, json!({"saveId":id})).await?["error"]["code"],
        "already_exists"
    );
    assert_eq!(fs::read(f.root.join("drop/race"))?, b"local");

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&f.outside, f.root.join("redirect"))?;
        assert_eq!(
            peer.call(BEGIN, f.args("redirect/file", 0)).await?["ok"],
            false
        );
        let id = f.begin(&mut peer, "drop/alias", 0).await?;
        std::os::unix::fs::symlink(f.outside.join("file"), f.root.join("drop/alias"))?;
        assert_eq!(
            peer.call(COMMIT, json!({"saveId":id})).await?["error"]["code"],
            "already_exists"
        );
        assert!(!f.outside.join("file").exists());
    }
    let moved = f.begin(&mut peer, "drop/new", 0).await?;
    let old = f.outside.join("moved");
    match fs::rename(f.root.join("drop"), &old) {
        Ok(()) => {
            fs::create_dir(f.root.join("drop"))?;
            assert_eq!(
                peer.call(COMMIT, json!({"saveId":moved})).await?["error"]["code"],
                "permission_denied"
            );
            assert!(!f.root.join("drop/new").exists() && !old.join("new").exists());
        }
        #[cfg(windows)]
        Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33)) => {
            assert_eq!(peer.call(ABORT, json!({"saveId":moved})).await?["ok"], true);
        }
        Err(e) => return Err(e.into()),
    }
    let stage = f.begin(&mut peer, "after-reapproval", 0).await?;
    f.store.remove(&f.root)?;
    f.store.add_as(&f.root, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(COMMIT, json!({"saveId":stage})).await?["error"]["code"],
        "permission_denied"
    );
    assert!(!f.root.join("after-reapproval").exists());
    assert_eq!(
        peer.call(BEGIN, f.args("new-entry", 0)).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn connection_capacity_is_released_on_abort_or_disconnect_and_lost_receipts_cannot_overwrite()
-> Result<()> {
    let f = Fixture::new()?;
    let mut owners = Vec::new();
    for i in 0..8 {
        let mut peer = f.open().await?;
        let id = f
            .begin(&mut peer, &format!("slot-{i}"), UPLOAD_MAX_BYTES)
            .await?;
        owners.push((peer, id));
    }
    let mut next = f.open().await?;
    assert_eq!(
        next.call(BEGIN, f.args("late", 0)).await?["error"]["code"],
        "upload_busy"
    );
    let (mut gone, id) = owners.pop().unwrap();
    assert_eq!(
        gone.call(CHUNK, chunk(&id, 0, b"partial")).await?["ok"],
        true
    );
    drop(gone);
    let deadline = Instant::now() + Duration::from_secs(4);
    let upload = loop {
        let response = next.call(BEGIN, f.args("lost", 3)).await?;
        if response["ok"] == true {
            break response["result"]["saveId"].clone();
        }
        anyhow::ensure!(
            response["error"]["code"] == "upload_busy" && Instant::now() < deadline,
            "{response}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(!f.root.join("slot-7").exists());
    assert_eq!(
        next.call(CHUNK, chunk(&upload, 0, b"abc")).await?["ok"],
        true
    );
    next.send("lost-receipt", COMMIT, json!({"saveId":upload}))
        .await?;
    let file = f.root.join("lost");
    tokio::time::timeout(Duration::from_secs(4), async {
        while !file.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    drop(next);
    let (mut recovered, own) = owners.pop().unwrap();
    assert_eq!(
        recovered.call(ABORT, json!({"saveId":own})).await?["ok"],
        true
    );
    assert_eq!(
        recovered.call(COMMIT, json!({"saveId":upload})).await?["error"]["code"],
        "unknown_save"
    );
    assert_eq!(
        recovered.call(BEGIN, f.args("lost", 0)).await?["error"]["code"],
        "already_exists"
    );
    assert_eq!(fs::read(&file)?, b"abc");
    Ok(())
}
