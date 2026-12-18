use super::{peer::Peer, *};
use ruca_remote::{GitOperation, RuntimeRequest};
use serde_json::json;

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join(".no-user-git-config"))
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
#[tokio::test]
async fn exact_discards_restore_the_index_and_preserve_every_original_in_private_recovery()
-> Result<()> {
    for format in ["sha1", "sha256"] {
        let tmp = tempdir()?;
        let profile = tmp.path().join("profile");
        let repo = tmp.path().join("work");
        fs::create_dir(&repo)?;
        let run = |args: &[&str]| git(&repo, args);
        run(&["init", "-qb", "main", &format!("--object-format={format}")])?;
        run(&["config", "core.autocrlf", "false"])?;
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
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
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
