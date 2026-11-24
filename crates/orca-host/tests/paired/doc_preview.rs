use super::{peer::Peer, *};
use orca_transport::offer::ParsedOffer;
use serde_json::json;

const WHOLE: &str = "files.readDocPreview";
const PAGE: &str = "files.readDocPreviewChunk";

#[tokio::test]
async fn doc_preview_paired_authority_byte_limits_and_versions() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("home");
    let work = tmp.path().join("work");
    let assets = work.join("assets");
    let nested = work.join("nested");
    let plain = tmp.path().join("text-only");
    let other = tmp.path().join("unshared");
    for dir in [&home, &assets, &nested, &work.join(".git"), &plain, &other] {
        fs::create_dir_all(dir)?;
    }
    let stage = work.join("disguised-stage");
    fs::create_dir(&stage)?;
    fs::write(stage.join(".orca-create-stage-payload"), b"private")?;
    fs::write(stage.join("unrelated"), b"private")?;
    let store = Store::new(home.clone());
    for dir in [&work, &plain, &nested, &other] {
        store.add_as(dir, ProjectKind::Folder)?;
    }
    fs::write(work.join("entry.md"), "본문 🚀")?;
    fs::write(assets.join("그림.PNG"), b"AB\0C")?;
    fs::write(work.join("unknown"), b"AB\0C")?;
    fs::write(work.join("broken-utf8"), [0xff])?;
    fs::write(nested.join("private"), b"private")?;
    fs::write(work.join(".git/config"), b"private")?;
    fs::write(other.join("hidden"), b"hidden")?;
    fs::hard_link(other.join("hidden"), assets.join("linked"))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&other, assets.join("alias"))?;
    for (name, size) in [
        ("whole.txt", 524_289),
        ("whole.pdf", 4_000_000),
        ("pages.txt", 10 * 1024 * 1024 + 1),
        ("pages.png", 50 * 1024 * 1024 + 1),
        ("pages.mp4", 50 * 1024 * 1024 + 1),
    ] {
        fs::File::create(work.join(name))?.set_len(size)?;
    }
    let runtime = home.join("runtime");
    let mobile_link = home.join("mobile");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile_link),
        false,
        &[("--share-files", &plain), ("--share-binary-files", &work)],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let mut mobile = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile_link)?, "mobile")?,
        false,
    )
    .await?;
    let params = |path: &str, implicit: Option<&str>, roots: &[&str]| {
        json!({"worktree":work,"entryRelativePath":"entry.md","relativePath":path,
        "implicitRootRelativePath":implicit,"authorizedRootRelativePaths":roots})
    };
    let page = |mut p: Value, offset: u64, length: u64, media: bool| {
        p["offset"] = offset.into();
        p["length"] = length.into();
        p["media"] = media.into();
        p
    };
    for (method, args) in [
        (WHOLE, params("entry.md", None, &[])),
        (PAGE, page(params("entry.md", None, &[]), 0, 1, false)),
    ] {
        assert_eq!(
            mobile.call(method, args.clone()).await?["error"]["code"],
            "permission_denied"
        );
        for denied in [&plain, &other] {
            let mut foreign = args.clone();
            foreign["worktree"] = json!(denied);
            assert_eq!(
                peer.call(method, foreign).await?["error"]["code"],
                "permission_denied"
            );
        }
    }
    let text = peer.call(WHOLE, params("entry.md", None, &[])).await?;
    assert_eq!(
        text["result"],
        json!({"content":"본문 🚀","isBinary":false})
    );
    let image = "assets/그림.PNG";
    for p in [
        params(image, Some("assets"), &[]),
        params(image, None, &["assets"]),
        params(image, None, &[image]),
        params(image, None, &[""]),
    ] {
        assert_eq!(
            peer.call(WHOLE, p).await?["result"],
            json!({"content":"QUIAQw==","isBinary":true,"mimeType":"image/png"})
        );
    }
    for p in [
        params(image, Some(""), &[]),
        params(image, Some("."), &[]),
        params(image, None, &["entry.md"]),
    ] {
        assert_eq!(
            peer.call(WHOLE, p).await?["error"]["code"],
            "doc_preview_path_unauthorized"
        );
    }
    for bad in [
        "../unshared/hidden",
        "/etc/passwd",
        "C:\\external",
        "nested/private",
        "disguised-stage/unrelated",
        ".orca-create-stage-any/file",
        ".git/config",
        "assets/linked",
        "assets/alias/hidden",
    ] {
        assert!(
            peer.call(WHOLE, params(bad, None, &["."])).await?["error"].is_object(),
            "{bad}"
        );
    }
    for p in [
        params(image, None, &["assets", "nested"]),
        params("entry.md", None, &["../unshared"]),
        params("entry.md", None, &vec!["assets"; 65]),
    ] {
        assert!(peer.call(WHOLE, p).await?["error"].is_object());
    }
    let mut bad_entry = params(image, Some("assets"), &[]);
    bad_entry["entryRelativePath"] = json!("assets/linked");
    assert!(peer.call(WHOLE, bad_entry).await?["error"].is_object());
    assert_eq!(
        peer.call(WHOLE, params("unknown", None, &["unknown"]))
            .await?["result"],
        json!({"content":"","isBinary":true})
    );
    assert_eq!(
        peer.call(WHOLE, params("broken-utf8", None, &["broken-utf8"]))
            .await?["result"],
        json!({"content":"�","isBinary":false})
    );

    let before = peer
        .call(PAGE, page(params(image, Some("assets"), &[]), 1, 2, false))
        .await?;
    let r = &before["result"];
    assert_eq!(r["contentBase64"], "QgA=");
    assert_eq!(
        (
            r["bytesRead"].as_u64(),
            r["size"].as_u64(),
            r["eof"].as_bool()
        ),
        (Some(2), Some(4), Some(false))
    );
    assert_eq!(r["mimeType"], "image/png");
    assert!(r["mtimeMs"].is_number() && r["ctimeMs"].is_number());
    let eof = peer
        .call(
            PAGE,
            page(params(image, Some("assets"), &[]), (1 << 53) - 1, 1, false),
        )
        .await?;
    assert_eq!(eof["result"]["contentBase64"], "");
    assert_eq!(eof["result"]["eof"], true);
    assert_eq!(eof["result"]["ctimeMs"], r["ctimeMs"]);
    fs::write(work.join(image), b"WXYZ")?;
    let fixed = std::time::UNIX_EPOCH + Duration::from_secs(1_650_000_000);
    fs::OpenOptions::new()
        .write(true)
        .open(work.join(image))?
        .set_modified(fixed)?;
    let after = peer
        .call(PAGE, page(params(image, None, &[image]), 0, 4, false))
        .await?;
    assert_eq!(after["result"]["size"], r["size"]);
    assert_eq!(
        after["result"]["mtimeMs"].as_f64(),
        Some(1_650_000_000_000.0)
    );
    assert_eq!(after["result"]["contentBase64"], "V1hZWg==");
    for (offset, length) in [(0, 0), (0, 524_289), (1 << 53, 1), ((1 << 53) - 1, 2)] {
        assert_eq!(
            peer.call(
                PAGE,
                page(params(image, Some("assets"), &[]), offset, length, false)
            )
            .await?["error"]["code"],
            "invalid_params"
        );
    }
    for name in ["whole.txt", "whole.pdf"] {
        assert_eq!(
            peer.call(WHOLE, params(name, None, &[name])).await?["error"]["code"],
            "file_too_large"
        );
    }
    for (name, media) in [
        ("pages.txt", true),
        ("pages.png", true),
        ("pages.mp4", false),
    ] {
        assert_eq!(
            peer.call(PAGE, page(params(name, None, &[name]), 0, 1, media))
                .await?["error"]["code"],
            "file_too_large"
        );
    }
    let m = peer
        .call(
            PAGE,
            page(params("pages.mp4", None, &["pages.mp4"]), 524_288, 1, true),
        )
        .await?;
    assert_eq!(m["result"]["mimeType"], "video/mp4");
    assert_eq!(m["result"]["contentBase64"], "AA==");
    Ok(())
}
