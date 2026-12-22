use super::{bots::result, peer::Peer, *};
use ruca_remote::{
    RuntimeRequest,
    restart_impact::{CAPABILITY, METHOD},
};
use ruca_transport::offer::ParsedOffer;
use serde_json::json;

async fn advertised(peer: &mut Peer) -> Result<bool> {
    let status = result(peer, "status.get", json!({})).await?;
    Ok(status["capabilities"]
        .as_array()
        .unwrap()
        .contains(&json!(CAPABILITY)))
}

#[tokio::test]
async fn only_an_explicit_runtime_grant_advertises_and_reads_impact() -> Result<()> {
    let home = tempdir()?;
    let denied = home.path().join("denied");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--share-host-diagnostics").arg("--share-activity");
    let _limited = start_command(cmd, home.path(), "127.0.0.1:0", &denied, None, &[])?;
    let mut guest = Peer::open(&denied).await?;
    assert!(!advertised(&mut guest).await?);
    assert_eq!(
        guest.call(METHOD, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    assert!(
        inspect(Offer::read_file(&denied)?, RuntimeRequest::RestartImpact)
            .await
            .is_err()
    );

    let link = home.path().join("link");
    let mobile = home.path().join("mobile");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--share-restart-impact");
    let _host = start_command(cmd, home.path(), "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut owner = Peer::open(&link).await?;
    assert!(advertised(&mut owner).await?);
    let mut phone = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert!(!advertised(&mut phone).await?);
    assert_eq!(
        phone.call(METHOD, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        owner.call(METHOD, json!({"restart":true})).await?["error"]["code"],
        "invalid_params"
    );
    let first = result(&mut owner, METHOD, json!({})).await?;
    assert_eq!(first["scope"], "thisHostProcess");
    assert_eq!(first["counts"]["otherAuthenticatedConnections"], 1);
    assert_eq!(
        first["counts"].get("reportedUnsavedWorkspaces"),
        Some(&Value::Null)
    );
    assert!(first.get("safeToRestart").is_none());
    let api = inspect(Offer::read_file(&link)?, RuntimeRequest::RestartImpact).await?;
    assert_eq!(api["result"]["counts"]["otherAuthenticatedConnections"], 2);
    assert_eq!(api["result"]["counts"]["inFlightRpcRequests"], 0);
    assert_eq!(
        owner.call("managedServer.status", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        owner.call("updater.download", json!({})).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn reports_transient_counts_without_names_and_releases_them_on_disconnect() -> Result<()> {
    let home = tempdir()?;
    let data = tempdir()?;
    let root = data.path().join("workspace-sentinel-741");
    fs::create_dir(&root)?;
    let project = Store::new(home.path().into()).add_as(&root, ProjectKind::Folder)?;
    let workspace = format!("{}::{}", project.runtime_id(), project.path.display());
    let chats = ruca_sessions::Store::at(home.path())?.chats()?;
    let chat = chats.create(&root, ruca_sessions::chat::Provider::Claude)?;
    let hash = format!("sha256:{}", "d".repeat(64));
    let link = home.path().join("runtime");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--share-restart-impact")
        .arg("--receive-clipboard-images")
        .arg("--receive-chat-attachments")
        .arg(chat.to_string())
        .arg("--install-skill")
        .arg(&root)
        .arg(&hash);
    let _host = start_command(
        cmd,
        home.path(),
        "127.0.0.1:0",
        &link,
        None,
        &[
            ("--upload-files", &root),
            ("--resumable-upload-files", &root),
            ("--share-cleanup-worktree", &root),
        ],
    )?;
    let mut viewer = Peer::open(&link).await?;
    let idle = result(&mut viewer, METHOD, json!({})).await?;
    assert!(
        idle["counts"].as_object().unwrap().values().all(|v| v == 0),
        "{idle}"
    );
    let mut worker = Peer::open(&link).await?;
    for reporter in ["editor-sentinel-611", "editor-sentinel-612"] {
        result(
            &mut worker,
            "workspaceCleanup.reportUnsavedEditors",
            json!({"reporterId":reporter,"worktreeIds":[workspace,workspace]}),
        )
        .await?;
    }
    let file = result(
        &mut worker,
        "files.uploadBegin",
        json!({"worktree":root,"relativePath":"save-sentinel-922","totalBytes":4}),
    )
    .await?;
    let attachment = result(
        &mut worker,
        "agentSessionAttachment.uploadStart",
        json!({"sessionId":chat,"name":"chat-sentinel-997.txt","byteLength":4}),
    )
    .await?;
    result(
        &mut worker,
        "skills.beginUpload",
        json!({"worktree":root,"hash":hash,"total":10}),
    )
    .await?;
    result(
        &mut worker,
        "clipboard.startImageUpload",
        json!({"expectedBase64Length":4}),
    )
    .await?;
    let temp = ".transfer-sentinel-642.orca-upload-x";
    result(
        &mut worker,
        "files.writeBase64Chunk",
        json!({
            "worktree":root,"relativePath":temp,"contentBase64":"YWJj","append":false
        }),
    )
    .await?;
    let sample = result(&mut viewer, METHOD, json!({})).await?;
    let counts = &sample["counts"];
    assert_eq!(counts["otherAuthenticatedConnections"], 1);
    assert_eq!(counts["reportedUnsavedWorkspaces"], 1);
    assert_eq!(counts["fileOrAttachmentSlotsInUse"], 2);
    assert_eq!(counts["unconfirmedChunkUploads"], 1);
    assert_eq!(counts["publishedChunkReceipts"], 0);
    assert_eq!(counts["stagedSkillBundles"], 1);
    assert_eq!(counts["clipboardUploadSlotsInUse"], 1);
    let text = sample.to_string();
    for hidden in [
        "sentinel-",
        &hash,
        &chat.to_string(),
        file["saveId"].as_str().unwrap(),
        attachment["uploadId"].as_str().unwrap(),
        "YWJj",
    ] {
        assert!(!text.contains(hidden), "{sample}");
    }
    assert!(!root.join("save-sentinel-922").exists());
    assert_eq!(chats.attachments(chat)?.len(), 1);
    result(
        &mut worker,
        "files.commitUpload",
        json!({
            "worktree":root,"tempRelativePath":temp,"finalRelativePath":"transfer-sentinel-642"
        }),
    )
    .await?;
    let published = result(&mut viewer, METHOD, json!({})).await?;
    assert_eq!(published["counts"]["unconfirmedChunkUploads"], 0);
    assert_eq!(published["counts"]["publishedChunkReceipts"], 1);
    drop(worker);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let report = result(&mut viewer, METHOD, json!({})).await?;
        if report == idle {
            break;
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "Transient counts survived disconnection: {report}"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(chats.attachments(chat)?.is_empty());
    assert!(!root.join("save-sentinel-922").exists());
    assert_eq!(fs::read(root.join("transfer-sentinel-642"))?, b"abc");
    Ok(())
}

#[tokio::test]
async fn host_owned_receipts_and_local_release_staging_survive_the_senders_disconnect() -> Result<()>
{
    use base64::engine::general_purpose::STANDARD;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use ruca_update::{Release, describe, sign};

    let temp = tempdir()?;
    let home = temp.path().join("profile");
    let root = temp.path().join("import-sentinel");
    fs::create_dir(&root)?;
    Store::new(home.clone()).add_as(&root, ProjectKind::Folder)?;
    let runtime = ruca_sessions::owner_directory(&temp.path().join("backend-sentinel"))?;
    let key = temp.path().join("publisher-sentinel.pub");
    let feed = temp.path().join("feed-sentinel.json");
    let mut seed = [0; 32];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut seed).unwrap();
    let signer = Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
    fs::write(&key, STANDARD.encode(signer.public_key().as_ref()))?;
    let target = ruca_update::target();
    let arch = target.replace("aarch64", "arm64").replace("x86_64", "x64");
    let suffix = if cfg!(windows) { "zip" } else { "tar.gz" };
    let file = temp
        .path()
        .join(format!("ruca-backend-0.1.0-{arch}.{suffix}"));
    fs::write(&file, b"local test bytes only")?;
    fs::write(
        &feed,
        sign(
            &Release {
                version: "0.1.0".parse()?,
                artifacts: std::collections::BTreeMap::from([(target, describe(&file)?)]),
            },
            &signer,
        )?,
    )?;
    let link = home.join("link");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--share-restart-impact")
        .arg("--share-managed-runtime")
        .arg(&runtime)
        .arg("--offer-managed-release")
        .arg(&feed)
        .arg(&key);
    let _host = start_command(
        cmd,
        &home,
        "127.0.0.1:0",
        &link,
        None,
        &[
            ("--create-files", &root),
            ("--resumable-upload-files", &root),
        ],
    )?;
    let mut sender = Peer::open(&link).await?;
    let offer = result(&mut sender, "updater.check", json!({})).await?;
    let approval = json!({"approval":offer["approval"]});
    result(&mut sender, "updater.download", approval.clone()).await?;
    let proof = "e".repeat(64);
    let folder = json!({"worktree":root,"relativePath":"folder-sentinel","folderRoot":"folder-sentinel","folderProof":proof});
    result(&mut sender, "files.createDirNoClobber", folder.clone()).await?;
    drop(sender);
    let mut reader = Peer::open(&link).await?;
    let report = result(&mut reader, METHOD, json!({})).await?;
    assert_eq!(report["counts"]["folderImportReceipts"], 1);
    assert_eq!(report["counts"]["stagedBackendReleases"], 1);
    assert_eq!(report["counts"]["unconfirmedChunkUploads"], 0);
    for hidden in ["sentinel", &proof, offer["approval"].as_str().unwrap()] {
        assert!(!report.to_string().contains(hidden), "{report}");
    }
    assert_eq!(
        result(&mut reader, "files.createDirNoClobber", folder).await?["resumed"],
        true
    );
    assert_eq!(
        result(&mut reader, "updater.getStatus", json!({})).await?["staged"],
        true
    );
    assert_eq!(
        reader.call("managedRuntime.install", approval).await?["error"]["code"],
        "permission_denied"
    );
    assert!(!runtime.join("runtime.json").exists());
    Ok(())
}
