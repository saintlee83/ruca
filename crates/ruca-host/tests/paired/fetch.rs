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
    assert_eq!(
        peer.call("worktree.resolvePrBase", json!({"repo":repo,"prNumber":7}))
            .await?["error"]["code"],
        "git_fetch_failed"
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
