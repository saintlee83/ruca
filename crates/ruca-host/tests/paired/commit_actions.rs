use super::{peer::Peer, *};
use ruca_remote::RuntimeRequest;
use serde_json::json;
use uuid::Uuid;

fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let run = Command::new("git")
        .current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", repo.parent().unwrap().join("empty"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(args)
        .output()?;
    anyhow::ensure!(
        run.status.success(),
        "Fixture Git {args:?} failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    Ok(String::from_utf8(run.stdout)?.trim().to_owned())
}

struct Project {
    profile: std::path::PathBuf,
    root: std::path::PathBuf,
    head: String,
    target: String,
}
impl Project {
    fn new(parent: &Path, format: &str, conflict: bool) -> Result<Self> {
        let profile = parent.join("profile");
        let root = parent.join("project");
        fs::create_dir(&root)?;
        git(
            &root,
            &[
                "init",
                "-q",
                "-b",
                "main",
                &format!("--object-format={format}"),
            ],
        )?;
        for (key, value) in [
            ("user.name", "Owner"),
            ("user.email", "owner@example.invalid"),
            ("core.autocrlf", "false"),
        ] {
            git(&root, &["config", key, value])?;
        }
        fs::write(
            root.join("both"),
            "first\nunchanged\nmiddle\nunchanged\nlast\n",
        )?;
        git(&root, &["add", "both"])?;
        git(&root, &["commit", "-qm", "base"])?;
        git(&root, &["switch", "-qc", "topic"])?;
        fs::write(
            root.join("both"),
            "incoming\nunchanged\nmiddle\nunchanged\nlast\n",
        )?;
        fs::write(root.join("added"), "hello\n")?;
        git(&root, &["add", "both", "added"])?;
        git(
            &root,
            &[
                "commit",
                "-qm",
                "새 기능",
                "--author",
                "Contributor <dev@example.invalid>",
            ],
        )?;
        let target = git(&root, &["rev-parse", "HEAD"])?;
        git(&root, &["switch", "-q", "main"])?;
        fs::write(
            root.join("both"),
            if conflict {
                "different\nunchanged\nmiddle\nunchanged\nlast\n"
            } else {
                "first\nunchanged\nmiddle\nunchanged\nlocal\n"
            },
        )?;
        git(&root, &["commit", "-qam", "local"])?;
        let head = git(&root, &["rev-parse", "HEAD"])?;
        Store::new(profile.clone()).add_as(&root, ProjectKind::Git)?;
        Ok(Self {
            profile,
            root,
            head,
            target,
        })
    }
    fn host(&self, action: &str, head: &str, source: &str) -> Result<Host> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        cmd.env(
            "GIT_CONFIG_GLOBAL",
            self.root.parent().unwrap().join("empty"),
        )
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .arg("--allow-git-commit-action")
        .arg(&self.root)
        .args(["main", head, action, source]);
        start_command(
            cmd,
            &self.profile,
            "127.0.0.1:0",
            &self.profile.join(action),
            Some(&self.profile.join(format!("{action}.mobile"))),
            &[],
        )
    }
    async fn request(&self, action: &str, source: &str, approval: Option<Uuid>) -> Result<Value> {
        inspect(
            Offer::read_file(&self.profile.join(action))?,
            RuntimeRequest::GitCommitAction {
                worktree: self.root.to_str().unwrap().to_owned(),
                commit_id: source.into(),
                revert: action == "revert",
                approval,
            },
        )
        .await
    }
}

#[tokio::test]
async fn cherry_pick_and_revert_use_the_previewed_tree_and_leave_other_refs_and_index_clean()
-> Result<()> {
    for format in ["sha1", "sha256"] {
        let t = tempdir()?;
        let p = Project::new(&ruca_workspace::canonical_path(t.path())?, format, false)?;
        let run = |args: &[&str]| git(&p.root, args);
        let pick = "cherry-pick";
        let host = p.host(pick, &p.head, &p.target)?;
        let mut peer = Peer::open(&p.profile.join(pick)).await?;
        let mut mobile = Peer::authenticate(
            ruca_transport::offer::ParsedOffer::read_for(
                fs::File::open(p.profile.join("cherry-pick.mobile"))?,
                "mobile",
            )?,
            false,
        )
        .await?;
        let preview = "ruca.git.commitActionPreview";
        let params = json!({"worktree":p.root,"operation":pick,"commitId":p.target});
        assert_eq!(
            mobile.call(preview, params.clone()).await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            p.request(pick, &p.head, None).await?["error"]["code"],
            "permission_denied"
        );
        let before = run(&["write-tree"])?;
        let original_index = fs::read(p.root.join(".git/index"))?;
        let count = run(&["count-objects", "-v"])?;
        let reply = p.request(pick, &p.target, None).await?;
        assert_eq!(reply["ok"], true, "{reply}");
        let proposed = &reply["result"];
        assert_eq!(proposed["expectedHead"], p.head);
        assert_eq!(proposed["paths"], json!(["added", "both"]));
        assert_eq!(proposed["subject"], "새 기능");
        assert_eq!(run(&["count-objects", "-v"])?, count);
        assert_eq!(fs::read(p.root.join(".git/index"))?, original_index);
        assert_eq!(run(&["rev-parse", "HEAD"])?, p.head);
        assert!(!p.root.join("added").exists());
        assert_eq!(&peer.call(preview, params).await?["result"], proposed);
        let token = serde_json::from_value::<Uuid>(proposed["approval"].clone())?;
        let apply = json!({"worktree":p.root,"commitId":p.target,"approval":token});
        assert_eq!(
            mobile.call("git.cherryPick", apply.clone()).await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            peer.call("git.revert", apply).await?["error"]["code"],
            "permission_denied"
        );
        assert_eq!(
            p.request(pick, &p.target, Some(Uuid::new_v4())).await?["error"]["code"],
            "permission_denied"
        );
        fs::write(p.root.join("added"), "keep me")?;
        assert_eq!(
            p.request(pick, &p.target, Some(token)).await?["error"]["code"],
            "git_switch_dirty"
        );
        assert_eq!(fs::read_to_string(p.root.join("added"))?, "keep me");
        assert_eq!(run(&["count-objects", "-v"])?, count);
        assert_eq!(fs::read(p.root.join(".git/index"))?, original_index);
        fs::remove_file(p.root.join("added"))?;
        run(&["config", "commit.gpgsign", "true"])?;
        assert_eq!(p.request(pick, &p.target, Some(token)).await?["ok"], false);
        run(&["config", "commit.gpgsign", "false"])?;
        assert_eq!(run(&["rev-parse", "HEAD"])?, p.head);
        let done = p.request(pick, &p.target, Some(token)).await?;
        assert_eq!(done["result"]["success"], true, "{done}");
        assert!(fs::read_dir(&p.profile)?.all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("commit-preview-")
        }));
        let head = run(&["rev-parse", "HEAD"])?;
        assert_eq!(proposed["candidate"], head);
        assert_eq!(proposed["tree"], run(&["write-tree"])?);
        assert_eq!(
            run(&["log", "-1", "--format=%an %cn"])?,
            "Contributor Owner"
        );
        assert_eq!(run(&["rev-parse", "HEAD^"])?, p.head);
        assert_eq!(run(&["rev-parse", "topic"])?, p.target);
        assert_eq!(run(&["symbolic-ref", "HEAD"])?, "refs/heads/main");
        assert_eq!(run(&["status", "--porcelain"])?, "");
        assert_eq!(
            fs::read_to_string(p.root.join("both"))?,
            "incoming\nunchanged\nmiddle\nunchanged\nlocal\n"
        );
        assert_eq!(
            p.request(pick, &p.target, Some(token)).await?["result"]["replayed"],
            true
        );
        assert_eq!(run(&["rev-parse", "HEAD"])?, head);
        drop(host);
        let _host = p.host("revert", &head, &head)?;
        let rev = p.request("revert", &head, None).await?;
        assert_eq!(rev["result"]["tree"], before, "{rev}");
        let key = serde_json::from_value(rev["result"]["approval"].clone())?;
        let done = p.request("revert", &head, Some(key)).await?;
        assert_eq!(done["result"]["success"], true, "{done}");
        assert_eq!(run(&["rev-parse", "HEAD^"])?, head);
        assert_eq!(run(&["rev-parse", "HEAD^{tree}"])?, before);
        assert_eq!(run(&["write-tree"])?, before);
        assert!(run(&["log", "-1", "--format=%B"])?.contains(&head));
        assert_eq!(run(&["status", "--porcelain"])?, "");
        assert!(!p.root.join("added").exists());
        assert!(run(&["reflog", "show", "--format=%gs", "-1", "main"])?.starts_with("revert:"));
        run(&["fsck", "--full"])?;
    }
    Ok(())
}

#[tokio::test]
async fn a_conflict_never_reaches_worktree_index_or_sequencer() -> Result<()> {
    let t = tempdir()?;
    let p = Project::new(&ruca_workspace::canonical_path(t.path())?, "sha1", true)?;
    let _host = p.host("cherry-pick", &p.head, &p.target)?;
    let index = fs::read(p.root.join(".git/index"))?;
    let bytes = fs::read(p.root.join("both"))?;
    let result = p.request("cherry-pick", &p.target, None).await?;
    assert_eq!(result["error"]["code"], "git_action_conflict", "{result}");
    assert_eq!(fs::read(p.root.join("both"))?, bytes);
    assert_eq!(fs::read(p.root.join(".git/index"))?, index);
    for name in [
        "added",
        ".git/CHERRY_PICK_HEAD",
        ".git/REVERT_HEAD",
        ".git/sequencer",
        ".git/index.lock",
    ] {
        assert!(!p.root.join(name).exists(), "{name}");
    }
    assert_eq!(git(&p.root, &["rev-parse", "HEAD"])?, p.head);
    Ok(())
}
