use super::{peer::Peer, *};
use ruca_transport::offer::ParsedOffer;
use serde_json::json;
#[tokio::test]
async fn folder_receipts_require_both_grants_and_pin_every_created_directory() -> Result<()> {
    let home = tempdir()?;
    let data = tempdir()?;
    let root = data.path().join("root");
    let foreign = data.path().join("foreign");
    let store = Store::new(home.path().into());
    for p in [&root, &foreign] {
        fs::create_dir(p)?;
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
            ("--create-files", &root),
            ("--resumable-upload-files", &root),
            ("--create-files", &foreign),
        ],
    )?;
    let mut peer = Peer::open(&link).await?;
    let proof = "d".repeat(64);
    let mk = |path: &str| json!({"worktree":root,"relativePath":path,"folderRoot":"chosen","folderProof":proof});
    let method = "files.createDirNoClobber";
    let mut wrong = mk("chosen");
    wrong["worktree"] = json!(foreign);
    assert_eq!(peer.call(method, wrong).await?["ok"], false);
    let mut check = mk("chosen");
    check["verifyOnly"] = true.into();
    assert_eq!(peer.call(method, check).await?["ok"], false);
    assert!(!root.join("chosen").exists());
    let mut device = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(device.call(method, mk("chosen")).await?["ok"], false);
    assert_eq!(
        peer.call(method, mk("chosen")).await?["result"]["resumed"],
        false
    );
    drop(peer);
    let mut peer = Peer::open(&link).await?;
    assert_eq!(
        peer.call(method, mk("chosen")).await?["result"]["resumed"],
        true
    );
    assert_eq!(
        peer.call(method, mk("chosen/nested")).await?["result"]["resumed"],
        false
    );
    let mut other = mk("chosen/foreign-proof");
    other["folderProof"] = "e".repeat(64).into();
    assert_eq!(peer.call(method, other).await?["ok"], false);
    let tmp = "chosen/nested/.data.orca-upload-k";
    let chunk = json!({"worktree":root,"relativePath":tmp,"folderRoot":"chosen","folderProof":proof,"resumeProof":"a".repeat(64),"offset":0,"append":false,"totalBytes":1,"sha256":"2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881","contentBase64":"eA=="});
    assert_eq!(
        peer.call("files.writeBase64Chunk", chunk.clone()).await?["result"]["ok"],
        true
    );
    // The connection may disappear in the middle of a file as well as between directories.
    let mut interrupted = chunk.clone();
    interrupted["relativePath"] = "chosen/nested/.resumed.orca-upload-2".into();
    interrupted["totalBytes"] = 2.into();
    interrupted["sha256"] =
        "769a4e6d0003189c7e96c5d9b7e810a0d11c3a12832527ec94b0f86d277f51ca".into();
    assert_eq!(
        peer.call("files.writeBase64Chunk", interrupted.clone())
            .await?["ok"],
        true
    );
    drop(peer);
    let mut peer = Peer::open(&link).await?;
    let mut status = interrupted.clone();
    for key in ["offset", "append", "contentBase64"] {
        status.as_object_mut().unwrap().remove(key);
    }
    let prefix = peer
        .call("ruca.files.uploadProgress", status.clone())
        .await?;
    assert_eq!(prefix["result"]["bytesReceived"], 1);
    assert_eq!(prefix["result"]["sha256"], chunk["sha256"]);
    interrupted["offset"] = 1.into();
    interrupted["append"] = true.into();
    interrupted["contentBase64"] = "eQ==".into();
    assert_eq!(
        peer.call("files.writeBase64Chunk", interrupted).await?["ok"],
        true
    );
    let saved = status.as_object_mut().unwrap();
    let temp = saved.remove("relativePath").unwrap();
    saved.insert("tempRelativePath".into(), temp);
    saved.insert("finalRelativePath".into(), "chosen/nested/resumed".into());
    let commit = "files.commitUpload";
    assert_eq!(
        peer.call(commit, status.clone()).await?["result"]["ok"],
        true
    );
    let chosen = root.join("chosen");
    let nested = chosen.join("nested");
    let resumed = nested.join("resumed");
    let parked = root.join("published");
    let original = root.join("original");
    let moved = root.join("moved");
    assert_eq!(fs::read(&resumed)?, b"xy");

    // The receipt keeps the published file open. Windows permits moving that file
    // itself, but blocks renaming a directory containing an open descendant.
    // Put the very same file under the substitute so only the parent differs.
    fs::rename(&resumed, &parked)?;
    fs::rename(&nested, &original)?;
    fs::create_dir(&nested)?;
    fs::rename(&parked, &resumed)?;
    assert_eq!(
        peer.call(commit, status.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(method, mk("chosen/nested/new")).await?["ok"],
        false
    );
    let mut progress = chunk.clone();
    for k in ["offset", "append", "contentBase64"] {
        progress.as_object_mut().unwrap().remove(k);
    }
    assert_eq!(
        peer.call("ruca.files.uploadProgress", progress.clone())
            .await?["ok"],
        false
    );
    assert!(!root.join("chosen/nested/new").exists() && !root.join("chosen/nested/data").exists());

    // Now only the outer directory changes. Even the original nested directory
    // and published file cannot authorize a path through the new parent.
    fs::rename(&resumed, &parked)?;
    fs::remove_dir(&nested)?;
    fs::rename(&chosen, &moved)?;
    fs::create_dir(&chosen)?;
    fs::rename(&original, &nested)?;
    fs::rename(&parked, &resumed)?;
    assert_eq!(peer.call(method, mk("chosen")).await?["ok"], false);
    assert_eq!(peer.call(method, mk("chosen/new")).await?["ok"], false);
    assert!(!root.join("chosen/new").exists());
    assert_eq!(
        peer.call(commit, status.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call("ruca.files.uploadProgress", progress.clone())
            .await?["ok"],
        false
    );

    // Both receipts work again after restoring every original object.
    fs::rename(&resumed, &parked)?;
    fs::rename(&nested, &original)?;
    fs::remove_dir(&chosen)?;
    fs::rename(&moved, &chosen)?;
    fs::rename(&original, &nested)?;
    fs::rename(&parked, &resumed)?;
    assert_eq!(peer.call(commit, status).await?["result"]["ok"], true);
    assert_eq!(fs::read(&resumed)?, b"xy");
    let staged = peer.call("ruca.files.uploadProgress", progress).await?;
    assert_eq!(staged["result"]["state"], "receiving");
    assert_eq!(staged["result"]["bytesReceived"], 1);
    Ok(())
}
