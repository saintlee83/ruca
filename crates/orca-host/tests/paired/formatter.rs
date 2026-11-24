use super::{peer::Peer, *};
use orca_transport::offer::ParsedOffer;
use orca_workspace::formatter::Formatter;
use serde_json::json;
use std::os::unix::fs::{PermissionsExt, symlink};

#[tokio::test]
async fn formatting_uses_only_the_locally_pinned_tool_and_unsaved_text() -> Result<()> {
    let profile = tempdir()?;
    let projects = tempdir()?;
    let store = Store::new(profile.path().into());
    let root = projects.path().join("selected");
    let other = projects.path().join("other");
    let unused = projects.path().join("unconfigured");
    for path in [&root, &other, &unused] {
        fs::create_dir(path)?;
        store.add_as(path, ProjectKind::Folder)?;
    }
    fs::create_dir(root.join("src"))?;
    let relative = "src/한 글 ${file}.rs";
    fs::write(root.join(relative), "original")?;
    fs::write(root.join("project-config"), "private")?;
    let tool = projects.path().join("test-formatter");
    let marker = projects.path().join("running");
    fs::write(
        &tool,
        r#"#!/bin/sh
[ ! -e project-config ] && [ ! -e "$1" ] && [ -z "$RUCA_HOME" ] || exit 3
case "$2" in
    limit.rs) printf x; dd if=/dev/zero bs=1024 count=512 1>&2 2>/dev/null;;
    empty.rs) cat >/dev/null;;
    error.rs) echo hidden-diagnostic >&2; exit 7;;
    slow.rs) printf ready >"$3"; sleep 1; cat;;
    *) printf '%s\n' "$2"; cat;;
esac
"#,
    )?;
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700))?;
    let selected = Formatter::selected(
        &tool,
        vec![
            "${file}".into(),
            "${relativeFile}".into(),
            marker.to_str().unwrap().into(),
        ],
        vec!["**/*.{rs,js}".into()],
    )?;
    store.set_formatter(&root, Some(selected.clone()))?;
    let link = profile.path().join("runtime");
    let mobile = profile.path().join("mobile");
    let _host = start(
        profile.path(),
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        false,
        &[("--format-files", &root), ("--format-files", &unused)],
    )?;
    let mut a = Peer::open(&link).await?;
    let m = "files.formatText";
    let req = |root: &Path, path: &str, content: &str| json!({"worktree":root,"relativePath":path,"content":content});
    let original = req(&root, relative, "Hello 🌻\n");
    assert_eq!(
        a.call(m, original.clone()).await?["result"],
        json!({"kind":"formatted","text":format!("{relative}\nHello 🌻\n")})
    );
    assert_eq!(fs::read(root.join(relative))?, b"original");
    assert_eq!(
        a.call(m, req(&root, "-draft.js", "text")).await?["result"]["text"],
        "./-draft.js\ntext"
    );
    for (dir, path) in [(&unused, "absent/leaf.rs"), (&root, "absent/leaf.png")] {
        assert_eq!(
            a.call(m, req(dir, path, "x")).await?["result"],
            json!({"kind":"skipped"})
        );
    }
    assert_eq!(
        a.call(m, req(&other, "leaf.rs", "x")).await?["error"]["code"],
        "permission_denied"
    );
    for (field, value) in [
        ("program", "other"),
        ("args", "other"),
        ("expectedExecutionHostId", "ssh:x"),
        ("expectedSshTargetId", "x"),
    ] {
        let mut invalid = original.clone();
        invalid[field] = value.into();
        assert_eq!(a.call(m, invalid).await?["error"]["code"], "invalid_params");
    }
    let mut mobile = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        mobile.call(m, original.clone()).await?["error"]["code"],
        "permission_denied"
    );
    symlink(root.join(relative), root.join("link.rs"))?;
    fs::hard_link(root.join(relative), root.join("hard.rs"))?;
    for path in [
        "link.rs",
        "hard.rs",
        "../other/file.rs",
        ".git/objects/f.rs",
    ] {
        assert_eq!(a.call(m, req(&root, path, "x")).await?["ok"], false);
    }
    fs::remove_file(root.join("hard.rs"))?;
    for (path, code) in [
        ("limit.rs", "formatter_output_limit"),
        ("empty.rs", "formatter_empty"),
        ("error.rs", "formatter_failed"),
    ] {
        let result = a.call(m, req(&root, path, "x")).await?;
        assert_eq!(result["error"]["code"], code);
        assert!(!result.to_string().contains("hidden-diagnostic"));
    }
    a.send("inflight", m, req(&root, "slow.rs", "x")).await?;
    let wait = Instant::now();
    while !marker.exists() {
        anyhow::ensure!(wait.elapsed() < Duration::from_secs(3));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    store.set_formatter(&root, None)?;
    assert_eq!(a.recv().await?["error"]["code"], "permission_denied");
    assert_eq!(
        a.call(m, original.clone()).await?["result"]["kind"],
        "skipped"
    );
    store.remove(&root)?;
    store.add_as(&root, ProjectKind::Folder)?;
    store.set_formatter(&root, Some(selected))?;
    assert_eq!(
        a.call(m, original).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
