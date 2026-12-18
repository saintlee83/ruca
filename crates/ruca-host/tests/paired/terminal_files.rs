use super::{peer::Peer, *};
use ruca_sessions::{Session, Store as Sessions};
use serde_json::{Value, json};

struct Running(Session);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.stop();
    }
}
#[tokio::test]
async fn terminal_links_require_the_printed_file_live_incarnation_peer_and_unchanged_bytes()
-> Result<()> {
    let tmp = tempdir()?;
    let temp = tmp.path().canonicalize()?;
    let root = temp.join("checkout");
    let outside = temp.join("external");
    let home = temp.join("profile");
    for p in [&root, &outside, &home] {
        fs::create_dir(p)?;
    }
    let catalog = Store::new(home.clone());
    catalog.add_as(&root, ProjectKind::Folder)?;
    let sessions = Sessions::at(&home)?;
    let pdf = outside.join("문서.pdf");
    let text = outside.join("notes.txt");
    let other = outside.join("another.txt");
    let silent = outside.join("silent.txt");
    fs::write(&pdf, b"%PDF\0bytes")?;
    fs::write(&text, "notes")?;
    fs::write(&other, "other")?;
    fs::write(&silent, "never printed")?;
    fs::write(root.join("local.txt"), "local")?;
    let spawn = |links: &[&Path]| -> Result<Running> {
        let mut argv = vec![
            "/bin/sh".into(),
            "-c".into(),
            r#"printf '%s\n' "$@"; exec sleep 110"#.into(),
            "fixture".into(),
        ];
        argv.extend(links.iter().map(|p| p.as_os_str().to_owned()));
        Ok(Running(sessions.start(
            &root,
            &argv,
            &std::env::current_exe()?,
        )?))
    };
    let a = spawn(&[&pdf, &text, Path::new("local.txt"), &other])?;
    let b = spawn(&[&other, &pdf])?;
    let sid = a.0.id();
    let second = b.0.id();
    let link = home.join("runtime");
    let mobile = home.join("mobile");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--share-terminals")
        .arg(&root)
        .arg("--share-binary-files")
        .arg(&root);
    for (pty, path) in [
        (sid, &pdf),
        (sid, &text),
        (sid, &silent),
        (sid, &root.join("local.txt")),
        (second, &other),
    ] {
        cmd.arg("--share-terminal-file")
            .arg(&root)
            .arg(pty.to_string())
            .arg(path);
    }
    let _host = start_command(cmd, &home, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut peer = Peer::open(&link).await?;
    let mut neighbor = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert!(
        peer.call(Query::Status.method(), json!({})).await?["result"]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!(ruca_transport::catalog::APPROVED_TERMINAL_LINKS))
    );
    let resolve = "files.resolveTerminalPath";
    let request = |pty, path: &Path| json!({"worktree":root,"terminal":pty,"pathText":path});
    let file = |response: &Value, path: &Path| json!({"worktree":root,"grantId":response["result"]["openTarget"]["grantId"],"absolutePath":path});
    let pdf_link = peer.call(resolve, request(sid, &pdf)).await?;
    let target = &pdf_link["result"]["openTarget"];
    assert_eq!(target["kind"], "absolute-file", "{pdf_link}");
    assert_eq!(target["byteLength"], 10);
    assert_eq!(target["readOnly"], true);
    assert_eq!(target["binary"], true);
    let pdf_grant = file(&pdf_link, &pdf);
    let local = peer
        .call(resolve, request(sid, Path::new("local.txt")))
        .await?;
    assert_eq!(
        local["result"]["openTarget"],
        json!({"kind":"worktree-file","provider":"local","relativePath":"local.txt","absolutePath":root.join("local.txt")})
    );
    let preview = "files.readTerminalArtifactPreview";
    assert_eq!(
        peer.call(preview, pdf_grant.clone()).await?["result"],
        json!({"content":"JVBERgBieXRlcw==","isBinary":true,"isImage":true,"mimeType":"application/pdf"})
    );
    let stat = peer
        .call("files.statTerminalArtifact", pdf_grant.clone())
        .await?;
    assert_eq!(stat["result"]["size"], 10);
    for name in ["mtime", "ctime"] {
        assert!(stat["result"][name].is_number());
    }
    let mut range = pdf_grant.clone();
    range["offset"] = 5.into();
    range["length"] = 3.into();
    assert_eq!(
        peer.call("files.readTerminalArtifactChunk", range).await?["result"],
        json!({"contentBase64":"Ynl0","bytesRead":3,"eof":false})
    );
    assert_eq!(
        peer.call("files.readTerminalArtifact", pdf_grant.clone())
            .await?["error"]["code"],
        "binary_file"
    );
    for (pty, path) in [(second, &pdf), (sid, &other), (sid, &silent)] {
        assert_eq!(
            peer.call(resolve, request(pty, path)).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        phone.call(resolve, request(sid, &pdf)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        neighbor.call(preview, pdf_grant.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let text_link = peer.call(resolve, request(sid, &text)).await?;
    let text_grant = file(&text_link, &text);
    assert_eq!(
        peer.call("files.readTerminalArtifact", text_grant.clone())
            .await?["result"],
        json!({"worktree":pdf_link["result"]["worktree"],"relativePath":text,"content":"notes","truncated":false,"byteLength":5})
    );
    assert_eq!(
        peer.call(preview, file(&pdf_link, &text)).await?["error"]["code"],
        "permission_denied"
    );
    fs::write(&text, "other")?;
    assert_eq!(
        peer.call(preview, text_grant).await?["error"]["code"],
        "terminal_file_grant_stale"
    );
    let second_link = peer.call(resolve, request(second, &other)).await?;
    let another = file(&second_link, &other);
    fs::rename(&other, outside.join("moved.txt"))?;
    fs::write(&other, "other")?;
    assert_eq!(
        peer.call(preview, another).await?["error"]["code"],
        "terminal_file_grant_stale"
    );
    a.0.stop()?;
    a.0.wait_stopped(Instant::now() + Duration::from_secs(5))?;
    assert_eq!(
        peer.call(preview, pdf_grant.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let replacement = spawn(&[&pdf])?;
    assert_eq!(
        peer.call(resolve, request(replacement.0.id(), &pdf))
            .await?["error"]["code"],
        "permission_denied"
    );
    catalog.remove(&root)?;
    catalog.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(resolve, request(second, &other)).await?["error"]["code"],
        "permission_denied"
    );
    drop(peer);
    assert_eq!(
        Peer::open(&link).await?.call(preview, pdf_grant).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn text_replacements_require_a_live_write_grant_and_original_digest() -> Result<()> {
    use ruca_remote::RuntimeRequest;
    let tmp = tempdir()?;
    let dir = tmp.path().canonicalize()?;
    let home = dir.join("home");
    let root = dir.join("project");
    let out = dir.join("reports");
    fs::create_dir(&out)?;
    fs::create_dir(&root)?;
    Store::new(home.clone()).add_as(&root, ProjectKind::Folder)?;
    let writable = out.join("edit.md");
    let concurrent = out.join("changed.md");
    let readonly = out.join("read.txt");
    let local = root.join("local.txt");
    for path in [&writable, &concurrent, &readonly, &local] {
        fs::write(path, b"reviewed")?;
    }
    let session = Running(Sessions::at(&home)?.start(
        &root,
        &[
            "/bin/sh".into(),
            "-c".into(),
            r#"printf '%s\n' "$@"; exec sleep 110"#.into(),
            "links".into(),
            writable.clone().into(),
            concurrent.clone().into(),
            readonly.clone().into(),
            "local.txt".into(),
        ],
        &std::env::current_exe()?,
    )?);
    let id = session.0.id();
    let runtime = home.join("runtime");
    let phone = home.join("mobile");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--share-terminals").arg(&root);
    for path in [&writable, &concurrent, &local] {
        command
            .arg("--edit-terminal-file")
            .arg(&root)
            .arg(id.to_string())
            .arg(path);
    }
    command
        .arg("--share-terminal-file")
        .arg(&root)
        .arg(id.to_string())
        .arg(&readonly);
    let _host = start_command(command, &home, "127.0.0.1:0", &runtime, Some(&phone), &[])?;
    let mut peer = Peer::open(&runtime).await?;
    let mut other = Peer::open(&runtime).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(phone)?, "mobile")?,
        false,
    )
    .await?;
    let params = |path: &Path| json!({"worktree":root,"terminal":id,"pathText":path});
    let resolve = "files.resolveTerminalPath";
    let write = "files.writeTerminalArtifact";
    let edit = |value: &Value| {
        let open = &value["result"]["openTarget"];
        json!({"worktree":root,"grantId":open["grantId"],"absolutePath":open["absolutePath"],"expectedSha256":open["sha256"],"content":"updated"})
    };
    let found = peer.call(resolve, params(&writable)).await?;
    assert_eq!(found["result"]["openTarget"]["readOnly"], false, "{found}");
    let expected = found["result"]["openTarget"]["sha256"]
        .as_str()
        .unwrap()
        .to_owned();
    let request = edit(&found);
    assert_eq!(
        other.call(write, request.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        phone.call(write, request.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let read = peer.call(resolve, params(&readonly)).await?;
    assert_eq!(
        peer.call(write, edit(&read)).await?["error"]["code"],
        "permission_denied"
    );
    let mut wrong = request.clone();
    wrong["expectedSha256"] = json!("a".repeat(64));
    assert_eq!(
        peer.call(write, wrong).await?["error"]["code"],
        "terminal_file_grant_stale"
    );
    assert_eq!(fs::read(&writable)?, b"reviewed");
    let changed = peer.call(resolve, params(&concurrent)).await?;
    fs::write(&concurrent, b"external")?;
    assert_eq!(
        peer.call(write, edit(&changed)).await?["error"]["code"],
        "terminal_file_grant_stale"
    );
    assert_eq!(fs::read(&concurrent)?, b"external");
    let content = "한".repeat(40_000);
    let client = RuntimeRequest::TerminalFileWrite {
        worktree: root.to_string_lossy().into_owned(),
        terminal: id,
        path: writable.to_string_lossy().into_owned(),
        expected_sha256: expected,
        content: content.clone(),
    };
    let saved = inspect(Offer::read_file(&runtime)?, client).await?;
    assert_eq!(saved["result"]["ok"], true, "{saved}");
    assert_eq!(fs::read_to_string(&writable)?, content);
    assert_eq!(
        peer.call(write, request).await?["error"]["code"],
        "terminal_file_grant_stale"
    );
    assert_eq!(
        peer.call(resolve, params(&writable)).await?["error"]["code"],
        "terminal_file_grant_stale"
    );
    let local_edit = peer.call(resolve, params(Path::new("local.txt"))).await?;
    assert_eq!(local_edit["result"]["openTarget"]["readOnly"], false);
    session.0.stop()?;
    session
        .0
        .wait_stopped(Instant::now() + Duration::from_secs(5))?;
    assert_eq!(
        peer.call(write, edit(&local_edit)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(fs::read(&local)?, b"reviewed");
    assert_eq!(fs::read(&readonly)?, b"reviewed");
    Ok(())
}
