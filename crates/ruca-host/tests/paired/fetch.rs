use super::{peer::Peer, *};
use ruca_remote::RuntimeRequest;
use serde_json::json;

#[tokio::test]
async fn exact_branch_and_review_fetches_leave_local_heads_and_unapproved_refs_alone() -> Result<()>
{
    let tmp = tempdir()?;
    let root = ruca_workspace::canonical_path(tmp.path())?;
    let profile = root.join("profile");
    let project = root.join("target");
    let origin = root.join("source");
    let git = |path: &Path, args: &[&str]| -> Result<String> {
        let out = Command::new("git")
            .current_dir(path)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", root.join("empty"))
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()?;
        anyhow::ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(String::from_utf8(out.stdout)?.trim().to_owned())
    };
    for path in [&origin, &project] {
        fs::create_dir(path)?;
        git(path, &["init", "-q", "-b", "main"])?;
        git(path, &["commit", "-qm", "initial", "--allow-empty"])?;
    }
    let source = origin.to_str().unwrap();
    git(&project, &["remote", "add", "origin", source])?;
    let origin_url = git(&project, &["config", "remote.origin.url"])?;
    let original = git(&project, &["rev-parse", "HEAD"])?;
    fs::write(project.join("local"), "dirty")?;
    git(&project, &["add", "local"])?;
    let index = git(&project, &["write-tree"])?;
    let store = Store::new(profile.clone());
    let repo = store.add_as(&project, ProjectKind::Git)?.runtime_id();
    git(&origin, &["branch", "private"])?;
    let base = git(&origin, &["rev-parse", "HEAD"])?;
    git(&origin, &["commit", "-qm", "incoming", "--allow-empty"])?;
    let head = git(&origin, &["rev-parse", "HEAD"])?;
    git(&origin, &["update-ref", "refs/pull/7/head", &head])?;
    git(
        &origin,
        &["update-ref", "refs/merge-requests/9/head", &base],
    )?;
    let runtime = profile.join("link");
    let mobile = profile.join("mobile");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command
        .arg("--allow-fetch-branch")
        .arg(&project)
        .arg(&origin_url)
        .arg("main");
    for (kind, n) in [("pr", "7"), ("mr", "9")] {
        command
            .arg("--allow-fetch-review")
            .arg(&project)
            .arg(&origin_url)
            .args([kind, n]);
    }
    let _host = start_command(
        command,
        &profile,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        &[],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let method = "worktree.prefetchCreateBase";
    let params = json!({"repo":repo,"baseBranch":"origin/main"});
    assert_eq!(
        phone.call(method, params.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(method, json!({"repo":repo,"baseBranch":"origin/private"}))
            .await?["error"]["code"],
        "permission_denied"
    );
    let call = |q| inspect(Offer::read_file(&runtime).unwrap(), q);
    let result = call(RuntimeRequest::WorktreePrefetch {
        repo: repo.clone(),
        branch: "main".into(),
    })
    .await?;
    assert_eq!(result["result"]["commit"], head, "{result}");
    assert_eq!(
        git(&project, &["rev-parse", "refs/remotes/origin/main"])?,
        head
    );
    assert!(!project.join(".git/refs/remotes/origin/private").exists());
    let again = call(RuntimeRequest::GitFetch {
        worktree: project.to_str().unwrap().into(),
        branch: "main".into(),
    })
    .await?;
    assert_eq!(again["result"]["updated"], false, "{again}");
    for (gitlab, number, expected) in [(false, 7, &head), (true, 9, &base)] {
        let reply = call(RuntimeRequest::ReviewBase {
            repo: repo.clone(),
            number,
            gitlab,
        })
        .await?;
        assert_eq!(reply["result"]["commit"], expected.as_str(), "{reply}");
        let reference = reply["result"]["ref"].as_str().unwrap();
        assert!(reference.starts_with("refs/ruca/reviews/"));
        assert_eq!(git(&project, &["rev-parse", reference])?, *expected);
    }
    git(&origin, &["update-ref", "-d", "refs/pull/7/head"])?;
    let gone = peer
        .call("worktree.resolvePrBase", json!({"repo":repo,"prNumber":7}))
        .await?;
    assert_eq!(gone["error"]["code"], "git_fetch_failed");
    assert_eq!(
        gone["error"]["message"],
        "The remote has no such branch or pull request."
    );
    git(&origin, &["update-ref", "refs/heads/main", &base])?;
    assert_eq!(
        peer.call(method, params.clone()).await?["error"]["code"],
        "git_fetch_diverged"
    );
    assert_eq!(
        git(&project, &["rev-parse", "refs/remotes/origin/main"])?,
        head
    );
    git(
        &project,
        &[
            "remote",
            "set-url",
            "origin",
            "https://example.invalid/other",
        ],
    )?;
    assert_eq!(
        peer.call(method, params).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(git(&project, &["rev-parse", "HEAD"])?, original);
    assert_eq!(git(&project, &["write-tree"])?, index);
    assert_eq!(fs::read_to_string(project.join("local"))?, "dirty");
    assert!(!project.join(".git/FETCH_HEAD").exists());
    Ok(())
}

#[tokio::test]
async fn reviewed_fast_forward_preserves_symbolic_head_index_reflogs_and_unrelated_refs()
-> Result<()> {
    for (format, fetch) in [("sha1", true), ("sha256", false)] {
        let temp = tempdir()?;
        let root = ruca_workspace::canonical_path(temp.path())?;
        let profile = root.join("profile");
        let project = root.join("project");
        let origin = root.join("source");
        let git = |path: &Path, args: &[&str]| -> Result<String> {
            let output = Command::new("git")
                .current_dir(path)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", root.join("empty"))
                .args([
                    "-c",
                    "user.name=Tester",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "core.autocrlf=false",
                ])
                .args(args)
                .output()?;
            anyhow::ensure!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            Ok(String::from_utf8(output.stdout)?.trim().to_owned())
        };
        fs::create_dir(&origin)?;
        git(
            &origin,
            &[
                "init",
                "-q",
                "-b",
                "main",
                &format!("--object-format={format}"),
            ],
        )?;
        fs::write(origin.join("readme"), "one\n")?;
        git(&origin, &["add", "readme"])?;
        git(&origin, &["commit", "-qm", "base"])?;
        let base = git(&origin, &["rev-parse", "HEAD"])?;
        git(
            &root,
            &[
                "clone",
                "--quiet",
                "--no-local",
                origin.to_str().unwrap(),
                "project",
            ],
        )?;
        git(&project, &["config", "core.autocrlf", "false"])?;
        git(&project, &["branch", "other"])?;
        let url = git(&project, &["config", "remote.origin.url"])?;
        fs::write(origin.join("readme"), "two\n")?;
        git(&origin, &["commit", "-qam", "step"])?;
        fs::write(origin.join("added"), "three\n")?;
        git(&origin, &["add", "added"])?;
        git(&origin, &["commit", "-qm", "tip"])?;
        let tip = git(&origin, &["rev-parse", "HEAD"])?;
        if !fetch {
            git(&project, &["fetch", "--quiet", "origin"])?;
        }
        git(&project, &["gc", "--quiet"])?;
        let store = Store::new(profile.clone());
        store.add_as(&project, ProjectKind::Git)?;
        let link = profile.join("runtime");
        let mobile = profile.join("mobile");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        cmd.arg("--allow-git-fast-forward")
            .arg(&project)
            .args(["main", &base, &tip]);
        if fetch {
            cmd.arg("--allow-fetch-branch")
                .arg(&project)
                .args([&url, "main"]);
        }
        let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, Some(&mobile), &[])?;
        let mut peer = Peer::open(&link).await?;
        let mut phone = Peer::authenticate(
            ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
            false,
        )
        .await?;
        let params = json!({"worktree":project,"expectedHead":base,"targetHead":tip,"pushTarget":{"remoteName":"origin","branchName":"main"}});
        let fast = "git.fastForward";
        let pull = "git.pull";
        let method = if fetch { pull } else { fast };
        assert_eq!(
            phone.call(method, params.clone()).await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            peer.call("git.checkout", json!({"worktree":project,"branch":"other"}))
                .await?["error"]["code"],
            "permission_denied"
        );
        let mut changed = params.clone();
        changed["targetHead"] = json!(base);
        assert_eq!(
            peer.call(method, changed).await?["error"]["code"],
            "permission_denied"
        );
        let mut changed = params.clone();
        changed["pushTarget"]["branchName"] = "other".into();
        assert_eq!(
            peer.call(method, changed).await?["error"]["code"],
            "permission_denied"
        );
        let mut changed = params.clone();
        changed["force"] = true.into();
        assert_eq!(
            peer.call(method, changed).await?["error"]["code"],
            "invalid_params"
        );
        if fetch {
            assert_eq!(
                peer.call(fast, params.clone()).await?["error"]["code"],
                "git_advance_changed"
            );
            git(
                &origin,
                &["commit", "-qm", "arrived after approval", "--allow-empty"],
            )?;
            assert_eq!(
                peer.call(pull, params.clone()).await?["error"]["code"],
                "git_fetch_changed"
            );
            assert_eq!(git(&project, &["rev-parse", "origin/main"])?, base);
            git(&origin, &["update-ref", "refs/heads/main", &tip])?;
        } else {
            assert_eq!(
                peer.call(pull, params.clone()).await?["error"]["code"],
                "permission_denied"
            );
        }
        fs::write(project.join("readme"), "owner edit\n")?;
        let dirty = peer.call(method, params.clone()).await?;
        assert_eq!(dirty["error"]["code"], "git_switch_dirty", "{dirty}");
        assert_eq!(fs::read_to_string(project.join("readme"))?, "owner edit\n");
        assert_eq!(git(&project, &["rev-parse", "HEAD"])?, base);
        git(&project, &["restore", "--worktree", "readme"])?;
        let lock = project.join(".git/refs/heads/main.lock");
        fs::write(&lock, "another writer")?;
        assert_eq!(
            peer.call(fast, params.clone()).await?["error"]["code"],
            "git_switch_busy"
        );
        assert_eq!(fs::read_to_string(&lock)?, "another writer");
        fs::remove_file(lock)?;
        git(
            &project,
            &[
                "config",
                "remote.origin.url",
                "https://example.invalid/changed",
            ],
        )?;
        assert_eq!(
            peer.call(fast, params.clone()).await?["error"]["code"],
            "git_advance_changed"
        );
        git(&project, &["config", "remote.origin.url", &url])?;
        let log = project.join(".git/logs/refs/heads/main");
        let original = fs::read(&log)?;
        let request = RuntimeRequest::GitAdvance {
            worktree: project.to_str().unwrap().into(),
            branch: "main".into(),
            expected_head: base.clone(),
            target_head: tip.clone(),
            fetch,
        };
        let result = inspect(Offer::read_file(&link)?, request).await?;
        assert_eq!(result["result"]["advanced"], true, "{format}: {result}");
        assert_eq!(result["result"]["head"], tip);
        assert_eq!(git(&project, &["symbolic-ref", "HEAD"])?, "refs/heads/main");
        assert_eq!(git(&project, &["rev-parse", "HEAD"])?, tip);
        assert_eq!(git(&project, &["rev-parse", "other"])?, base);
        assert_eq!(git(&project, &["rev-parse", "HEAD@{1}"])?, base);
        assert_eq!(git(&project, &["rev-parse", "main@{1}"])?, base);
        assert_eq!(git(&project, &["status", "--porcelain"])?, "");
        assert_eq!(fs::read_to_string(project.join("added"))?, "three\n");
        let updated = fs::read(&log)?;
        assert!(updated.starts_with(&original) && updated.len() > original.len());
        let again = peer.call(fast, params.clone()).await?;
        assert_eq!(again["result"]["advanced"], false, "{again}");
        assert_eq!(fs::read(&log)?, updated);
        assert!(!git(&project, &["branch", "--list"])?.contains("ruca-forward-"));
        // Even a grant matching the request and tracking ref cannot rewind the branch.
        let backward = profile.join("backward");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        cmd.arg("--allow-git-fast-forward")
            .arg(&project)
            .args(["main", &tip, &base]);
        let _backward = start_command(cmd, &profile, "127.0.0.1:0", &backward, None, &[])?;
        git(
            &project,
            &["update-ref", "refs/remotes/origin/main", &base, &tip],
        )?;
        let mut backward_params = params.clone();
        backward_params["expectedHead"] = json!(tip);
        backward_params["targetHead"] = json!(base);
        let mut bad = Peer::open(&backward).await?;
        assert_eq!(
            bad.call(fast, backward_params).await?["error"]["code"],
            "git_advance_diverged"
        );
        assert_eq!(git(&project, &["rev-parse", "HEAD"])?, tip);
        assert_eq!(fs::read(&log)?, updated);
        git(
            &project,
            &["update-ref", "refs/remotes/origin/main", &tip, &base],
        )?;
        let switch = profile.join("checkout");
        let _switch = start(
            &profile,
            "127.0.0.1:0",
            &switch,
            None,
            false,
            &[("--switch-git-branches", &project)],
        )?;
        let mut client = Peer::open(&switch).await?;
        assert_eq!(
            client.call(fast, params.clone()).await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            client
                .call(
                    "git.checkout",
                    json!({"worktree":project,"branch":base,"detached":true})
                )
                .await?["error"]["code"],
            "invalid_params"
        );
        let switched = inspect(
            Offer::read_file(&switch)?,
            RuntimeRequest::Git {
                worktree: project.to_str().unwrap().into(),
                operation: ruca_remote::GitOperation::Checkout {
                    branch: "other".into(),
                },
            },
        )
        .await?;
        assert_eq!(switched["result"]["head"], base, "{switched}");
        assert_eq!(
            git(&project, &["symbolic-ref", "HEAD"])?,
            "refs/heads/other"
        );
        assert_eq!(
            peer.call(fast, params.clone()).await?["error"]["code"],
            "git_advance_changed"
        );
        assert_eq!(git(&project, &["rev-parse", "HEAD"])?, base);
    }
    Ok(())
}
