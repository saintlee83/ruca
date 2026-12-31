use super::{peer::Peer, *};
use ruca_remote::{GitOperation, RuntimeRequest};
use serde_json::json;

// The host also launches Git when it rechecks the approved worktree.
// Give both processes the same isolated configuration.
fn command(program: &str, root: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            root.parent().unwrap().join("fixture.gitconfig"),
        );
    for name in [
        "GIT_CONFIG",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        cmd.env_remove(name);
    }
    cmd
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let out = command("git", root)
        .current_dir(root)
        .args([
            "-c",
            "user.email=qa@example.invalid",
            "-c",
            "user.name=Fixture",
        ])
        .args(args)
        .output()?;
    anyhow::ensure!(
        out.status.success(),
        "Fixture Git failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?.trim().into())
}

fn repository(base: &Path, format: &str) -> Result<std::path::PathBuf> {
    let repo = base.join("work");
    fs::create_dir(&repo)?;
    let empty = base.join("fixture.gitconfig");
    fs::write(&empty, "")?;
    git(
        &repo,
        &["init", "-qb", "main", &format!("--object-format={format}")],
    )?;
    git(&repo, &["config", "core.autocrlf", "false"])?;
    // libgit2's default excludes and attributes can also come from the user's home.
    for setting in ["core.excludesFile", "core.attributesFile"] {
        git(&repo, &["config", setting, empty.to_str().unwrap()])?;
    }
    Ok(repo)
}

#[tokio::test]
async fn exact_discards_restore_the_index_and_preserve_every_original_in_private_recovery()
-> Result<()> {
    for format in ["sha1", "sha256"] {
        let tmp = tempdir()?;
        let base = ruca_workspace::canonical_path(tmp.path())?;
        let profile = base.join("profile");
        let repo = repository(&base, format)?;
        let run = |args: &[&str]| git(&repo, args);
        fs::write(repo.join(".gitignore"), "ignored.txt\n")?;
        for file in ["working", "deleted", "one", "stale", "staged", "outside"] {
            fs::write(repo.join(file), "base\n")?;
        }
        run(&["add", "."])?;
        run(&["commit", "-qm", "base"])?;
        let head = run(&["rev-parse", "HEAD"])?;
        fs::write(repo.join("working"), "staged version\n")?;
        run(&["add", "working"])?;
        fs::remove_file(repo.join("deleted"))?;
        for file in [
            "working",
            "one",
            "stale",
            "staged",
            "outside",
            "ignored.txt",
        ] {
            fs::write(repo.join(file), format!("private change to {file}\n"))?;
        }
        fs::write(repo.join("untracked"), [0, 1, 255])?;
        let store = Store::new(profile.clone());
        store.add_as(&repo, ProjectKind::Git)?;
        let link = profile.join("link");
        let mobile = profile.join("mobile");
        let mut cmd = command(env!("CARGO_BIN_EXE_ruca-host"), &repo);
        for name in ["working", "deleted", "one", "stale", "staged"] {
            cmd.arg("--allow-git-discard")
                .arg(&repo)
                .args([name, "tracked"]);
        }
        cmd.arg("--allow-git-discard")
            .arg(&repo)
            .args(["untracked", "untracked"]);
        let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, Some(&mobile), &[])?;
        let mut peer = Peer::open(&link).await?;
        let mut phone = Peer::authenticate(
            ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
            false,
        )
        .await?;
        let single = "git.discard";
        let bulk = "git.bulkDiscard";
        let p = |name: &str| json!({"worktree":repo,"filePath":name});
        assert_eq!(
            phone.call(single, p("one")).await?["error"]["code"],
            "permission_denied"
        );
        for name in [
            "ignored.txt",
            "../outside",
            "outside",
            ".git/HEAD",
            "WORKING",
        ] {
            assert_eq!(
                peer.call(single, p(name)).await?["error"]["code"],
                "permission_denied"
            );
        }
        let empty = json!({"worktree":repo,"filePaths":[]});
        assert_eq!(
            peer.call(bulk, empty).await?["error"]["code"],
            "invalid_params"
        );
        fs::write(repo.join("stale"), "changed after review")?;
        assert_eq!(
            peer.call(bulk, json!({"worktree":repo,"filePaths":["one","stale"]}))
                .await?["ok"],
            false
        );
        assert_eq!(
            fs::read_to_string(repo.join("one"))?,
            "private change to one\n"
        );
        assert_eq!(
            fs::read_to_string(repo.join("stale"))?,
            "changed after review"
        );
        run(&["add", "staged"])?;
        assert_eq!(peer.call(single, p("staged")).await?["ok"], false);
        let index = run(&["write-tree"])?;
        let lock = repo.join(".git/index.lock");
        fs::write(&lock, "owned")?;
        assert_eq!(
            peer.call(single, p("one")).await?["error"]["code"],
            "git_discard_busy"
        );
        assert_eq!(fs::read_to_string(&lock)?, "owned");
        fs::remove_file(&lock)?;
        let one = peer.call(single, p("one")).await?;
        assert_eq!(one["ok"], true, "{one}");
        assert_eq!(fs::read_to_string(repo.join("one"))?, "base\n");
        fs::write(repo.join("one"), "a later edit")?;
        assert_eq!(peer.call(single, p("one")).await?["result"], one["result"]);
        assert_eq!(fs::read_to_string(repo.join("one"))?, "a later edit");
        let request = RuntimeRequest::Git {
            worktree: repo.to_str().unwrap().into(),
            operation: GitOperation::Discard {
                paths: vec!["working".into(), "deleted".into(), "untracked".into()],
            },
        };
        let result = inspect(Offer::read_file(&link)?, request).await?;
        assert_eq!(result["ok"], true, "{format}: {result}");
        assert_eq!(result["result"]["indexChanged"], false);
        assert!(!result.to_string().contains("private change"));
        assert_eq!(
            fs::read_to_string(repo.join("working"))?,
            "staged version\n"
        );
        assert_eq!(fs::read_to_string(repo.join("deleted"))?, "base\n");
        assert_eq!(
            fs::read_to_string(repo.join("outside"))?,
            "private change to outside\n"
        );
        assert!(!repo.join("untracked").exists());
        assert_eq!(run(&["rev-parse", "HEAD"])?, head);
        assert_eq!(run(&["write-tree"])?, index);
        let recovery = profile
            .join("git-discard-recovery")
            .join(result["result"]["recoveryId"].as_str().unwrap());
        let record: Value = serde_json::from_slice(&fs::read(recovery.join("origin.json"))?)?;
        for row in record["files"].as_array().unwrap() {
            match row["path"].as_str().unwrap() {
                "working" => assert_eq!(
                    fs::read_to_string(recovery.join(row["original"].as_str().unwrap()))?,
                    "private change to working\n"
                ),
                "untracked" => assert_eq!(
                    fs::read(recovery.join(row["original"].as_str().unwrap()))?,
                    [0, 1, 255]
                ),
                "deleted" => assert!(row["original"].is_null()),
                _ => panic!("unselected file"),
            }
        }
        assert_eq!(peer.call(single, p("untracked")).await?["ok"], false);
        store.remove(&repo)?;
        store.add_as(&repo, ProjectKind::Git)?;
        assert_eq!(
            peer.call(single, p("one")).await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_untracked_file_ignored_after_approval_blocks_the_entire_discard() -> Result<()> {
    for format in ["sha1", "sha256"] {
        let tmp = tempdir()?;
        let base = ruca_workspace::canonical_path(tmp.path())?;
        let profile = base.join("profile");
        let repo = repository(&base, format)?;
        fs::write(repo.join("tracked.txt"), "base\n")?;
        git(&repo, &["add", "tracked.txt"])?;
        git(&repo, &["commit", "-qm", "base"])?;
        fs::write(repo.join("tracked.txt"), "local edit\n")?;
        fs::write(repo.join("untracked.txt"), "private draft\n")?;
        let head = git(&repo, &["rev-parse", "HEAD"])?;
        let index = fs::read(repo.join(".git/index"))?;
        Store::new(profile.clone()).add_as(&repo, ProjectKind::Git)?;
        let link = profile.join("link");
        let mut cmd = command(env!("CARGO_BIN_EXE_ruca-host"), &repo);
        for (file, kind) in [("tracked.txt", "tracked"), ("untracked.txt", "untracked")] {
            cmd.arg("--allow-git-discard").arg(&repo).args([file, kind]);
        }
        let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, None, &[])?;
        let mut peer = Peer::open(&link).await?;
        // Startup has captured both originals. Only the ignore rule changes.
        fs::write(repo.join(".gitignore"), "/untracked.txt\n")?;
        assert_eq!(
            git(&repo, &["check-ignore", "--", "untracked.txt"])?,
            "untracked.txt"
        );
        let result = peer
            .call(
                "git.bulkDiscard",
                json!({"worktree":repo,"filePaths":["tracked.txt","untracked.txt"]}),
            )
            .await?;
        assert_eq!(
            result["error"]["code"], "permission_denied",
            "{format}: {result}"
        );
        assert_eq!(
            fs::read_to_string(repo.join("tracked.txt"))?,
            "local edit\n"
        );
        assert_eq!(
            fs::read_to_string(repo.join("untracked.txt"))?,
            "private draft\n"
        );
        assert_eq!(git(&repo, &["rev-parse", "HEAD"])?, head);
        assert_eq!(fs::read(repo.join(".git/index"))?, index);
        assert!(
            fs::read_dir(profile.join("git-discard-recovery"))?
                .next()
                .is_none()
        );
    }
    Ok(())
}
