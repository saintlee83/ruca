use super::{peer::Peer, *};
use ruca_transport::offer::ParsedOffer;
use serde_json::json;

#[path = "clone_target/cancellable.rs"]
mod cancellable;

#[tokio::test]
async fn destination_preflight_pins_parent_and_preserves_original_conflict_shapes() -> Result<()> {
    let owner = tempdir()?;
    let data = tempdir()?;
    let parent = ruca_workspace::canonical_path(data.path())?.join("parent");
    fs::create_dir(&parent)?;
    let link = owner.path().join("runtime");
    let mobile = owner.path().join("mobile");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--share-clone-parent").arg(&parent);
    let _host = start_command(
        command,
        owner.path(),
        "127.0.0.1:0",
        &link,
        Some(&mobile),
        &[],
    )?;
    let mut conn = Peer::open(&link).await?;
    let mut mobile = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let rpc = "repo.checkCloneTarget";
    let url = "https://example.invalid/Team/tools.git";
    let req = json!({"destination":parent,"url":url});
    let free = json!({"target":{"status":"free","folderName":"tools"}});
    assert_eq!(conn.call(rpc, req.clone()).await?["result"], free);
    assert_eq!(
        mobile.call(rpc, req.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let mut other = req.clone();
    other["destination"] = json!(owner.path());
    assert_eq!(
        conn.call(rpc, other).await?["error"]["code"],
        "permission_denied"
    );
    for (k, v) in [
        ("folderName", "../outside"),
        ("folderName", ".git"),
        ("connectionId", "other-host"),
        ("url", "file:///private/decoy"),
        ("url", "ext::helper"),
        ("url", "https://user:pass@example.invalid/group/tools"),
    ] {
        let mut bad = req.clone();
        bad[k] = json!(v);
        assert_eq!(
            conn.call(rpc, bad).await?["error"]["code"],
            "invalid_params"
        );
    }
    let long = "n".repeat(251);
    fs::write(parent.join(&long), b"occupied")?;
    let mut long_req = req.clone();
    long_req["folderName"] = json!(long);
    let long_check = conn.call(rpc, long_req).await?;
    assert_eq!(
        long_check["result"]["target"]["suggestedFolderName"],
        format!("{long}-2")
    );
    let child = parent.join("tools");
    let store = Store::new(owner.path().to_owned());
    fs::create_dir(&child)?;
    store.add_as(&child, ProjectKind::Folder)?;
    assert_eq!(conn.call(rpc, req.clone()).await?["result"], free);
    fs::write(child.join("keep"), b"preserve")?;
    let taken = |candidate: Option<&str>| json!({"target":{"status":"taken","folderName":"tools","reason":"not-empty","suggestedFolderName":candidate}});
    assert_eq!(
        conn.call(rpc, req.clone()).await?["result"],
        taken(Some("tools-Team"))
    );
    fs::write(parent.join("tools-Team"), b"occupied")?;
    assert_eq!(
        conn.call(rpc, req.clone()).await?["result"],
        taken(Some("tools-2"))
    );
    for n in 2..=21 {
        fs::write(parent.join(format!("tools-{n}")), b"occupied")?;
    }
    assert_eq!(conn.call(rpc, req.clone()).await?["result"], taken(None));
    assert_eq!(fs::read(child.join("keep"))?, b"preserve");
    let saved = store.list()?;
    #[cfg(unix)]
    {
        let outside = data.path().join("private-outside");
        fs::create_dir(&outside)?;
        for (leaf, target) in [
            ("symlink", outside.clone()),
            ("dangling", outside.join("missing")),
        ] {
            std::os::unix::fs::symlink(target, parent.join(leaf))?;
            let mut q = req.clone();
            q["folderName"] = json!(leaf);
            assert_eq!(
                conn.call(rpc, q).await?["result"]["target"]["reason"],
                "not-empty"
            );
        }
        fs::rename(&parent, data.path().join("original"))?;
        fs::create_dir(&parent)?;
        assert_eq!(
            conn.call(rpc, req).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(store.list()?, saved);
    Ok(())
}

#[tokio::test]
async fn saved_checkout_proof_uses_one_local_origin_and_bounded_nofollow_tracking() -> Result<()> {
    let owner = tempdir()?;
    let data = tempdir()?;
    let parent = ruca_workspace::canonical_path(data.path())?;
    let repo = parent.join("tools");
    fs::create_dir(&repo)?;
    let git = |args: &[&str]| -> Result<()> {
        anyhow::ensure!(
            Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .status()?
                .success(),
            "fixture git command"
        );
        Ok(())
    };
    git(&["init", "-q", "-b", "main"])?;
    git(&[
        "remote",
        "add",
        "origin",
        "git@EXAMPLE.invalid:Team/tools.git",
    ])?;
    let store = Store::new(owner.path().to_owned());
    store.add_as(&repo, ProjectKind::Git)?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--share-clone-parent").arg(&parent);
    let link = owner.path().join("runtime");
    let _host = start_command(command, owner.path(), "127.0.0.1:0", &link, None, &[])?;
    let mut c = Peer::open(&link).await?;
    let rpc = "repo.checkCloneTarget";
    let req = json!({"destination":parent,"url":"https://example.invalid/Team/tools.git"});
    assert_eq!(
        c.call(rpc, req.clone()).await?["result"]["target"]["reason"],
        "other-repository"
    );
    git(&["config", "branch.main.remote", "origin"])?;
    git(&["config", "branch.main.merge", "refs/heads/main"])?;
    assert_eq!(
        c.call(rpc, req.clone()).await?["result"]["target"]["status"],
        "free"
    );
    git(&["config", "--unset", "branch.main.merge"])?;
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "-c",
        "commit.gpgSign=false",
        "commit",
        "--allow-empty",
        "-qm",
        "fixture",
    ])?;
    git(&["pack-refs", "--all"])?;
    assert_eq!(
        c.call(rpc, req.clone()).await?["result"]["target"]["status"],
        "free"
    );
    let mut mismatch = req.clone();
    mismatch["url"] = json!("ssh://git@example.invalid:2222/Team/tools.git");
    assert_eq!(
        c.call(rpc, mismatch).await?["result"]["target"]["reason"],
        "other-repository"
    );
    git(&[
        "config",
        "--add",
        "remote.origin.url",
        "https://example.invalid/Team/tools.git",
    ])?;
    assert_eq!(
        c.call(rpc, req.clone()).await?["result"]["target"]["reason"],
        "other-repository"
    );
    git(&["config", "--unset-all", "remote.origin.url"])?;
    git(&[
        "config",
        "remote.origin.url",
        "git@example.invalid:Team/tools.git",
    ])?;
    git(&["config", "include.path", "../private-config"])?;
    assert_eq!(
        c.call(rpc, req.clone()).await?["result"]["target"]["reason"],
        "other-repository"
    );
    git(&["config", "--unset", "include.path"])?;
    #[cfg(unix)]
    {
        fs::hard_link(
            repo.join(".git/config"),
            owner.path().join("duplicate-config"),
        )?;
        assert_eq!(
            c.call(rpc, req.clone()).await?["result"]["target"]["reason"],
            "other-repository"
        );
        fs::rename(&repo, parent.join("relocated"))?;
        assert_eq!(
            c.call(rpc, req).await?["result"]["target"]["reason"],
            "other-repository"
        );
    }
    assert_eq!(store.list()?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn clone_only_the_approved_source_once_and_preserve_uncommitted_work_on_retry() -> Result<()>
{
    use ruca_remote::RuntimeRequest;
    let owner = tempdir()?;
    let data = tempdir()?;
    let root = ruca_workspace::canonical_path(data.path())?;
    let parent = root.join("projects");
    let source = root.join("source");
    for dir in [&parent, &source] {
        fs::create_dir(dir)?;
    }
    let git = |path: &Path, args: &[&str]| -> Result<()> {
        anyhow::ensure!(
            Command::new("git")
                .current_dir(path)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", root.join("empty"))
                .args([
                    "-c",
                    "user.name=fixture",
                    "-c",
                    "user.email=test@example.org"
                ])
                .args(args)
                .status()?
                .success(),
            "git fixture {args:?}"
        );
        Ok(())
    };
    git(&source, &["init", "-q", "-b", "main"])?;
    fs::write(source.join("notes.txt"), "original")?;
    git(&source, &["add", "notes.txt"])?;
    git(&source, &["commit", "-qm", "first"])?;
    let selected = parent.join("tools");
    let occupied = parent.join("occupied");
    fs::create_dir(&occupied)?;
    fs::write(occupied.join("keep"), "unchanged")?;
    let start_host = |name: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        for leaf in ["tools", "occupied", "fresh"] {
            command
                .arg("--allow-clone-repo")
                .arg(&source)
                .arg(&parent)
                .arg(leaf);
        }
        // A global insteadOf would change the source if inherited by the clone.
        command
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "url.https://invalid.example/.insteadOf")
            .env("GIT_CONFIG_VALUE_0", &source);
        start_command(
            command,
            owner.path(),
            "127.0.0.1:0",
            &owner.path().join(name),
            Some(&owner.path().join(format!("{name}-mobile"))),
            &[],
        )
    };
    let host = start_host("link")?;
    let runtime = owner.path().join("link");
    let mut peer = Peer::open(&runtime).await?;
    let mut phone = Peer::authenticate(
        ParsedOffer::read_for(fs::File::open(owner.path().join("link-mobile"))?, "mobile")?,
        false,
    )
    .await?;
    let method = "repo.clone";
    let params = json!({"url":source,"destination":parent,"folderName":"tools"});
    assert_eq!(
        phone.call(method, params.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let mut other = params.clone();
    other["url"] = json!("https://example.invalid/other");
    assert_eq!(
        peer.call(method, other).await?["error"]["code"],
        "permission_denied"
    );
    let mut conflict = params.clone();
    conflict["folderName"] = json!("occupied");
    assert_eq!(
        peer.call(method, conflict).await?["error"]["code"],
        "clone_target_taken"
    );
    assert_eq!(fs::read_to_string(occupied.join("keep"))?, "unchanged");
    assert!(!selected.exists());
    let result = inspect(
        Offer::read_file(&runtime)?,
        RuntimeRequest::RepoClone {
            url: source.to_str().unwrap().to_owned(),
            destination: parent.to_str().unwrap().to_owned(),
            folder_name: Some("tools".into()),
        },
    )
    .await?;
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(fs::read_to_string(selected.join("notes.txt"))?, "original");
    fs::write(selected.join("notes.txt"), "owner edits")?;
    assert_eq!(
        peer.call(method, params.clone()).await?["result"],
        result["result"]
    );
    drop(host);
    let _host = start_host("second")?;
    let mut peer = Peer::open(&owner.path().join("second")).await?;
    assert_eq!(
        peer.call(method, params.clone()).await?["result"],
        result["result"]
    );
    git(
        &selected,
        &[
            "remote",
            "set-url",
            "origin",
            "https://example.invalid/changed",
        ],
    )?;
    assert_eq!(
        peer.call(method, params.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        fs::read_to_string(selected.join("notes.txt"))?,
        "owner edits"
    );
    assert_eq!(Store::new(owner.path().to_owned()).list()?.len(), 1);
    #[cfg(unix)]
    {
        fs::rename(&source, root.join("old-source"))?;
        fs::create_dir(&source)?;
        git(&source, &["init", "-q"])?;
        let mut replaced = params;
        replaced["folderName"] = json!("fresh");
        assert_eq!(
            peer.call(method, replaced).await?["error"]["code"],
            "permission_denied"
        );
        assert!(!parent.join("fresh").exists());
    }
    Ok(())
}
