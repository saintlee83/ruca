use super::{peer::Peer, *};
use base64::engine::general_purpose::STANDARD;
use orca_transport::offer::ParsedOffer;
use serde_json::json;

#[tokio::test]
async fn explorer_preview_returns_original_bytes_or_text_only_in_the_binary_share() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let work = tmp.path().join("work");
    let plain = tmp.path().join("plain");
    let nested = work.join("nested");
    for path in [&home, &nested, &plain, &work.join(".git")] {
        fs::create_dir_all(path)?;
    }
    let store = Store::new(home.clone());
    for path in [&work, &plain, &nested] {
        store.add_as(path, ProjectKind::Folder)?;
    }
    let link = home.join("runtime");
    let mobile = home.join("mobile");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[("--share-files", &plain), ("--share-binary-files", &work)],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let method = "files.readPreview";
    let p = |path: &str| json!({"worktree":work,"relativePath":path});
    assert!(
        peer.call(Query::Status.method(), json!({})).await?["result"]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&method.into())
    );
    assert_eq!(
        phone.call(method, p("x.svg")).await?["error"]["code"],
        "permission_denied"
    );
    for (name, mime) in [
        ("chart.PNG", "image/png"),
        ("scan.JPEG", "image/jpeg"),
        ("사진.aViF", "image/avif"),
        ("note.svg", "image/svg+xml"),
        ("empty.PdF", "application/pdf"),
    ] {
        let bytes = if name == "empty.PdF" {
            &[][..]
        } else {
            &[0, 0xff, 3][..]
        };
        fs::write(work.join(name), bytes)?;
        assert_eq!(
            peer.call(method, p(name)).await?["result"],
            json!({"content":STANDARD.encode(bytes),"isBinary":true,"isImage":true,"mimeType":mime})
        );
    }
    for (name, bytes, expected) in [
        (
            "font.woff",
            b"font text".as_slice(),
            json!({"content":"font text","isBinary":false}),
        ),
        (
            "video.mp4",
            b"video\0raw".as_slice(),
            json!({"content":"","isBinary":true}),
        ),
        (
            "encoded.txt",
            b"ok\xff".as_slice(),
            json!({"content":"ok�","isBinary":false}),
        ),
        (
            "extensionless",
            b"GIF89a".as_slice(),
            json!({"content":"GIF89a","isBinary":false}),
        ),
    ] {
        fs::write(work.join(name), bytes)?;
        assert_eq!(peer.call(method, p(name)).await?["result"], expected);
    }
    let data = vec![b'x'; 512 * 1024];
    let mut text = data.clone();
    text[8192] = 0;
    fs::write(work.join("limit.txt"), &text)?;
    assert_eq!(
        peer.call(method, p("limit.txt")).await?["result"],
        json!({"content":String::from_utf8(text)?,"isBinary":false})
    );
    fs::write(work.join("limit.txt"), [data.as_slice(), b"z"].concat())?;
    assert_eq!(
        peer.call(method, p("limit.txt")).await?["error"]["code"],
        "file_too_large"
    );
    let id = r#"escaped"preview"#;
    let empty =
        br#"{"content":"","isBinary":true,"isImage":true,"mimeType":"application/octet-stream"}"#;
    let limit = (4 * 1024 * 1024 - 4096 - empty.len() - serde_json::to_vec(id)?.len()) / 4 * 3;
    let pdf = fs::File::create(work.join("limit.pdf"))?;
    pdf.set_len(limit as u64)?;
    peer.send(id, method, p("limit.pdf")).await?;
    assert_eq!(
        peer.recv().await?["result"]["content"]
            .as_str()
            .unwrap()
            .len(),
        limit.div_ceil(3) * 4
    );
    pdf.set_len(limit as u64 + 1)?;
    peer.send(id, method, p("limit.pdf")).await?;
    assert_eq!(peer.recv().await?["error"]["code"], "file_too_large");
    for path in [
        plain.join("secret"),
        nested.join("secret"),
        work.join(".git/secret"),
    ] {
        fs::write(path, b"outside grant")?;
    }
    fs::hard_link(plain.join("secret"), work.join("hard.pdf"))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(plain.join("secret"), work.join("alias.pdf"))?;
    for path in [
        "../plain/secret",
        "nested/secret",
        ".git/secret",
        "hard.pdf",
        "alias.pdf",
        ".",
        "/absolute",
        r"\\wsl$\stopped\secret",
    ] {
        assert!(
            peer.call(method, p(path)).await?["error"].is_object(),
            "{path}"
        );
    }
    assert_eq!(
        peer.call(method, json!({"worktree":plain,"relativePath":"secret"}))
            .await?["error"]["code"],
        "permission_denied"
    );
    assert!(
        peer.call(
            method,
            json!({"worktree":work,"relativePath":"scan.JPEG","entryRelativePath":"scan.JPEG"})
        )
        .await?["error"]
            .is_object()
    );
    store.remove(&work)?;
    assert_eq!(
        peer.call(method, p("scan.JPEG")).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
