use super::{peer::Peer, *};
use base64::engine::general_purpose::STANDARD;
use orca_transport::{
    catalog::{UPLOAD_CHUNK_BYTES, disk_signature},
    offer::ParsedOffer,
};
use serde_json::json;

async fn stage(peer: &mut Peer, root: &Path, path: &str, bytes: &[u8]) -> Result<Value> {
    let reply = peer
        .call(
            "files.saveBegin",
            json!({"worktree":root,"relativePath":path,"totalBytes":bytes.len()}),
        )
        .await?;
    assert_eq!(reply["ok"], true, "{reply}");
    let id = reply["result"]["saveId"].clone();
    let mut offset = 0;
    for chunk in bytes.chunks(UPLOAD_CHUNK_BYTES) {
        let r = peer
            .call(
                "files.saveChunk",
                json!({"saveId":id,"offset":offset,"contentBase64":STANDARD.encode(chunk)}),
            )
            .await?;
        offset += chunk.len();
        assert_eq!(r["result"]["bytesReceived"], offset, "{r}");
    }
    Ok(id)
}

#[tokio::test]
async fn staged_edit_preserves_preconditions_and_limits_existing_file_replacement() -> Result<()> {
    let tmp = tempdir()?;
    let home = tempdir()?;
    let store = Store::new(home.path().into());
    let root = tmp.path().join("edits");
    let upload = tmp.path().join("uploads");
    for dir in [&root, &upload] {
        fs::create_dir(dir)?;
        store.add_as(dir, ProjectKind::Folder)?;
    }
    let root = orca_workspace::canonical_path(&root)?;
    let upload = orca_workspace::canonical_path(&upload)?;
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
            ("--create-files", &root),
            ("--upload-files", &upload),
        ],
    )?;
    let mut a = Peer::open(&link).await?;
    let mut b = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let old = format!("{}🦋{}가", "a".repeat(32767), "x".repeat(5 * 1024 * 1024));
    let new = format!(
        "{}📄{}한",
        "b".repeat(UPLOAD_CHUNK_BYTES - 1),
        "Y".repeat(100000)
    );
    let file = root.join("locked.txt");
    fs::write(&file, &old)?;
    let target = json!({"worktree":root,"relativePath":"locked.txt"});
    let digest = a.call("ruca.files.diskSignature", target.clone()).await?;
    assert_eq!(
        digest["result"],
        json!({"diskSignature":disk_signature(&old),"byteLength":old.len()}),
        "{digest}"
    );
    assert_eq!(
        phone.call("ruca.files.diskSignature", target).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        phone
            .call(
                "files.saveBegin",
                json!({"worktree":root,"relativePath":"locked.txt","totalBytes":0})
            )
            .await?["error"]["code"],
        "permission_denied"
    );
    let pre = |id: Value, signature: &str, missing: bool| json!({"saveId":id,"diskPrecondition":{"expectedSignature":signature,"requireLosslessUtf8":true,"allowMissing":missing}});
    let previous = disk_signature(&old);
    let id = stage(&mut a, &root, "locked.txt", new.as_bytes()).await?;
    assert_eq!(
        b.call("files.saveCommit", pre(id.clone(), &previous, false))
            .await?["error"]["code"],
        "unknown_save"
    );
    assert_eq!(
        a.call("files.saveCommit", pre(id, "stale", false)).await?["result"]["diskConflict"],
        "changed"
    );
    assert_eq!(fs::read(&file)?, old.as_bytes());
    let same = stage(&mut a, &root, "locked.txt", old.as_bytes()).await?;
    assert_eq!(
        a.call("files.saveCommit", pre(same, "stale", false))
            .await?["result"],
        json!({"ok":true,"unchanged":true})
    );
    let id = stage(&mut a, &root, "locked.txt", new.as_bytes()).await?;
    let save = a
        .call("files.saveCommit", pre(id, &previous, false))
        .await?;
    #[cfg(unix)]
    assert_eq!(save["result"], json!({"ok":true}), "{save}");
    if save["result"]["ok"] == true {
        assert_eq!(fs::read(&file)?, new.as_bytes());
    } else {
        assert_eq!(save["error"]["code"], "file_unavailable", "{save}");
        assert_eq!(fs::read(&file)?, old.as_bytes());
    }
    let id = stage(&mut a, &root, "locked.txt", b"bad\xff").await?;
    assert!(
        a.call("files.saveCommit", pre(id, &previous, false))
            .await?
            .get("error")
            .is_some()
    );
    let actual = fs::read_to_string(&file)?;
    let id = stage(&mut a, &root, "locked.txt", b"replacement").await?;
    fs::rename(&file, root.join("moved"))?;
    fs::write(&file, &actual)?;
    assert_eq!(
        a.call("files.saveCommit", pre(id, &disk_signature(&actual), false))
            .await?["result"]["diskConflict"],
        "changed"
    );
    let id = stage(&mut a, &root, "missing.txt", new.as_bytes()).await?;
    assert_eq!(
        a.call("files.saveCommit", pre(id, &previous, false))
            .await?["result"]["diskConflict"],
        "missing"
    );
    let id = stage(&mut a, &root, "missing.txt", new.as_bytes()).await?;
    assert_eq!(
        a.call("files.saveCommit", pre(id, &previous, true)).await?["result"]["ok"],
        true
    );
    assert_eq!(fs::read(root.join("missing.txt"))?, new.as_bytes());
    fs::write(upload.join("existing"), "unchanged")?;
    assert_eq!(
        a.call(
            "files.saveBegin",
            json!({"worktree":upload,"relativePath":"existing","totalBytes":1})
        )
        .await?["error"]["code"],
        "already_exists"
    );
    let id = stage(&mut a, &root, "locked.txt", b"revoked").await?;
    store.remove(&root)?;
    store.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        a.call("files.saveCommit", pre(id, &disk_signature(&actual), false))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(fs::read(&file)?, actual.as_bytes());
    Ok(())
}
