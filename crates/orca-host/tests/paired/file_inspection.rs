use super::*;
use base64::engine::general_purpose::STANDARD;
use orca_remote::{FileOperation, FileSearch, RuntimeRequest};
use serde_json::json;

async fn request(token: &str, root: &Path, operation: FileOperation, path: &str) -> Result<Value> {
    inspect(
        Offer::read(token.as_bytes())?,
        RuntimeRequest::File {
            operation,
            worktree: root.to_str().unwrap().into(),
            relative_path: path.into(),
        },
    )
    .await
}

#[tokio::test]
async fn paired_search_is_bounded_and_range_reads_need_a_separate_grant() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("home");
    let root = tmp.path().join("root");
    let binary = tmp.path().join("binary");
    let private = tmp.path().join("private");
    let nested = root.join("nested");
    for p in [
        &home,
        &root.join("src"),
        &binary.join("inside"),
        &private,
        &nested,
    ] {
        fs::create_dir_all(p)?;
    }
    let store = Store::new(home.clone());
    for dir in [&root, &binary, &nested, &private] {
        store.add_as(dir, ProjectKind::Folder)?;
    }
    fs::write(root.join("src/guide.md"), "Rustastic 🦀RuSt\nnext rust\n")?;
    fs::write(root.join("src/ignored.md"), "rust secret\n")?;
    fs::write(root.join("src/.gitignore"), "/ignored.md\n")?;
    fs::write(root.join(".gitignore"), "*.tmp\n")?;
    fs::write(root.join("other.tmp"), "rust secret\n")?;
    fs::write(root.join("skip.bin"), b"rust\0binary")?;
    fs::write(private.join("secret"), b"rust private")?;
    fs::write(nested.join("foreign.md"), "rust foreign")?;
    fs::create_dir_all(root.join("node_modules"))?;
    fs::write(root.join("node_modules/gen"), "")?;
    let bytes: Vec<_> = (0u8..=255).cycle().take(524_300).collect();
    fs::write(binary.join("inside/video.mp4"), &bytes)?;
    fs::hard_link(private.join("secret"), binary.join("hardlink"))?;
    fs::hard_link(private.join("secret"), root.join("hardlink"))?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&private, root.join("alias"))?;
        std::os::unix::fs::symlink(private.join("secret"), binary.join("alias"))?;
    }
    let runtime = home.join("runtime.link");
    let mobile = home.join("mobile.link");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        false,
        &[("--share-files", &root), ("--share-binary-files", &binary)],
    )?;
    let token = fs::read_to_string(&runtime)?;
    let mobile = fs::read_to_string(mobile)?;
    let mut wire: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(mobile.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    wire["scope"] = json!("runtime");
    let forged = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(wire.to_string())
    );
    let range = |offset, length| FileOperation::ReadChunk { offset, length };
    let search = || {
        FileOperation::Search(FileSearch {
            query: "rust".into(),
            whole_word: true,
            ..Default::default()
        })
    };
    let path_search = |q: &str| FileOperation::SearchPaths {
        query: q.into(),
        limit: 16,
        quick_open: false,
        include_ignored: false,
        exclude: vec![],
    };
    for (t, r, op, p) in [
        (&token, &binary, FileOperation::Read, "inside/video.mp4"),
        (&token, &root, range(0, 1), "src/guide.md"),
        (&token, &private, range(0, 1), "secret"),
        (&forged, &binary, range(0, 1), "inside/video.mp4"),
        (&forged, &root, search(), ""),
        (&token, &binary, search(), ""),
    ] {
        assert_eq!(
            request(t, r, op, p).await?["error"]["code"],
            "permission_denied"
        );
    }

    let read = request(&token, &binary, range(0, 524_288), "inside/video.mp4").await?;
    assert_eq!(
        read["result"],
        json!({"bytesRead":524_288,"eof":false,"contentBase64":STANDARD.encode(&bytes[..524_288])})
    );
    assert_eq!(
        request(&token, &binary, range(524_295, 32), "inside/video.mp4").await?["result"],
        json!({"bytesRead":5,"eof":true,"contentBase64":STANDARD.encode(&bytes[524_295..])})
    );
    assert_eq!(
        request(&token, &binary, range(1 << 45, 32), "inside/video.mp4").await?["result"],
        json!({"bytesRead":0,"eof":true,"contentBase64":""})
    );
    for (off, len, path) in [
        (0, 0, "inside/video.mp4"),
        (0, 524289, "inside/video.mp4"),
        (1 << 53, 1, "inside/video.mp4"),
        (0, 1, "../private/secret"),
        (0, 1, ".git/config"),
        (0, 1, "hardlink"),
        (0, 1, "alias"),
    ] {
        assert!(
            request(&token, &binary, range(off, len), path).await?["error"].is_object(),
            "{path}"
        );
    }
    let found = request(&token, &root, search(), "").await?;
    let result = &found["result"];
    assert_eq!(result["totalMatches"], 2, "{found}");
    assert_eq!(result["truncated"], false);
    assert_eq!(result["files"][0]["relativePath"], "src/guide.md");
    assert_eq!(
        result["files"][0]["matches"][0],
        json!({"line":1,"column":13,"matchLength":4,"lineContent":"Rustastic 🦀RuSt"})
    );
    let regex = FileOperation::Search(FileSearch {
        query: r"Ru.t".into(),
        case_sensitive: true,
        use_regex: true,
        include_pattern: Some("*.{md,mdx},*.txt".into()),
        max_results: Some(1),
        ..Default::default()
    });
    let found = request(&token, &root, regex, "").await?;
    assert_eq!(found["result"]["totalMatches"], 1, "{found}");
    assert_eq!(found["result"]["truncated"], true);
    assert_eq!(
        request(&token, &root, path_search("gde"), "").await?["result"]["files"],
        json!([{"relativePath":"src/guide.md","basename":"guide.md","kind":"text"}])
    );
    let quick = FileOperation::SearchPaths {
        query: "ignored".into(),
        limit: 1,
        quick_open: true,
        include_ignored: true,
        exclude: vec![],
    };
    let quick = request(&token, &root, quick, "").await?;
    assert_eq!(
        quick["result"]["files"][0]["relativePath"], "src/ignored.md",
        "{quick}"
    );
    let listed = request(&token, &root, FileOperation::List, "").await?;
    let names: Vec<_> = listed["result"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["relativePath"].as_str().unwrap())
        .collect();
    assert!(!names.iter().any(|p| p.starts_with("nested/")
        || p.starts_with("alias/")
        || p.starts_with("node_modules/")
        || *p == "other.tmp"
        || *p == "src/ignored.md"));
    let listed = FileOperation::ListAll {
        max_results: None,
        include_ignored: false,
        exclude: vec![],
        candidates: Some(vec!["src/guide.md".into(), "src/ignored.md".into()]),
    };
    assert_eq!(
        request(&token, &root, listed, "").await?["result"],
        json!(["src/guide.md"])
    );
    let docs = request(&token, &root, FileOperation::ListMarkdownDocuments, "").await?;
    assert_eq!(
        docs["result"],
        json!([{"relativePath":"src/guide.md","basename":"guide.md","name":"guide","filePath":orca_workspace::canonical_path(&root)?.join("src/guide.md")}])
    );
    let exist = FileOperation::PathsExist(
        [
            "src",
            "src/guide.md",
            "src/missing",
            "nested/foreign.md",
            "hardlink",
        ]
        .map(str::to_owned)
        .to_vec(),
    );
    assert_eq!(
        request(&token, &root, exist, "").await?["result"],
        json!([{"exists":true},{"exists":true},{"exists":false},{"error":"file_unavailable"},{"error":"file_unavailable"}])
    );
    let project = store
        .list()?
        .into_iter()
        .find(|project| project.path == orca_workspace::canonical_path(&binary).unwrap())
        .unwrap();
    store.set_archived(&project, &binary, true)?;
    assert_eq!(
        request(&token, &binary, range(0, 1), "inside/video.mp4").await?["error"]["code"],
        "permission_denied"
    );
    store.set_archived(&project, &binary, false)?;
    store.remove(&binary)?;
    assert_eq!(
        request(&token, &binary, range(0, 1), "inside/video.mp4").await?["error"]["code"],
        "permission_denied"
    );
    store.remove(&root)?;
    assert_eq!(
        request(&token, &root, search(), "").await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn legacy_text_grant_containing_host_credentials_does_not_enable_recursive_inspection()
-> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("private");
    let root = tmp.path().join("project");
    let credentials = root.join("host-identity");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&credentials)?;
    fs::write(root.join("file.txt"), "visible")?;
    let store = Store::new(home.clone());
    store.add_as(&root, ProjectKind::Folder)?;
    let link = credentials.join("runtime.link");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-files", &root)],
    )?;
    let token = fs::read_to_string(&link)?;
    assert_eq!(
        request(&token, &root, FileOperation::Read, "file.txt").await?["result"]["content"],
        "visible"
    );
    assert_eq!(
        request(&token, &root, FileOperation::List, "").await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        request(
            &token,
            &root,
            FileOperation::ReadChunk {
                offset: 0,
                length: 1
            },
            "file.txt"
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    let rejected = Command::new(env!("CARGO_BIN_EXE_ruca-host"))
        .env("RUCA_HOME", &home)
        .arg("--share-binary-files")
        .arg(&root)
        .arg("--pairing-file")
        .arg(credentials.join("new.link"))
        .output()?;
    assert!(!rejected.status.success());
    assert!(!credentials.join("new.link").exists());
    Ok(())
}
