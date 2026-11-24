use anyhow::Result;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use orca_remote::{GitOperation as Op, Offer, RuntimeRequest, inspect};
use orca_workspace::{ProjectKind, Store};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tempfile::tempdir;

struct Host(Child);
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn start(profile: &Path, root: &Path, link: &Path, mobile: &Path) -> Result<Host> {
    let mut child = Host(
        Command::new(env!("CARGO_BIN_EXE_orca-host"))
            .env("ORCA_RUST_HOME", profile)
            .arg("--share-git")
            .arg(root)
            .arg("--pairing-file")
            .arg(link)
            .arg("--mobile-pairing-file")
            .arg(mobile)
            .stdout(Stdio::null())
            .spawn()?,
    );
    let end = Instant::now() + Duration::from_secs(10);
    while !(link.exists() && mobile.exists()) {
        anyhow::ensure!(
            child.0.try_wait()?.is_none() && Instant::now() < end,
            "Host failed to start"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(child)
}
fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let o = Command::new("git").arg("-C").arg(cwd).args(args).output()?;
    anyhow::ensure!(
        o.status.success(),
        "fixture Git failed: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    Ok(String::from_utf8(o.stdout)?.trim().to_owned())
}

#[tokio::test]
async fn shared_git_reads_status_history_blobs_and_authorization_from_an_actual_repo() -> Result<()>
{
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let repo = tmp.path().join("repo");
    let wt = tmp.path().join("wt");
    let foreign = tmp.path().join("foreign");
    fs::create_dir(&repo)?;
    fs::create_dir(&foreign)?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    git(&repo, &["config", "user.name", "Owner"])?;
    git(&repo, &["config", "user.email", "fixture@example.invalid"])?;
    fs::write(repo.join("doc"), "old\n")?;
    fs::write(repo.join("large"), vec![b'x'; 256 * 1024 + 1])?;
    fs::write(repo.join("binary"), [1, 0, 2])?;
    fs::write(
        repo.join(".gitattributes"),
        "doc diff=fixture filter=fixture\n",
    )?;
    git(&repo, &["add", "."])?;
    git(&repo, &["commit", "-qm", "first"])?;
    let base = git(&repo, &["rev-parse", "HEAD"])?;
    let store = Store::new(profile.clone());
    let project = store.add(&repo)?;
    let active = store.create_worktree(&project, "topic", Some(&wt))?;
    fs::write(active.path.join("doc"), "old\n새 줄\n")?;
    git(&wt, &["add", "doc"])?;
    git(&wt, &["commit", "-qm", "second"])?;
    let tip = git(&wt, &["rev-parse", "HEAD"])?;
    fs::write(wt.join("doc"), "staged\n")?;
    git(&wt, &["add", "doc"])?;
    fs::write(wt.join("doc"), "not committed\n")?;
    fs::write(wt.join("other"), "other\n")?;
    fs::write(wt.join(".gitignore"), "*.cache\n")?;
    fs::write(wt.join("test.cache"), "ignored")?;
    let nested = wt.join("private");
    fs::create_dir(&nested)?;
    fs::write(nested.join("private-name.txt"), "private")?;
    store.add_as(&nested, ProjectKind::Folder)?;
    store.add_as(&foreign, ProjectKind::Folder)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let cmd = tmp.path().join("external-filter");
        fs::write(&cmd, "#!/bin/sh\ntouch \"$0.called\"\ncat\n")?;
        fs::set_permissions(&cmd, fs::Permissions::from_mode(0o700))?;
        for setting in [
            "core.fsmonitor",
            "filter.fixture.clean",
            "diff.fixture.command",
            "diff.fixture.textconv",
        ] {
            git(&repo, &["config", setting, cmd.to_str().unwrap()])?;
        }
        std::os::unix::fs::symlink(&foreign, wt.join("alias"))?;
    }
    let runtime = profile.join("runtime.link");
    let mobile = profile.join("mobile.link");
    let _host = start(&profile, &wt, &runtime, &mobile)?;
    let request = |tree: &Path, op| RuntimeRequest::Git {
        worktree: tree.to_str().unwrap().into(),
        operation: op,
    };
    let read = |op| inspect(Offer::read_file(&runtime).unwrap(), request(&wt, op));
    let listed = read(Op::Branches).await?;
    assert_eq!(listed["result"]["current"], "topic", "{listed}");
    assert_eq!(listed["result"]["branches"], json!(["topic", "main"]));
    let s = read(Op::Status { ignored: true }).await?;
    let rows = s["result"]["entries"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|r| r["path"] == "doc" && r["area"] == "staged")
    );
    assert!(
        rows.iter()
            .any(|r| r["path"] == "doc" && r["area"] == "unstaged")
    );
    assert!(
        rows.iter()
            .any(|r| r["path"] == "other" && r["status"] == "untracked")
    );
    assert!(
        s["result"]["ignoredPaths"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "test.cache")
    );
    assert!(!s.to_string().contains("private-name"));
    let history = |skip, refs, token| Op::History {
        limit: Some(1),
        skip: Some(skip),
        refs,
        all: false,
        token,
    };
    let log = read(history(0, vec![], None)).await?;
    let r = &log["result"];
    assert_eq!(r["items"][0]["id"], tip);
    assert_eq!(r["items"][0]["parentIds"], json!([base]));
    assert_eq!(r["hasMore"], true);
    let token = r["historyToken"].as_str().unwrap().to_owned();
    assert_eq!(
        read(history(1, vec![], Some(token))).await?["result"]["items"][0]["id"],
        base
    );
    let pinned = read(history(0, vec![], None)).await?["result"]["historyToken"]
        .as_str()
        .unwrap()
        .to_owned();
    let local = git2::Repository::open(&wt)?;
    local.reference(
        "refs/heads/topic",
        git2::Oid::from_str(&base)?,
        true,
        "fixture branch move",
    )?;
    assert_eq!(
        read(history(0, vec![], Some(pinned))).await?["result"]["items"][0]["id"],
        tip
    );
    assert_eq!(
        read(history(0, vec![], None)).await?["result"]["items"][0]["id"],
        base
    );
    local.reference(
        "refs/heads/topic",
        git2::Oid::from_str(&tip)?,
        true,
        "restore fixture branch",
    )?;
    let stale = read(history(0, vec![], Some("old".into()))).await?;
    assert_eq!(stale["result"]["historyChanged"], true);
    assert_eq!(
        read(history(0, vec!["refs/heads/main".into()], None)).await?["result"]["items"][0]["id"],
        base
    );
    assert_eq!(
        read(history(0, vec!["HEAD:path".into()], None)).await?["ok"],
        false
    );
    let diff = |path: &str| Op::CommitDiff {
        commit: tip.clone(),
        parent: Some(base.clone()),
        path: path.into(),
        old_path: None,
    };
    let file = read(diff("doc")).await?;
    assert_eq!(file["result"]["originalContent"], "old\n");
    assert_eq!(file["result"]["modifiedContent"], "old\n새 줄\n");
    assert_eq!(read(diff("large")).await?["result"]["tooLarge"], true);
    assert_eq!(read(diff("binary")).await?["result"]["kind"], "binary");
    for path in [
        "../private/doc",
        "/tmp/doc",
        ".git/config",
        "C:\\private",
        "doc:ads",
    ] {
        assert_eq!(read(diff(path)).await?["ok"], false);
    }
    let blame = |head| Op::Blame {
        path: "doc".into(),
        known_head: head,
    };
    let annotated = read(blame(None)).await?;
    let b = &annotated["result"];
    assert_eq!(b["kind"], "ready", "{annotated}");
    assert_eq!(b["ranges"], json!([1, 1, 0, 2, 1, 1]));
    assert_eq!(b["headText"], "old\n새 줄\n");
    assert_eq!(read(blame(Some(tip))).await?["result"]["kind"], "unchanged");
    #[cfg(unix)]
    assert!(!tmp.path().join("external-filter.called").exists());
    for other in [&repo, &foreign] {
        assert_eq!(
            inspect(Offer::read_file(&runtime)?, request(other, Op::Branches)).await?["error"]["code"],
            "permission_denied"
        );
    }
    let mobile = fs::read_to_string(mobile)?;
    let mut hint: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(mobile.trim().strip_prefix("orca://pair?code=").unwrap())?,
    )?;
    hint["scope"] = "runtime".into();
    let forged = format!(
        "orca://pair?code={}",
        URL_SAFE_NO_PAD.encode(hint.to_string())
    );
    assert_eq!(
        inspect(Offer::read(forged.as_bytes())?, request(&wt, Op::Branches)).await?["error"]["code"],
        "permission_denied"
    );
    store.set_archived(&project, &wt, true)?;
    assert_eq!(
        read(Op::Branches).await?["error"]["code"],
        "permission_denied"
    );
    store.set_archived(&project, &wt, false)?;
    fs::write(
        repo.join(".git/objects/info/alternates"),
        foreign.to_string_lossy().as_bytes(),
    )?;
    assert_eq!(
        read(Op::Branches).await?["error"]["code"],
        "permission_denied"
    );
    fs::remove_file(repo.join(".git/objects/info/alternates"))?;
    store.remove(&project.path)?;
    assert_eq!(
        read(Op::Branches).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
