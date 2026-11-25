use super::*;
use ruca_remote::{FileOperation, FileTransfer, RuntimeRequest};
use ruca_transport::catalog::disk_signature;

#[tokio::test]
async fn runtime_copies_and_renames_only_within_the_transfer_grant() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("files");
    let other = tmp.path().join("other");
    for p in [
        &home,
        &root,
        &other,
        &root.join("sub"),
        &root.join("nested"),
    ] {
        fs::create_dir_all(p)?;
    }
    let store = Store::new(home.clone());
    for path in [&root, &other, &root.join("nested")] {
        store.add_as(path, ProjectKind::Folder)?;
    }
    fs::write(root.join("original"), "snowman ☃")?;
    fs::write(root.join("binary"), [0, 255, 1])?;
    fs::write(other.join("private"), "outside")?;
    let link = home.join("runtime.link");
    let mobile = home.join("mobile.link");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[
            ("--transfer-files", &root),
            ("--edit-files", &other),
            ("--create-files", &other),
        ],
    )?;
    let request = |kind, file: &str, destination: &str, signature: Option<&str>, grant: &Path| {
        RuntimeRequest::File {
            worktree: grant.to_string_lossy().into_owned(),
            relative_path: file.into(),
            operation: FileOperation::Transfer {
                kind,
                destination: destination.into(),
                expected_signature: signature.map(str::to_owned),
            },
        }
    };
    let call = |kind, file: &str, dest: &str, sig: Option<&str>| {
        inspect(
            Offer::read_file(&link).unwrap(),
            request(kind, file, dest, sig, &root),
        )
    };
    use FileTransfer::{Copy, Rename};
    assert_eq!(
        call(
            Copy,
            "original",
            "sub/copy",
            Some(&disk_signature("snowman ☃"))
        )
        .await?["ok"],
        true
    );
    assert_eq!(fs::read_to_string(root.join("sub/copy"))?, "snowman ☃");
    assert_eq!(call(Rename, "sub/copy", "renamed", None).await?["ok"], true);
    assert!(!root.join("sub/copy").exists());
    assert_eq!(
        fs::read(root.join("renamed"))?,
        fs::read(root.join("original"))?
    );
    fs::write(root.join("renamed"), "later")?;
    for op in [Copy, Rename] {
        assert_eq!(
            call(op, "renamed", "stale", Some(&disk_signature("snowman ☃"))).await?["error"]["code"],
            "disk_conflict"
        );
        for (src, dst) in [
            ("original", "../escape"),
            ("../other/private", "escape"),
            ("original", "nested/escaped"),
            ("original", ".git/escaped"),
            ("sub", "dircopy"),
            ("original", "original"),
        ] {
            assert_eq!(
                call(op, src, dst, None).await?["ok"],
                false,
                "{src} -> {dst}"
            );
        }
        assert_eq!(
            inspect(
                Offer::read_file(&link)?,
                request(op, "private", "other", None, &other)
            )
            .await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(call(Copy, "binary", "copy.bin", None).await?["ok"], true);
    assert_eq!(fs::read(root.join("copy.bin"))?, [0, 255, 1]);
    fs::write(root.join("contender"), "competing")?;
    let (a, b) = tokio::join!(
        call(Copy, "original", "winner", None),
        call(Rename, "contender", "winner", None)
    );
    let responses = [a?, b?];
    assert_eq!(responses.iter().filter(|v| v["ok"] == true).count(), 1);
    assert_eq!(
        responses
            .iter()
            .filter(|v| v["error"]["code"] == "already_exists")
            .count(),
        1
    );
    let won = fs::read_to_string(root.join("winner"))?;
    assert_eq!(
        won,
        if root.join("contender").exists() {
            "snowman ☃"
        } else {
            "competing"
        }
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&other, root.join("link-dir"))?;
        symlink(other.join("private"), root.join("link-file"))?;
        fs::hard_link(other.join("private"), root.join("hard"))?;
        for (src, dst) in [
            ("original", "link-dir/escaped"),
            ("link-file", "escape"),
            ("hard", "escape"),
        ] {
            for op in [Copy, Rename] {
                assert_eq!(
                    call(op, src, dst, None).await?["ok"],
                    false,
                    "{src} -> {dst}"
                );
            }
        }
    }
    let m = fs::read_to_string(mobile)?;
    let mut auth: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(m.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    auth["scope"] = "runtime".into();
    let client = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(auth.to_string())
    );
    assert_eq!(
        inspect(
            Offer::read(client.as_bytes())?,
            request(Copy, "original", "denied", None, &root)
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(fs::read_to_string(other.join("private"))?, "outside");
    for absent in [
        root.join("stale"),
        root.join("denied"),
        root.join("nested/escaped"),
        other.join("escaped"),
        tmp.path().join("escape"),
    ] {
        assert!(!absent.exists());
    }
    Ok(())
}
