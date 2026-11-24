use super::{peer::Peer, *};
use base64::engine::general_purpose::STANDARD;
use orca_transport::offer::ParsedOffer;
use serde_json::json;

const METHOD: &str = "files.readChatImage";

#[tokio::test]
async fn chat_image_paired_formats_budget_and_worktree_boundaries() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("home");
    let work = tmp.path().join("work");
    let plain = tmp.path().join("plain");
    let nested = work.join("nested");
    let stage = work.join("relocated");
    for dir in [&home, &nested, &stage, &work.join(".git"), &plain] {
        fs::create_dir_all(dir)?;
    }
    let store = Store::new(home.clone());
    for path in [&work, &plain, &nested] {
        store.add_as(path, ProjectKind::Folder)?;
    }
    let runtime = home.join("runtime");
    let mobile = home.join("mobile");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        false,
        &[("--share-files", &plain), ("--share-binary-files", &work)],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let mut phone = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let p = |s: &str| json!({"worktree":work,"path":s});
    let status = peer.call(Query::Status.method(), json!({})).await?;
    assert!(
        status["result"]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&METHOD.into())
    );
    assert_eq!(
        phone.call(METHOD, p("named.PNG")).await?["error"]["code"],
        "permission_denied"
    );
    for (name, mime, bytes) in [
        (
            "extensionless",
            "image/png",
            b"\x89PNG\r\n\x1a\n".as_slice(),
        ),
        (".photo", "image/jpeg", b"\xff\xd8\xff\0".as_slice()),
        ("gif87", "image/gif", b"GIF87a".as_slice()),
        ("gif89", "image/gif", b"GIF89a\0".as_slice()),
        ("webp", "image/webp", b"RIFF\0\0\0\0WEBP".as_slice()),
        ("named.PNG", "image/png", b"named raw bytes".as_slice()),
        ("named.JpEg", "image/jpeg", b"".as_slice()),
        ("named.avif", "image/avif", b"avif".as_slice()),
        ("unicode-그림.svg", "image/svg+xml", b"<svg/>".as_slice()),
        ("named.ico", "image/x-icon", b"icon".as_slice()),
        ("named.bmp", "image/bmp", b"bmp".as_slice()),
    ] {
        fs::write(work.join(name), bytes)?;
        let path = work.join(name);
        for input in [name, path.to_str().unwrap()] {
            let out = peer.call(METHOD, p(input)).await?;
            assert_eq!(
                out["result"],
                json!({"content":STANDARD.encode(bytes),"isBinary":true,"isImage":true,"mimeType":mime}),
                "{out}"
            );
        }
    }
    for (name, data) in [
        ("truncated", b"\x89PNG".as_slice()),
        ("false-webp", b"RIFF1234WEB".as_slice()),
        ("other.txt", b"GIF89a".as_slice()),
        ("doc.pdf", b"%PDF".as_slice()),
    ] {
        fs::write(work.join(name), data)?;
        assert_eq!(
            peer.call(METHOD, p(name)).await?["error"]["code"],
            "not_an_image",
            "{name}"
        );
    }
    for path in [
        plain.join("private.png"),
        nested.join("private.png"),
        home.join("private.png"),
        stage.join("private.png"),
        work.join(".git/private.png"),
    ] {
        fs::write(path, b"confidential-fixture")?;
    }
    fs::write(stage.join(".orca-create-stage-payload"), b"")?;
    fs::hard_link(plain.join("private.png"), work.join("linked.png"))?;
    #[cfg(unix)]
    for (target, link) in [
        (plain.clone(), work.join("dir-link")),
        (plain.join("private.png"), work.join("file-link.png")),
    ] {
        std::os::unix::fs::symlink(target, link)?;
    }
    for bad in [
        "nested/private.png",
        "../plain/private.png",
        "linked.png",
        "dir-link/private.png",
        "file-link.png",
        "missing.png",
        "relocated/private.png",
        ".git/private.png",
        "",
        r"\\wsl$\stopped\private.png",
        "/a/foreign/image.png",
        plain.join("private.png").to_str().unwrap(),
        home.join("private.png").to_str().unwrap(),
    ] {
        let out = peer.call(METHOD, p(bad)).await?;
        assert!(
            out["error"].is_object() && out.get("result").is_none(),
            "{bad}: {out}"
        );
    }
    for bad in [
        json!({"worktree":plain,"path":"private.png"}),
        json!({"worktree":work,"relativePath":"named.PNG"}),
        json!({"worktree":work,"path":"named.PNG","followSymlinks":false}),
    ] {
        assert!(peer.call(METHOD, bad).await?["error"].is_object());
    }
    let id = r#"escaped"request"#;
    let skeleton =
        br#"{"content":"","isBinary":true,"isImage":true,"mimeType":"application/octet-stream"}"#;
    let limit = (4 * 1024 * 1024 - 4096 - skeleton.len() - serde_json::to_vec(id)?.len()) / 4 * 3;
    let large = fs::File::create(work.join("budget.png"))?;
    large.set_len(limit as u64)?;
    peer.send(id, METHOD, p("budget.png")).await?;
    let boundary = peer.recv().await?;
    assert_eq!(
        boundary["result"]["content"].as_str().unwrap().len(),
        limit.div_ceil(3) * 4
    );
    large.set_len(limit as u64 + 1)?;
    peer.send(id, METHOD, p("budget.png")).await?;
    assert_eq!(peer.recv().await?["error"]["code"], "file_too_large");
    store.remove(&work)?;
    assert_eq!(
        peer.call(METHOD, p("named.PNG")).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
