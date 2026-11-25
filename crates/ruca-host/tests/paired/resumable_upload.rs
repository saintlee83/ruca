use super::{peer::Peer, *};
use ruca_transport::offer::ParsedOffer;
use serde_json::{Value, json};
fn payload(tree: &Path, temp: &str, bytes: &[u8], append: bool) -> Value {
    json!({"worktree":tree,"relativePath":temp,"contentBase64":base64::Engine::encode(&base64::engine::general_purpose::STANDARD,bytes),"append":append})
}
#[tokio::test]
async fn resumable_binary_import_scopes_offsets_reconnect_and_exclusive_publication() -> Result<()>
{
    let home = tempdir()?;
    let data = tempdir()?;
    let root = data.path().join("root");
    let foreign = data.path().join("foreign");
    let nested = root.join("nested");
    let dir = root.join("safe");
    for p in [&root, &foreign, &nested, &dir] {
        fs::create_dir(p)?;
    }
    let store = Store::new(home.path().into());
    for p in [&root, &nested, &foreign] {
        store.add_as(p, ProjectKind::Folder)?;
    }
    let link = home.path().join("runtime");
    let mobile = home.path().join("mobile");
    let _host = start(
        home.path(),
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--resumable-upload-files", &root),
            ("--upload-files", &foreign),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let legacy = ".a.bin.orca-upload-mcx2-t1";
    let write = "files.writeBase64Chunk";
    let commit = "files.commitUpload";
    let progress = "ruca.files.uploadProgress";
    let c = |temp: &str, dest: &str| json!({"worktree":root,"tempRelativePath":temp,"finalRelativePath":dest});
    assert_eq!(
        peer.call(write, payload(&root, legacy, b"old", false))
            .await?["result"],
        json!({"ok":true})
    );
    assert!(!root.join(legacy).exists() && !root.join("a.bin").exists());
    assert_eq!(
        peer.call(commit, c(legacy, "different")).await?["error"]["code"],
        "invalid_params"
    );
    let mut other = Peer::open(&link).await?;
    assert_eq!(
        other.call(commit, c(legacy, "a.bin")).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(write, payload(&root, legacy, &[0, 255], true))
            .await?["result"]["ok"],
        true
    );
    assert_eq!(
        peer.call(commit, c(legacy, "a.bin")).await?["result"],
        json!({"ok":true})
    );
    assert_eq!(fs::read(root.join("a.bin"))?, b"old\0\xff");
    assert_eq!(
        peer.call(write, payload(&root, ".a.bin.orca-upload-new", b"x", false))
            .await?["error"]["code"],
        "already_exists"
    );
    for (scope, temp) in [
        (&foreign, ".x.orca-upload-k"),
        (&root, ".git/.x.orca-upload-k"),
        (&root, "nested/.x.orca-upload-k"),
        (&root, "../.x.orca-upload-k"),
        (&root, "regular"),
    ] {
        assert_eq!(
            peer.call(write, payload(scope, temp, b"x", false)).await?["ok"],
            false
        );
    }
    let temp = "safe/.한글.bin.orca-upload-fresh";
    let proof = "e".repeat(64);
    let sha = "bef57ec7f53a6d40beb640a780a639c83bc29ac8a9816f1fc6c5c6dcd93c4721";
    let with = |mut p: Value| {
        p["resumeProof"] = json!(proof);
        p["sha256"] = json!(sha);
        p["totalBytes"] = json!(6);
        p
    };
    let chunk = |bytes: &[u8], offset: u64| {
        let mut p = with(payload(&root, temp, bytes, offset != 0));
        p["offset"] = offset.into();
        p
    };
    let q = with(json!({"worktree":root,"relativePath":temp}));
    assert_eq!(
        peer.call(write, chunk(b"abc", 0)).await?["result"]["ok"],
        true
    );
    assert_eq!(
        peer.call(write, chunk(b"abc", 0)).await?["error"]["code"],
        "upload_offset"
    );
    drop(peer);
    let status = other.call(progress, q.clone()).await?;
    assert_eq!(status["result"]["bytesReceived"], 3);
    assert_eq!(
        status["result"]["sha256"],
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let mut wrong = q.clone();
    wrong["resumeProof"] = "a".repeat(64).into();
    assert_eq!(
        other.call(progress, wrong).await?["error"]["code"],
        "permission_denied"
    );
    let mut device = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        device.call(progress, q.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let finish = with(c(temp, "safe/한글.bin"));
    assert_eq!(
        other.call(commit, finish.clone()).await?["error"]["code"],
        "upload_hash_mismatch"
    );
    assert!(!dir.join("한글.bin").exists());
    assert_eq!(
        other.call(write, chunk(b"def", 3)).await?["result"]["ok"],
        true
    );
    fs::rename(&dir, root.join("moved"))?;
    fs::create_dir(&dir)?;
    assert_eq!(other.call(commit, finish.clone()).await?["ok"], false);
    assert!(!dir.join("한글.bin").exists());
    fs::remove_dir(&dir)?;
    fs::rename(root.join("moved"), &dir)?;
    assert_eq!(
        other.call(commit, finish.clone()).await?["result"]["ok"],
        true
    );
    assert_eq!(
        other.call(commit, finish.clone()).await?["result"]["ok"],
        true
    );
    assert_eq!(fs::read(dir.join("한글.bin"))?, b"abcdef");
    assert_eq!(
        other.call(progress, q.clone()).await?["result"]["state"],
        "committed"
    );
    fs::write(dir.join("한글.bin"), b"edited")?;
    assert_eq!(
        other.call(commit, finish).await?["error"]["code"],
        "upload_hash_mismatch"
    );
    assert_eq!(fs::read(dir.join("한글.bin"))?, b"edited");
    let contested = "safe/.contested.orca-upload-unique";
    assert_eq!(
        other
            .call(write, payload(&root, contested, b"candidate", false))
            .await?["result"]["ok"],
        true
    );
    fs::write(dir.join("contested"), b"other writer")?;
    assert_eq!(
        other.call(commit, c(contested, "safe/contested")).await?["error"]["code"],
        "already_exists"
    );
    assert_eq!(fs::read(dir.join("contested"))?, b"other writer");
    let mut invalid = payload(&root, ".outside.orca-upload-foo", b"data", false);
    invalid["followSymlinks"] = true.into();
    assert_eq!(
        other.call(write, invalid).await?["error"]["code"],
        "invalid_params"
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&foreign, root.join("alias"))?;
        assert_eq!(
            other
                .call(write, payload(&root, "alias/.x.orca-upload-k", b"x", false))
                .await?["ok"],
            false
        );
        assert!(!foreign.join("x").exists());
    }
    let empty = "safe/.empty.orca-upload-z";
    assert_eq!(
        other.call(write, payload(&root, empty, b"", false)).await?["result"]["ok"],
        true
    );
    assert_eq!(
        other.call(commit, c(empty, "safe/empty")).await?["result"]["ok"],
        true
    );
    assert_eq!(fs::metadata(dir.join("empty"))?.len(), 0);
    let last = "safe/.pending.orca-upload-z";
    assert_eq!(
        other.call(write, payload(&root, last, b"x", false)).await?["result"]["ok"],
        true
    );
    store.remove(&root)?;
    store.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        other.call(commit, c(last, "safe/pending")).await?["error"]["code"],
        "permission_denied"
    );
    assert!(!dir.join("pending").exists());
    Ok(())
}

#[tokio::test]
async fn resumable_binary_replacement_requires_grant_and_pinned_original_sha() -> Result<()> {
    let home = tempdir()?;
    let data = tempdir()?;
    let both = data.path().join("both");
    let replace_only = data.path().join("replace");
    let create_only = data.path().join("create");
    let store = Store::new(home.path().into());
    for root in [&both, &replace_only, &create_only] {
        fs::create_dir(root)?;
        store.add_as(root, ProjectKind::Folder)?;
    }
    let link = home.path().join("runtime");
    let mobile = home.path().join("mobile");
    let _host = start(
        home.path(),
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--resumable-upload-files", &both),
            ("--replace-upload-files", &both),
            ("--replace-upload-files", &replace_only),
            ("--resumable-upload-files", &create_only),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut device = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let before = b"before\0\xff";
    let after = b"after\0\xfe";
    let sha = |s: &[u8]| {
        ring::digest::digest(&ring::digest::SHA256, s)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    let t = ".dest.bin.orca-save-x";
    let write = "files.writeBase64Chunk";
    let commit = "files.replaceWithUpload";
    let finish = |root: &Path, tag: &str, basis: &str, allow: bool| json!({"worktree":root,"tempRelativePath":tag,"finalRelativePath":"dest.bin","bytesPrecondition":{"expectedSha256":basis,"allowMissing":allow}});
    let original = sha(before);
    let dest = both.join("dest.bin");
    fs::write(&dest, before)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o640))?;
    }
    assert_eq!(
        peer.call(write, payload(&both, t, after, false)).await?["result"],
        json!({"ok":true})
    );
    assert_eq!(
        device
            .call(commit, finish(&both, t, &original, false))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(commit, finish(&create_only, t, &original, false))
            .await?["error"]["code"],
        "permission_denied"
    );
    let mut blind = finish(&both, t, &original, false);
    blind["bytesPrecondition"] = json!({"allowMissing":true});
    assert_eq!(
        peer.call(commit, blind).await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        peer.call(commit, finish(&both, t, &sha(after), false))
            .await?["result"],
        json!({"ok":false,"diskConflict":"changed"})
    );
    assert_eq!(fs::read(&dest)?, before);
    let mut create = finish(&both, t, &original, false);
    create.as_object_mut().unwrap().remove("bytesPrecondition");
    assert_eq!(
        peer.call("files.commitUpload", create).await?["error"]["code"],
        "invalid_params"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            peer.call(commit, finish(&both, t, &original, false))
                .await?["result"],
            json!({"ok":true})
        );
        assert_eq!(fs::read(&dest)?, after);
        assert_eq!(fs::metadata(&dest)?.permissions().mode() & 0o777, 0o640);
        assert_eq!(
            peer.call(commit, finish(&both, t, &original, false))
                .await?["result"],
            json!({"ok":true})
        );
        assert_eq!(
            peer.call(commit, finish(&both, t, &sha(after), false))
                .await?["error"]["code"],
            "permission_denied"
        );
    }
    // Replacing a file identity after the first chunk invalidates even a byte-identical baseline.
    let t2 = ".dest.bin.orca-save-swap";
    fs::write(&dest, before)?;
    assert_eq!(
        peer.call(write, payload(&both, t2, before, false)).await?["result"]["ok"],
        true
    );
    assert_eq!(
        peer.call(commit, finish(&both, t2, &sha(after), false))
            .await?["result"]["diskConflict"],
        "changed"
    );
    fs::rename(&dest, both.join("pinned.bin"))?;
    fs::write(&dest, before)?;
    assert_eq!(
        peer.call(commit, finish(&both, t2, &original, false))
            .await?["result"]["diskConflict"],
        "changed"
    );
    assert_eq!(fs::read(&dest)?, before);
    fs::remove_file(&dest)?;
    assert_eq!(
        peer.call(commit, finish(&both, t2, &original, false))
            .await?["result"]["diskConflict"],
        "missing"
    );
    assert_eq!(
        peer.call(commit, finish(&both, t2, &original, true))
            .await?["result"],
        json!({"ok":true})
    );
    assert_eq!(fs::read(&dest)?, before);
    assert_eq!(
        peer.call(write, payload(&replace_only, t, after, false))
            .await?["result"]["ok"],
        true
    );
    assert_eq!(
        peer.call(commit, finish(&replace_only, t, &original, false))
            .await?["result"]["diskConflict"],
        "missing"
    );
    assert_eq!(
        peer.call(commit, finish(&replace_only, t, &original, true))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert!(!replace_only.join("dest.bin").exists());
    #[cfg(unix)]
    {
        let alias = both.join("alias");
        std::os::unix::fs::symlink(&dest, &alias)?;
        assert_eq!(
            peer.call(write, payload(&both, ".alias.orca-save-new", after, false))
                .await?["ok"],
            false
        );
        fs::remove_file(&alias)?;
        fs::hard_link(&dest, &alias)?;
        assert_eq!(
            peer.call(
                write,
                payload(&both, ".dest.bin.orca-save-hardlink", after, false)
            )
            .await?["ok"],
            false
        );
        assert_eq!(fs::read(&alias)?, before);
    }
    Ok(())
}
