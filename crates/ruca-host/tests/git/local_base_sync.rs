#![cfg(any(target_os = "linux", target_os = "macos"))]
use super::*;
use ruca_remote::local_base_sync::{Command as Action, Request};
use std::path::PathBuf;
use tempfile::TempDir;
use uuid::Uuid;

struct Fixture {
    root: TempDir,
    project: PathBuf,
    worktree: PathBuf,
    profile: PathBuf,
    repo_id: String,
    operation: String,
    local: String,
    remote: String,
}
const TRACKING: &str = "refs/remotes/origin/main";

impl Fixture {
    fn command(&self, exe: &str) -> Command {
        let mut cmd = Command::new(exe);
        cmd.env("HOME", self.root.path())
            .env("XDG_CONFIG_HOME", self.root.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.root.path().join("none"))
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("LC_ALL", "C")
            .stdin(Stdio::null());
        cmd
    }
    fn git(&self, args: &[&str]) -> Result<String> {
        let out = self
            .command("git")
            .current_dir(&self.project)
            .args(args)
            .output()?;
        anyhow::ensure!(
            out.status.success(),
            "Fixture Git failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(String::from_utf8(out.stdout)?.trim().into())
    }
    fn current(&self, name: &str) -> Result<String> {
        self.git(&["rev-parse", "--verify", name])
    }
    fn pack_tracking(&self) -> Result<()> {
        self.git(&["pack-refs", "--all"])?;
        // Some Git versions retain empty directories after pruning loose refs.
        for path in ["refs/remotes/origin", "refs/remotes"] {
            let dir = self.project.join(".git").join(path);
            if dir.try_exists()? {
                fs::remove_dir(dir)?;
            }
        }
        assert!(!self.project.join(".git/refs/remotes").exists());
        Ok(())
    }
    fn new(format: &str) -> Result<Self> {
        let root = tempdir()?;
        let mut f = Self {
            project: root.path().join("project"),
            worktree: root.path().join("child"),
            profile: root.path().join("profile"),
            root,
            repo_id: String::new(),
            operation: Uuid::new_v4().to_string(),
            local: String::new(),
            remote: String::new(),
        };
        fs::create_dir(&f.project)?;
        f.git(&[
            "init",
            "--template=",
            "-qb",
            "main",
            &format!("--object-format={format}"),
        ])?;
        f.git(&["config", "user.name", "Local owner"])?;
        f.git(&["config", "user.email", "owner@example.invalid"])?;
        fs::write(f.project.join("original"), "base\n")?;
        f.git(&["add", "."])?;
        f.git(&["commit", "-qm", "base"])?;
        f.git(&["commit", "-qm", "local", "--allow-empty"])?;
        f.local = f.current("HEAD")?;
        f.git(&["switch", "-qc", "remote-copy", "HEAD^"])?;
        f.git(&["commit", "-qm", "remote", "--allow-empty"])?;
        f.remote = f.current("HEAD")?;
        f.git(&["update-ref", TRACKING, &f.remote])?;
        f.git(&[
            "worktree",
            "add",
            "-qb",
            "child",
            f.worktree.to_str().unwrap(),
            &f.remote,
        ])?;
        f.repo_id = Store::new(f.profile.clone()).add(&f.project)?.runtime_id();
        Ok(f)
    }
    fn start(&self, owner: &str, number: &str) -> Result<(Host, PathBuf)> {
        let mut cmd = self.command(env!("CARGO_BIN_EXE_ruca-host"));
        cmd.arg("--identity-file")
            .arg(self.profile.join(owner))
            .arg("--allow-local-base-sync")
            .arg(&self.worktree)
            .args(["main", &self.local, &self.remote, TRACKING, &self.operation]);
        let link = self.profile.join(format!("link-{number}"));
        let host = start_command(
            &self.profile,
            &link,
            &self.profile.join(format!("mobile-{number}")),
            cmd,
        )?;
        Ok((host, link))
    }
    fn request(&self, command: Action) -> Request {
        Request {
            worktree: self.worktree.to_str().unwrap().into(),
            repo_id: self.repo_id.clone(),
            operation_id: self.operation.clone(),
            command,
        }
    }
    fn sync(&self) -> Action {
        Action::Sync {
            local_branch: "main".into(),
            local_oid: self.local.clone(),
            remote_oid: self.remote.clone(),
            remote_tracking_ref: TRACKING.into(),
        }
    }
    async fn call(&self, path: &Path, action: Action) -> Result<Value> {
        send(path, self.request(action)).await
    }
    fn receipt(&self) -> Result<PathBuf> {
        Ok(fs::read_dir(self.profile.join("git-local-base-sync"))?
            .next()
            .unwrap()?
            .path()
            .join("receipt.json"))
    }
    fn check_cleanup(&self) -> Result<()> {
        for file in fs::read_dir(&self.profile)? {
            assert!(!file?.file_name().to_string_lossy().starts_with("base-ref-"));
        }
        for name in [
            "HEAD.lock",
            "packed-refs.lock",
            "worktrees/child/HEAD.lock",
            "refs/heads/child.lock",
            "refs/heads/main.lock",
            "refs/heads/main-backup.lock",
            "refs/remotes/origin/main.lock",
        ] {
            assert!(!self.project.join(".git").join(name).exists(), "{name}");
        }
        Ok(())
    }
}

async fn send(link: &Path, req: Request) -> Result<Value> {
    inspect(Offer::read_file(link)?, RuntimeRequest::LocalBaseSync(req)).await
}

#[tokio::test]
async fn sync_backs_up_only_the_approved_ref_and_reconciles_lost_receipts() -> Result<()> {
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format)?;
        f.git(&["branch", "main-backup", &f.remote])?;
        f.git(&["branch", "MAIN-BACKUP-2/nested", &f.remote])?;
        fs::write(f.worktree.join("original"), "unchanged work in progress\n")?;
        fs::write(f.worktree.join("private"), "untracked\n")?;
        let index = f.project.join(".git/worktrees/child/index");
        let before = fs::read(&index)?;
        let hooks = f.project.join(".git/hooks");
        fs::create_dir_all(&hooks)?;
        let trap = hooks.join("reference-transaction");
        fs::write(&trap, "#!/bin/sh\nexit 97\n")?;
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&trap, fs::Permissions::from_mode(0o700))?;
        // A stopped `git am` in the project holds its own branch, and not the base.
        let am = f.project.join(".git/rebase-apply");
        fs::create_dir(&am)?;
        fs::write(am.join("applying"), "")?;
        let (host, link) = f.start("identity", "first")?;
        assert_eq!(
            f.call(&link, Action::Status).await?["result"],
            json!({"status":"unknown"})
        );
        assert_eq!(
            f.call(&link, Action::Undo).await?["result"]["reason"],
            "not_eligible"
        );
        let backup = "main-backup-3";
        let synced = json!({"status":"synced","backupBranch":backup});
        let result = f.call(&link, f.sync()).await?;
        assert_eq!(result["result"], synced, "{result}");
        assert_eq!(f.call(&link, f.sync()).await?["result"], synced);
        assert_eq!(f.current("main")?, f.remote);
        assert_eq!(f.current(backup)?, f.local);
        assert_eq!(f.current("main-backup")?, f.remote);
        assert_eq!(f.current(TRACKING)?, f.remote);
        assert_eq!(f.current("HEAD")?, f.remote);
        assert_eq!(fs::read(&index)?, before);
        assert_eq!(
            fs::read(f.worktree.join("original"))?,
            b"unchanged work in progress\n"
        );
        assert_eq!(fs::read(f.worktree.join("private"))?, b"untracked\n");
        drop(host);
        // Model termination after the ref transaction and before the final receipt save.
        let receipt = f.receipt()?;
        let mut saved: Value = serde_json::from_slice(&fs::read(&receipt)?)?;
        saved["phase"] = "Prepared".into();
        fs::write(&receipt, serde_json::to_vec(&saved)?)?;
        let (other, foreign) = f.start("other-identity", "other")?;
        for action in [Action::Status, f.sync(), Action::Undo] {
            assert_eq!(
                f.call(&foreign, action).await?["error"]["code"],
                "permission_denied"
            );
        }
        drop(other);
        let (again, link) = f.start("identity", "resumed")?;
        assert_eq!(f.call(&link, Action::Status).await?["result"], synced);
        assert_eq!(f.call(&link, f.sync()).await?["result"], synced);
        let undo = f.call(&link, Action::Undo).await?;
        assert_eq!(
            undo["result"],
            json!({"status":"restored","backupBranch":backup}),
            "{undo}"
        );
        assert_eq!(
            f.call(&link, Action::Status).await?["result"],
            undo["result"]
        );
        assert_eq!(f.current("main")?, f.local);
        assert_eq!(f.current(backup)?, f.local);
        assert_eq!(f.current(TRACKING)?, f.remote);
        assert_eq!(fs::read(&index)?, before);
        drop(again);
        saved["phase"] = "Restoring".into();
        fs::write(&receipt, serde_json::to_vec(&saved)?)?;
        let (_host, link) = f.start("identity", "after-undo")?;
        assert_eq!(
            f.call(&link, Action::Status).await?["result"],
            undo["result"]
        );
        for action in [Action::Undo, f.sync()] {
            assert_eq!(
                f.call(&link, action).await?["result"]["reason"],
                "not_eligible"
            );
        }
        assert_eq!(f.current("main")?, f.local);
        assert_eq!(
            f.git(&["reflog", "show", "--format=%gs", "main"])?
                .lines()
                .filter(|line| line.starts_with("ruca:"))
                .count(),
            2
        );
        assert_eq!(
            f.git(&["reflog", "show", "--format=%gs", backup])?
                .lines()
                .count(),
            1
        );
        f.check_cleanup()?;
    }
    Ok(())
}

#[tokio::test]
async fn restoring_without_a_matching_reflog_is_uncertain_and_never_retried() -> Result<()> {
    let f = Fixture::new("sha1")?;
    let (host, link) = f.start("identity", "before-undo")?;
    assert_eq!(f.call(&link, f.sync()).await?["result"]["status"], "synced");
    drop(host);
    let path = f.receipt()?;
    let mut saved: Value = serde_json::from_slice(&fs::read(&path)?)?;
    // The undo was reserved, but neither the local ref nor its log proves it ran.
    saved["phase"] = "Restoring".into();
    saved["checked_out_after"] = true.into();
    fs::write(&path, serde_json::to_vec(&saved)?)?;
    let (_host, link) = f.start("identity", "interrupted")?;
    assert_eq!(
        f.call(&link, Action::Status).await?["result"],
        json!({"status":"uncertain","backupBranch":"main-backup"})
    );
    for action in [Action::Undo, f.sync()] {
        assert_eq!(
            f.call(&link, action).await?["result"]["reason"],
            "not_eligible"
        );
    }
    assert_eq!(serde_json::from_slice::<Value>(&fs::read(&path)?)?, saved);
    assert_eq!(f.current("main")?, f.remote);
    assert_eq!(f.current("main-backup")?, f.local);
    f.check_cleanup()
}

#[tokio::test]
async fn packed_tracking_without_loose_directories_can_sync_and_undo() -> Result<()> {
    for format in ["sha1", "sha256"] {
        let f = Fixture::new(format)?;
        f.pack_tracking()?;
        let git = f.project.join(".git");
        let packed = fs::read(git.join("packed-refs"))?;
        assert_eq!(f.current(TRACKING)?, f.remote);
        let (host, link) = f.start("identity", "packed")?;
        assert_eq!(
            f.call(&link, Action::Status).await?["result"]["status"],
            "unknown"
        );
        assert!(!git.join("refs/remotes").exists());
        let synced = f.call(&link, f.sync()).await?;
        assert_eq!(
            synced["result"],
            json!({"status":"synced","backupBranch":"main-backup"}),
            "{synced}"
        );
        assert_eq!(f.current("main")?, f.remote);
        assert_eq!(f.current("main-backup")?, f.local);
        assert_eq!(f.current(TRACKING)?, f.remote);
        assert!(!git.join(TRACKING).exists());
        assert_eq!(fs::read(git.join("packed-refs"))?, packed);
        f.check_cleanup()?;
        drop(host);
        f.pack_tracking()?;
        let packed = fs::read(git.join("packed-refs"))?;
        let (_host, link) = f.start("identity", "undo-packed")?;
        assert_eq!(
            f.call(&link, Action::Status).await?["result"],
            synced["result"]
        );
        assert!(!git.join("refs/remotes").exists());
        let undo = f.call(&link, Action::Undo).await?;
        assert_eq!(
            undo["result"],
            json!({"status":"restored","backupBranch":"main-backup"}),
            "{undo}"
        );
        assert_eq!(f.current("main")?, f.local);
        assert_eq!(f.current("main-backup")?, f.local);
        assert_eq!(f.current(TRACKING)?, f.remote);
        assert!(!git.join(TRACKING).exists());
        assert_eq!(fs::read(git.join("packed-refs"))?, packed);
        f.check_cleanup()?;
    }
    Ok(())
}

#[tokio::test]
async fn packed_tracking_requires_the_original_tip_and_a_safe_lock_directory() -> Result<()> {
    let f = Fixture::new("sha1")?;
    f.pack_tracking()?;
    let (_host, link) = f.start("identity", "guard-packed")?;
    let git = f.project.join(".git");
    let remotes = git.join("refs/remotes");
    let lock = git.join("refs/remotes.lock");
    fs::write(&lock, b"other writer")?;
    assert_eq!(f.call(&link, f.sync()).await?["result"]["reason"], "busy");
    assert!(!remotes.exists());
    assert_eq!(fs::read(&lock)?, b"other writer");
    fs::remove_file(&lock)?;
    let elsewhere = f.root.path().join("outside");
    fs::create_dir(&elsewhere)?;
    std::os::unix::fs::symlink(&elsewhere, &remotes)?;
    assert_eq!(
        f.call(&link, f.sync()).await?["error"]["code"],
        "permission_denied"
    );
    assert!(fs::read_dir(&elsewhere)?.next().is_none());
    fs::remove_file(&remotes)?;
    f.git(&["update-ref", TRACKING, &f.local])?;
    f.pack_tracking()?;
    let reply = f.call(&link, f.sync()).await?;
    assert_eq!(reply["result"]["reason"], "not_eligible", "{reply}");
    assert!(!remotes.exists());
    assert_eq!(f.current("main")?, f.local);
    assert!(!git.join("refs/heads/main-backup").exists());
    f.check_cleanup()
}

#[tokio::test]
async fn different_approvals_occupancy_tracking_drift_and_lock_contention_cannot_move_the_base()
-> Result<()> {
    let mut f = Fixture::new("sha1")?;
    let (host, link) = f.start("identity", "guard")?;
    for i in 0..7 {
        let mut req = f.request(f.sync());
        let Action::Sync {
            local_branch,
            local_oid,
            remote_oid,
            remote_tracking_ref,
        } = &mut req.command
        else {
            unreachable!()
        };
        match i {
            0 => req.operation_id = Uuid::new_v4().to_string(),
            1 => req.repo_id = "different".into(),
            2 => req.worktree = f.project.to_str().unwrap().into(),
            3 => *local_branch = "remote-copy".into(),
            4 => *local_oid = f.remote.clone(),
            5 => *remote_oid = f.local.clone(),
            _ => *remote_tracking_ref = "refs/remotes/origin/other".into(),
        }
        assert_eq!(
            send(&link, req).await?["error"]["code"],
            "permission_denied"
        );
    }
    let admin = f.project.join(".git");
    f.git(&["update-ref", TRACKING, &f.local])?;
    assert_eq!(
        f.call(&link, f.sync()).await?["result"]["reason"],
        "not_eligible"
    );
    f.git(&["update-ref", TRACKING, &f.remote])?;
    drop(host);
    let (host, link) = f.start("identity", "refused")?;
    for action in [Action::Status, f.sync()] {
        assert_eq!(
            f.call(&link, action).await?["result"],
            json!({"status":"failed","reason":"not_eligible"})
        );
    }
    assert_eq!(f.current("main")?, f.local);
    drop(host);
    f.operation = Uuid::new_v4().to_string();
    let (host, link) = f.start("identity", "in-use")?;
    f.git(&["switch", "-q", "main"])?;
    assert_eq!(
        f.call(&link, f.sync()).await?["result"]["reason"],
        "checked_out"
    );
    f.git(&["switch", "-q", "remote-copy"])?;
    assert_eq!(
        f.call(&link, Action::Status).await?["result"]["reason"],
        "checked_out"
    );
    drop(host);
    f.operation = Uuid::new_v4().to_string();
    let (host, link) = f.start("identity", "rebase")?;
    let rebase = admin.join("rebase-merge");
    fs::create_dir(&rebase)?;
    fs::write(rebase.join("head-name"), "refs/heads/remote-copy\n")?;
    fs::write(
        rebase.join("update-refs"),
        format!("refs/heads/main\n{}\n", f.local),
    )?;
    assert_eq!(
        f.call(&link, f.sync()).await?["result"]["reason"],
        "checked_out"
    );
    fs::remove_dir_all(rebase)?;
    drop(host);
    f.operation = Uuid::new_v4().to_string();
    let (host, link) = f.start("identity", "bisect")?;
    fs::write(admin.join("BISECT_START"), "main\n")?;
    assert_eq!(
        f.call(&link, f.sync()).await?["result"]["reason"],
        "checked_out"
    );
    fs::remove_file(admin.join("BISECT_START"))?;
    drop(host);
    f.operation = Uuid::new_v4().to_string();
    let (_host, link) = f.start("identity", "locked")?;
    for lock in [
        "HEAD.lock",
        "refs/heads/main.lock",
        "refs/remotes/origin/main.lock",
        "packed-refs.lock",
    ] {
        let file = admin.join(lock);
        fs::write(&file, "other writer")?;
        assert_eq!(f.call(&link, f.sync()).await?["result"]["reason"], "busy");
        assert_eq!(fs::read(&file)?, b"other writer");
        fs::remove_file(file)?;
        assert_eq!(f.current("main")?, f.local);
        assert!(!admin.join("refs/heads/main-backup").exists());
        f.check_cleanup()?;
    }
    let ok = f.call(&link, f.sync()).await?;
    assert_eq!(ok["result"]["status"], "synced", "{ok}");
    f.git(&["update-ref", "refs/heads/main-backup", &f.remote])?;
    assert_eq!(
        f.call(&link, Action::Undo).await?["result"]["reason"],
        "changed"
    );
    assert_eq!(f.current("main")?, f.remote);
    f.check_cleanup()?;
    Ok(())
}

#[tokio::test]
async fn concurrent_sync_uses_one_backup_and_undo_refuses_a_changed_owner_or_ambiguous_result()
-> Result<()> {
    let f = Fixture::new("sha1")?;
    f.git(&["symbolic-ref", "refs/remotes/origin/HEAD", TRACKING])?;
    f.git(&["pack-refs", "--all"])?;
    f.git(&["branch", "other", &f.remote])?;
    let (_host, link) = f.start("identity", "concurrent")?;
    let wire = fs::read_to_string(f.profile.join("mobile-concurrent"))?;
    let mut offer: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(wire.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    offer["scope"] = "runtime".into();
    let forged = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(offer.to_string())
    );
    let denied = inspect(
        Offer::read(forged.as_bytes())?,
        RuntimeRequest::LocalBaseSync(f.request(f.sync())),
    )
    .await;
    assert!(
        denied
            .unwrap_err()
            .to_string()
            .contains("Host did not approve local base branch sync")
    );
    assert_eq!(f.current("main")?, f.local);
    let (a, b) = tokio::join!(f.call(&link, f.sync()), f.call(&link, f.sync()));
    for result in [a?, b?] {
        assert_eq!(
            result["result"],
            json!({"status":"synced","backupBranch":"main-backup"}),
            "{result}"
        );
    }
    assert_eq!(f.current("main-backup")?, f.local);
    assert_eq!(f.current("main")?, f.remote);
    let receipt = f.receipt()?;
    let original = fs::read(&receipt)?;
    let mut corrupt: Value = serde_json::from_slice(&original)?;
    corrupt["backup"] = "other".into();
    fs::write(&receipt, serde_json::to_vec(&corrupt)?)?;
    assert_eq!(
        f.call(&link, Action::Undo).await?["error"]["code"],
        "permission_denied"
    );
    fs::write(&receipt, original)?;
    // A refused Undo may be retried after the checkout releases the branch.
    f.git(&["switch", "-q", "main"])?;
    assert_eq!(
        f.call(&link, Action::Undo).await?["result"]["reason"],
        "checked_out"
    );
    f.git(&["switch", "-q", "remote-copy"])?;
    assert_eq!(
        f.call(&link, Action::Undo).await?["result"]["status"],
        "restored"
    );
    fs::remove_file(receipt)?;
    // Losing only the final receipt cannot authorize a new Sync on the restored local tip.
    for action in [Action::Status, f.sync()] {
        assert_eq!(
            f.call(&link, action).await?["result"]["status"],
            "uncertain"
        );
    }
    assert_eq!(f.current("main")?, f.local);
    assert!(
        f.git(&[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads/main-backup-2"
        ])?
        .is_empty()
    );
    let store = Store::new(f.profile.clone());
    let project = store.get(&f.project)?;
    store.remove(&project.path)?;
    store.add(&f.project)?;
    assert_eq!(
        f.call(&link, Action::Status).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn an_alias_or_a_replaced_worktree_cannot_move_the_selected_tip() -> Result<()> {
    let f = Fixture::new("sha1")?;
    let (_host, link) = f.start("identity", "alias")?;
    f.git(&["symbolic-ref", "refs/heads/alias", "refs/heads/main"])?;
    f.git(&["symbolic-ref", "HEAD", "refs/heads/alias"])?;
    assert_eq!(
        f.call(&link, f.sync()).await?["result"]["reason"],
        "checked_out"
    );
    f.git(&["symbolic-ref", "HEAD", "refs/heads/remote-copy"])?;
    let original = f.root.path().join("original-child");
    fs::rename(&f.worktree, &original)?;
    fs::create_dir(&f.worktree)?;
    fs::copy(original.join(".git"), f.worktree.join(".git"))?;
    assert_eq!(
        f.call(&link, f.sync()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(f.current("main")?, f.local);
    assert!(!f.project.join(".git/refs/heads/main-backup").exists());
    Ok(())
}
