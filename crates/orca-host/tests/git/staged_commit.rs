use super::*;

fn host(profile: &Path, repo: &Path, path: &Path, link: &Path, mobile: &Path) -> Result<Host> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", path.join("empty.gitconfig"))
        .arg("--allow-git-commit")
        .arg(repo);
    start_command(profile, link, mobile, cmd)
}
fn send(link: &Path, repo: &Path, message: &str) -> impl Future<Output = Result<Value>> + use<> {
    inspect(
        Offer::read_file(link).unwrap(),
        RuntimeRequest::Git {
            worktree: repo.to_str().unwrap().to_owned(),
            operation: Op::Commit {
                message: message.to_owned(),
            },
        },
    )
}
#[tokio::test]
async fn commits_only_the_approved_staged_tree_and_replays_one_result() -> Result<()> {
    for format in ["sha1", "sha256"] {
        let t = tempdir()?;
        let d = t.path();
        let profile = d.join("profile");
        let repo = d.join("repo");
        fs::create_dir(&repo)?;
        git(
            &repo,
            &["init", "-qb", "main", &format!("--object-format={format}")],
        )?;
        git(&repo, &["config", "user.name", "Owner"])?;
        git(&repo, &["config", "user.email", "owner@example.invalid"])?;
        let store = Store::new(profile.clone());
        store.add(&repo)?;
        fs::write(repo.join("selected"), "approved bytes\n")?;
        git(&repo, &["add", "selected"])?;
        let tree = git(&repo, &["write-tree"])?;
        let link = profile.join("initial.link");
        let _initial = host(&profile, &repo, d, &link, &profile.join("initial.mobile"))?;
        let encoded = fs::read_to_string(profile.join("initial.mobile"))?;
        let mut hint: Value = serde_json::from_slice(
            &URL_SAFE_NO_PAD.decode(encoded.trim().strip_prefix("ruca://pair?code=").unwrap())?,
        )?;
        hint["scope"] = "runtime".into();
        let fake = format!(
            "ruca://pair?code={}",
            URL_SAFE_NO_PAD.encode(hint.to_string())
        );
        let mobile = inspect(
            Offer::read(fake.as_bytes())?,
            RuntimeRequest::Git {
                worktree: repo.to_str().unwrap().into(),
                operation: Op::Commit {
                    message: "first".into(),
                },
            },
        )
        .await?;
        assert_eq!(mobile["error"]["code"], "permission_denied");
        assert_eq!(
            send(&link, &profile, "first").await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            send(&link, &repo, "  ").await?["error"]["code"],
            "invalid_params"
        );
        fs::write(repo.join("selected"), "unstaged editor content\n")?;
        fs::write(repo.join("other"), "unrelated")?;
        git(&repo, &["add", "other"])?;
        assert_eq!(
            send(&link, &repo, "first").await?["result"]["success"],
            false
        );
        git(&repo, &["rm", "--cached", "other"])?;
        let repeated = "한글 initial\n\nBody line\n";
        let (a, b) = tokio::join!(send(&link, &repo, repeated), send(&link, &repo, repeated));
        for reply in [a?, b?] {
            assert_eq!(reply["result"], json!({"success":true}), "{reply}");
        }
        let id = git(&repo, &["rev-parse", "HEAD"])?;
        assert_eq!(git(&repo, &["rev-parse", "HEAD^{tree}"])?, tree);
        assert_eq!(git(&repo, &["show", "HEAD:selected"])?, "approved bytes");
        assert_eq!(
            git(&repo, &["log", "-1", "--format=%B"])?,
            repeated.trim_end()
        );
        assert_eq!(
            git(&repo, &["show", "-s", "--format=%an <%ae>"])?,
            "Owner <owner@example.invalid>"
        );
        assert_eq!(
            fs::read(repo.join("selected"))?,
            b"unstaged editor content\n"
        );
        for log in ["HEAD", "refs/heads/main"] {
            assert_eq!(git(&repo, &["reflog", "show", "--format=%H", log])?, id);
        }
        git(&repo, &["add", "other"])?;
        assert_eq!(
            send(&link, &repo, repeated).await?["result"]["success"],
            true
        );
        assert_eq!(
            send(&link, &repo, "different").await?["result"]["success"],
            false
        );
        assert_eq!(git(&repo, &["rev-list", "--count", "HEAD"])?, "1");
        let link = profile.join("next.link");
        let _normal = host(&profile, &repo, d, &link, &profile.join("next.mobile"))?;
        let lock = repo.join(".git/logs/HEAD.lock");
        fs::write(&lock, "a different writer")?;
        assert_eq!(
            send(&link, &repo, "second").await?["result"]["success"],
            false
        );
        assert_eq!(fs::read(&lock)?, b"a different writer");
        fs::remove_file(lock)?;
        git(&repo, &["config", "hook.guard.event", "pre-commit"])?;
        git(&repo, &["config", "hook.guard.command", "exit 99"])?;
        assert_eq!(
            send(&link, &repo, "second").await?["result"]["success"],
            false
        );
        git(&repo, &["config", "--remove-section", "hook.guard"])?;
        git(&repo, &["config", "commit.gpgsign", "true"])?;
        assert_eq!(
            send(&link, &repo, "second").await?["result"]["success"],
            false
        );
        git(&repo, &["config", "--unset", "commit.gpgsign"])?;
        git(&repo, &["config", "core.sharedRepository", "group"])?;
        assert_eq!(
            send(&link, &repo, "second").await?["result"]["success"],
            false
        );
        git(&repo, &["config", "--unset", "core.sharedRepository"])?;
        let hook = repo.join(".git/hooks/commit-msg");
        fs::write(&hook, "#!/bin/sh\nexit 2\n")?;
        assert_eq!(
            send(&link, &repo, "second").await?["result"]["success"],
            false
        );
        fs::remove_file(hook)?;
        git(&repo, &["branch", "same-tip"])?;
        git(&repo, &["symbolic-ref", "HEAD", "refs/heads/same-tip"])?;
        assert_eq!(
            send(&link, &repo, "second").await?["result"]["success"],
            false
        );
        git(&repo, &["symbolic-ref", "HEAD", "refs/heads/main"])?;
        let before_head = fs::read(repo.join(".git/logs/HEAD"))?;
        let before_branch = fs::read(repo.join(".git/logs/refs/heads/main"))?;
        let next = send(&link, &repo, "second").await?;
        assert_eq!(next["result"], json!({"success":true}), "{next}");
        assert_eq!(git(&repo, &["rev-parse", "HEAD^"])?, id);
        assert_eq!(git(&repo, &["show", "HEAD:other"])?, "unrelated");
        for (name, before) in [("HEAD", before_head), ("refs/heads/main", before_branch)] {
            let after = fs::read(repo.join(".git/logs").join(name))?;
            let line = std::str::from_utf8(
                after
                    .strip_prefix(before.as_slice())
                    .expect("earlier log entries must be unchanged"),
            )?;
            assert_eq!(line.lines().count(), 1);
            assert!(line.ends_with("\tcommit: second\n"), "{line}");
        }
        git(&repo, &["add", "selected"])?;
        let stale = profile.join("stale.link");
        let _stale = host(&profile, &repo, d, &stale, &profile.join("stale.mobile"))?;
        git(&repo, &["commit", "-qm", "independent owner commit"])?;
        let own = git(&repo, &["rev-parse", "HEAD"])?;
        assert_eq!(
            send(&stale, &repo, "third").await?["result"]["success"],
            false
        );
        assert_eq!(git(&repo, &["rev-parse", "HEAD"])?, own);
        store.remove(&repo)?;
        store.add(&repo)?;
        assert_eq!(
            send(&link, &repo, "second").await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}
