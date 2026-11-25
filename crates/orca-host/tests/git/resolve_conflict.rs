use super::*;
use std::io::Write;

// Use real Git merges and a second Git client to inspect every stage, independent of libgit2.
#[tokio::test]
async fn resolve_only_the_approved_conflict_version_and_choice() -> Result<()> {
    let tmp = tempdir()?;
    let repo = tmp.path().join("repo");
    let profile = tmp.path().join("profile");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-qb", "main"])?;
    git(&repo, &["config", "user.name", "Fixture"])?;
    git(&repo, &["config", "user.email", "fixture@example.invalid"])?;
    let names = [
        "α",
        "keep",
        "delete",
        "absent",
        "stale",
        "replaced",
        "stages",
        "unselected",
        "reregister",
    ];
    for n in names {
        fs::write(repo.join(n), "base\n")?;
    }
    git(&repo, &["add", "."])?;
    git(&repo, &["commit", "-qm", "base"])?;
    git(&repo, &["switch", "-qc", "topic"])?;
    for n in ["keep", "delete", "absent"] {
        fs::remove_file(repo.join(n))?;
    }
    for n in [
        "α",
        "stale",
        "replaced",
        "stages",
        "unselected",
        "reregister",
    ] {
        fs::write(repo.join(n), "topic\n")?;
    }
    git(&repo, &["commit", "-qam", "topic"])?;
    git(&repo, &["switch", "-q", "main"])?;
    for n in names {
        fs::write(repo.join(n), "main\n")?;
    }
    git(&repo, &["commit", "-qam", "main"])?;
    let merge = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["merge", "topic"])
        .output()?;
    assert_eq!(merge.status.code(), Some(1));
    for n in ["α", "stale", "replaced", "stages", "reregister"] {
        fs::write(repo.join(n), "operator merged\n")?;
    }
    fs::remove_file(repo.join("absent"))?;
    let store = Store::new(profile.clone());
    let project = store.add(&repo)?;
    let link = profile.join("runtime.link");
    let mobile = profile.join("mobile.link");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    for (name, choice) in [
        ("α", "mark_resolved"),
        ("keep", "keep_file"),
        ("delete", "keep_deletion"),
        ("absent", "keep_deletion"),
        ("stale", "mark_resolved"),
        ("replaced", "mark_resolved"),
        ("stages", "mark_resolved"),
        ("reregister", "mark_resolved"),
    ] {
        command
            .arg("--resolve-git-conflict")
            .arg(&repo)
            .args([name, choice]);
    }
    let _host = start_command(&profile, &link, &mobile, command)?;
    let encoded = fs::read_to_string(&mobile)?;
    let mut offer: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(encoded.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    offer["scope"] = "runtime".into();
    let mobile_hint = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(offer.to_string())
    );
    let call = |credential: &Path, worktree: &Path, path: &str, resolution: &str| {
        inspect(
            if credential == mobile {
                Offer::read(mobile_hint.as_bytes())
            } else {
                Offer::read_file(credential)
            }
            .unwrap(),
            RuntimeRequest::Git {
                worktree: worktree.to_str().unwrap().to_owned(),
                operation: Op::ResolveConflict {
                    path: path.into(),
                    resolution: resolution.into(),
                },
            },
        )
    };
    for (credential, worktree, path, choice) in [
        (&link, &repo, "unselected", "mark_resolved"),
        (&link, &repo, "α", "keep_deletion"),
        (&mobile, &repo, "α", "mark_resolved"),
        (&link, &profile, "α", "mark_resolved"),
    ] {
        assert_eq!(
            call(credential, worktree, path, choice).await?["error"]["code"],
            "permission_denied"
        );
    }
    let untouched = git(&repo, &["ls-files", "-u", "--", "unselected"])?;
    assert!(!untouched.is_empty());
    fs::write(repo.join("unrelated"), "stage after approval")?;
    git(&repo, &["add", "unrelated"])?;
    let concurrent = git(&repo, &["ls-files", "--stage", "--", "unrelated"])?;
    let lock = repo.join(".git/index.lock");
    fs::write(&lock, "other writer")?;
    assert_eq!(
        call(&link, &repo, "delete", "keep_deletion").await?["error"]["code"],
        "git_index_locked"
    );
    assert_eq!(fs::read(&lock)?, b"other writer");
    assert_eq!(fs::read(repo.join("delete"))?, b"main\n");
    fs::remove_file(&lock)?;
    fs::write(repo.join("stale"), "different bytes\n")?;
    fs::rename(repo.join("replaced"), repo.join("original"))?;
    fs::copy(repo.join("original"), repo.join("replaced"))?;
    // Replace only the second stage. The path remains conflicted with the same worktree bytes.
    let stages_before = git(&repo, &["ls-files", "-u", "--", "stages"])?;
    let theirs = stages_before
        .lines()
        .find(|line| line.contains(" 3\tstages"))
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap();
    let mut update = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["update-index", "--index-info"])
        .stdin(Stdio::piped())
        .spawn()?;
    writeln!(update.stdin.take().unwrap(), "100644 {theirs} 2\tstages")?;
    assert!(update.wait()?.success());
    let stages_after = git(&repo, &["ls-files", "-u", "--", "stages"])?;
    assert_eq!(stages_after.lines().count(), 3);
    assert_ne!(stages_before, stages_after);
    for n in ["stale", "replaced", "stages"] {
        assert_eq!(
            call(&link, &repo, n, "mark_resolved").await?["error"]["code"],
            "git_conflict_changed"
        );
    }
    for (n, choice) in [
        ("α", "mark_resolved"),
        ("keep", "keep_file"),
        ("delete", "keep_deletion"),
        ("absent", "keep_deletion"),
    ] {
        let reply = call(&link, &repo, n, choice).await?;
        assert_eq!(reply["result"], json!({"ok":true}), "{n}: {reply}");
        assert!(git(&repo, &["ls-files", "-u", "--", n])?.is_empty());
        assert_eq!(
            call(&link, &repo, n, choice).await?["error"]["code"],
            "git_conflict_changed"
        );
    }
    for n in ["delete", "absent"] {
        assert!(!repo.join(n).exists());
        assert!(git(&repo, &["ls-files", "--stage", "--", n])?.is_empty());
    }
    assert_eq!(git(&repo, &["show", ":keep"])?, "main");
    assert_eq!(git(&repo, &["show", ":α"])?, "operator merged");
    assert_eq!(
        git(&repo, &["ls-files", "--stage", "--", "unrelated"])?,
        concurrent
    );
    assert_eq!(
        git(&repo, &["ls-files", "-u", "--", "unselected"])?,
        untouched
    );
    let recovery = fs::read_dir(profile.join("git-conflict-recovery"))?
        .next()
        .unwrap()?
        .path();
    assert_eq!(fs::read(recovery.join("entry"))?, b"main\n");
    let origin: Value = serde_json::from_slice(&fs::read(recovery.join("origin.json"))?)?;
    assert_eq!(origin["filePath"], "delete");
    store.remove(&project.path)?;
    store.add(&repo)?;
    assert_eq!(
        call(&link, &repo, "reregister", "mark_resolved").await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}
