//! Real conflicts and independent Git verification, with no system or user Git config.
use super::*;
use std::path::PathBuf;
use tempfile::TempDir;

pub(super) struct Fixture {
    pub(super) temp: TempDir,
    pub(super) repo: PathBuf,
    pub(super) profile: PathBuf,
    op: &'static str,
    pub(super) marker: &'static str,
    pub(super) action: &'static str,
    pub(super) source: String,
    pub(super) head: String,
    pub(super) branch: &'static str,
}
pub(super) fn isolated(exe: &str, home: &Path) -> Command {
    let mut cmd = Command::new(exe);
    cmd.env("HOME", home)
        .env("XDG_CONFIG_HOME", home)
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join("empty.gitconfig"))
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "false")
        .stdin(Stdio::null());
    cmd
}

impl Fixture {
    pub(super) fn git(&self, args: &[&str]) -> Result<String> {
        let out = isolated("git", self.temp.path())
            .current_dir(&self.repo)
            .args(args)
            .output()?;
        anyhow::ensure!(
            out.status.success(),
            "fixture Git: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(String::from_utf8(out.stdout)?.trim().to_owned())
    }

    pub(super) fn new(op: &'static str, format: &str) -> Result<Self> {
        let temp = tempdir()?;
        let (marker, action) = match op {
            "merge" => ("MERGE_HEAD", "complete-merge"),
            "cherry-pick" => ("CHERRY_PICK_HEAD", "continue-cherry-pick"),
            "revert" => ("REVERT_HEAD", "continue-revert"),
            _ => unreachable!(),
        };
        let mut s = Self {
            repo: temp.path().join("repo"),
            profile: temp.path().join("profile"),
            temp,
            op,
            marker,
            action,
            branch: "main",
            head: String::new(),
            source: String::new(),
        };
        fs::create_dir(&s.repo)?;
        s.git(&[
            "init",
            "--template=",
            "-qb",
            "main",
            &format!("--object-format={format}"),
        ])?;
        s.git(&["config", "user.name", "Owner"])?;
        s.git(&["config", "user.email", "owner@example.invalid"])?;
        fs::write(s.repo.join("other"), "unrelated\n")?;
        fs::write(s.repo.join("selected"), "base\n")?;
        s.git(&["add", "."])?;
        s.git(&["commit", "-qm", "base"])?;
        if op != "revert" {
            s.git(&["switch", "-qc", "incoming"])?;
        }
        fs::write(s.repo.join("selected"), "incoming\n")?;
        s.git(&[
            "commit",
            "--author=Original <original@example.invalid>",
            "-qam",
            "incoming",
        ])?;
        s.source = s.git(&["rev-parse", "HEAD"])?;
        if op != "revert" {
            s.git(&["switch", "-q", "main"])?;
        }
        fs::write(s.repo.join("selected"), "ours\n")?;
        s.git(&["commit", "-qam", "ours"])?;
        s.head = s.git(&["rev-parse", "HEAD"])?;
        let conflict = isolated("git", s.temp.path())
            .current_dir(&s.repo)
            .args([op, "--no-edit", &s.source])
            .output()?;
        assert_eq!(conflict.status.code(), Some(1), "{conflict:?}");
        assert!(!s.git(&["ls-files", "-u"])?.is_empty());
        assert_eq!(fs::read_to_string(s.admin(marker))?.trim(), s.source);
        Store::new(s.profile.clone()).add(&s.repo)?;
        Ok(s)
    }

    pub(super) fn admin(&self, name: &str) -> PathBuf {
        self.repo.join(".git").join(name)
    }

    pub(super) fn resolve(&self) -> Result<()> {
        fs::write(self.repo.join("selected"), "reviewed resolution\n")?;
        self.git(&["add", "selected"])?;
        Ok(())
    }

    pub(super) fn command(&self) -> Command {
        let mut cmd = isolated(env!("CARGO_BIN_EXE_ruca-host"), self.temp.path());
        cmd.arg("--recover-git-operation").arg(&self.repo).args([
            self.branch,
            &self.head,
            self.action,
            &self.source,
        ]);
        cmd
    }

    pub(super) fn start(&self) -> Result<Host> {
        start_command(
            &self.profile,
            &self.profile.join("runtime.link"),
            &self.profile.join("mobile.link"),
            self.command(),
        )
    }

    fn request(&self, op: &str) -> RuntimeRequest {
        RuntimeRequest::Git {
            worktree: self.repo.to_str().unwrap().into(),
            operation: if op == "merge" {
                Op::CompleteMerge
            } else {
                Op::SequencerContinue {
                    operation: op.into(),
                }
            },
        }
    }

    async fn call(&self, op: &str) -> Result<Value> {
        inspect(
            Offer::read_file(&self.profile.join("runtime.link"))?,
            self.request(op),
        )
        .await
    }

    fn verify(&self, before: &[u8]) -> Result<()> {
        assert_eq!(fs::read(self.admin("index"))?, before);
        assert_eq!(self.git(&["rev-parse", "HEAD^1"])?, self.head);
        assert_eq!(self.git(&["show", "HEAD:selected"])?, "reviewed resolution");
        assert_eq!(self.git(&["show", "HEAD:other"])?, "unrelated");
        let msg = self.git(&["log", "-1", "--format=%B"])?;
        assert!(
            !msg.contains("# Conflicts:") && !msg.contains("#\tselected"),
            "{msg}"
        );
        if self.op == "merge" {
            assert_eq!(self.git(&["rev-parse", "HEAD^2"])?, self.source);
            assert_eq!(self.git(&["rev-parse", "ORIG_HEAD"])?, self.head);
            assert!(msg.starts_with("Merge "), "{msg}");
        } else {
            assert_eq!(self.git(&["log", "-1", "--format=%P"])?, self.head);
            if self.op == "cherry-pick" {
                assert_eq!(msg, "incoming");
                assert_eq!(
                    self.git(&["log", "-1", "--format=%an <%ae>"])?,
                    "Original <original@example.invalid>"
                );
            } else {
                assert!(msg.contains(&self.source), "{msg}");
                assert_eq!(self.git(&["log", "-1", "--format=%an"])?, "Owner");
            }
        }
        assert_eq!(self.git(&["log", "-1", "--format=%cn"])?, "Owner");
        for marker in [
            self.marker,
            "MERGE_MODE",
            "MERGE_MSG",
            "AUTO_MERGE",
            "index.lock",
            "HEAD.lock",
        ] {
            assert!(!self.admin(marker).exists(), "{marker}");
        }
        let id = self.git(&["rev-parse", "HEAD"])?;
        for name in ["HEAD", "refs/heads/main"] {
            let log = self.git(&["reflog", "show", "--format=%H", name])?;
            assert_eq!(log.lines().filter(|s| *s == id).count(), 1);
        }
        Ok(())
    }
}

#[tokio::test]
async fn merge_revalidates_the_approved_tree_message_and_working_files() -> Result<()> {
    for format in ["sha1", "sha256"] {
        let f = Fixture::new("merge", format)?;
        f.resolve()?;
        let _host = f.start()?;
        assert_eq!(
            f.call("revert").await?["error"]["code"],
            "permission_denied"
        );
        let wrong = inspect(
            Offer::read_file(&f.profile.join("runtime.link"))?,
            RuntimeRequest::Git {
                worktree: f.profile.to_str().unwrap().into(),
                operation: Op::CompleteMerge,
            },
        )
        .await?;
        assert_eq!(wrong["error"]["code"], "permission_denied");
        for name in ["MERGE_MSG", f.marker] {
            let old = fs::read(f.admin(name))?;
            fs::write(f.admin(name), format!("{}\n", f.head))?;
            assert_eq!(f.call("merge").await?["result"]["success"], false);
            fs::write(f.admin(name), old)?;
        }
        fs::write(f.repo.join("selected"), "new local edit\n")?;
        assert_eq!(f.call("merge").await?["result"]["success"], false);
        assert_eq!(fs::read(f.repo.join("selected"))?, b"new local edit\n");
        fs::write(f.repo.join("selected"), "reviewed resolution\n")?;
        let selected = f.repo.join("selected");
        let backup = f.repo.join("previous");
        fs::rename(&selected, &backup)?;
        fs::copy(&backup, &selected)?;
        assert_eq!(f.call("merge").await?["result"]["success"], false);
        fs::remove_file(&selected)?;
        fs::rename(&backup, &selected)?;
        fs::write(f.repo.join("other"), "another edit\n")?;
        f.git(&["add", "other"])?;
        assert_eq!(f.call("merge").await?["result"]["success"], false);
        assert_eq!(f.git(&["show", ":other"])?, "another edit");
        f.git(&["restore", "--staged", "--", "other"])?;
        fs::write(f.repo.join("untracked"), "private\n")?;
        f.git(&["branch", "same-tip"])?;
        f.git(&["symbolic-ref", "HEAD", "refs/heads/same-tip"])?;
        assert_eq!(f.call("merge").await?["result"]["success"], false);
        f.git(&["symbolic-ref", "HEAD", "refs/heads/main"])?;
        let lock = f.admin("logs/HEAD.lock");
        fs::write(&lock, "another writer")?;
        assert_eq!(f.call("merge").await?["result"]["success"], false);
        assert_eq!(fs::read(&lock)?, b"another writer");
        fs::remove_file(lock)?;
        assert_eq!(f.git(&["rev-parse", "HEAD"])?, f.head);
        let before = fs::read(f.admin("index"))?;
        let (a, b) = tokio::join!(f.call("merge"), f.call("merge"));
        for r in [a?, b?] {
            assert_eq!(r["result"], json!({"success":true}), "{r}");
        }
        f.verify(&before)?;
        assert_eq!(fs::read(f.repo.join("other"))?, b"another edit\n");
        assert_eq!(fs::read(f.repo.join("untracked"))?, b"private\n");
        // A receipt cannot complete a later operation on the resulting tip.
        fs::write(f.admin("MERGE_HEAD"), format!("{}\n", f.head))?;
        assert_eq!(f.call("merge").await?["result"]["success"], false);
        assert!(f.admin("MERGE_HEAD").exists());
    }
    Ok(())
}

#[tokio::test]
async fn single_step_continuation_checks_kind_policy_and_retry() -> Result<()> {
    for (op, format) in [("cherry-pick", "sha1"), ("revert", "sha256")] {
        let f = Fixture::new(op, format)?;
        f.resolve()?;
        let _host = f.start()?;
        let other = if op == "revert" {
            "cherry-pick"
        } else {
            "revert"
        };
        for wrong in [other, "merge"] {
            assert_eq!(f.call(wrong).await?["error"]["code"], "permission_denied");
        }
        assert_eq!(f.call("rebase").await?["error"]["code"], "invalid_params");
        for (key, value) in [("core.commentChar", ";"), ("commit.gpgSign", "true")] {
            f.git(&["config", key, value])?;
            assert!(f.call(op).await?["error"].is_object());
            f.git(&["config", "--unset", key])?;
        }
        fs::create_dir(f.admin("sequencer"))?;
        assert!(f.call(op).await?["error"].is_object());
        fs::remove_dir(f.admin("sequencer"))?;
        let lock = f.admin("MERGE_MSG.lock");
        fs::write(&lock, "busy")?;
        assert_eq!(f.call(op).await?["error"]["code"], "git_sequence_busy");
        assert_eq!(fs::read(&lock)?, b"busy");
        fs::remove_file(lock)?;
        assert_eq!(f.git(&["rev-parse", "HEAD"])?, f.head);
        let before = fs::read(f.admin("index"))?;
        for _ in 0..2 {
            let r = f.call(op).await?;
            assert_eq!(r["result"], json!({"ok":true}), "{r}");
        }
        f.verify(&before)?;
    }
    Ok(())
}

#[test]
fn rejects_unresolved_unrelated_deletions_and_unsupported_operations_at_startup() -> Result<()> {
    let mut f = Fixture::new("merge", "sha1")?;
    assert!(f.start().is_err());
    f.resolve()?;
    std::mem::swap(&mut f.source, &mut f.head);
    assert!(f.start().is_err());
    std::mem::swap(&mut f.source, &mut f.head);
    f.action = "continue-revert";
    assert!(f.start().is_err());
    f.action = "complete-merge";
    fs::write(f.admin("MERGE_AUTOSTASH"), &f.head)?;
    assert!(f.start().is_err());
    assert_eq!(fs::read_to_string(f.admin("MERGE_AUTOSTASH"))?, f.head);
    fs::remove_file(f.admin("MERGE_AUTOSTASH"))?;
    fs::write(f.repo.join("other"), "stage me separately\n")?;
    f.git(&["add", "other"])?;
    assert!(f.start().is_err());
    assert_eq!(f.git(&["show", ":other"])?, "stage me separately");
    f.git(&["restore", "--staged", "--", "other"])?;
    f.git(&["rm", "--cached", "-f", "selected"])?;
    assert!(f.start().is_err());
    assert_eq!(fs::read(f.repo.join("selected"))?, b"reviewed resolution\n");
    assert_eq!(f.git(&["rev-parse", "HEAD"])?, f.head);
    assert!(f.admin(f.marker).exists());
    assert!(!f.admin("index.lock").exists());
    f.resolve()?;
    let _host = f.start()?;
    Ok(())
}

#[tokio::test]
async fn read_grants_mobile_devices_and_new_registrations_cannot_recover() -> Result<()> {
    let f = Fixture::new("cherry-pick", "sha1")?;
    f.resolve()?;
    let mut read = isolated(env!("CARGO_BIN_EXE_ruca-host"), f.temp.path());
    read.arg("--share-git").arg(&f.repo);
    let link = f.profile.join("read.link");
    let reader = start_command(&f.profile, &link, &f.profile.join("read.mobile"), read)?;
    let error = inspect(Offer::read_file(&link)?, f.request(f.op))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("Host did not approve"),
        "{error}"
    );
    drop(reader);

    let _host = f.start()?;
    let encoded = fs::read_to_string(f.profile.join("mobile.link"))?;
    let mut hint: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(encoded.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    hint["scope"] = "runtime".into();
    let fake = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(hint.to_string())
    );
    let error = inspect(Offer::read(fake.as_bytes())?, f.request(f.op))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("Host did not approve"),
        "{error}"
    );

    // A second name must never allow a metadata file to be modified or removed.
    let prior = fs::read(f.admin("MERGE_MSG"))?;
    let other = f.temp.path().join("other");
    fs::hard_link(f.admin("MERGE_MSG"), &other)?;
    assert_eq!(f.call(f.op).await?["error"]["code"], "permission_denied");
    assert_eq!(fs::read(&other)?, prior);
    fs::remove_file(other)?;
    let store = Store::new(f.profile.clone());
    let project = store.get(&f.repo)?;
    store.remove(&project.path)?;
    store.add(&f.repo)?;
    assert_eq!(f.call(f.op).await?["error"]["code"], "permission_denied");
    assert_eq!(f.git(&["rev-parse", "HEAD"])?, f.head);
    assert_eq!(fs::read(f.admin("MERGE_MSG"))?, prior);
    Ok(())
}
