use ruca_workspace::index::remote::{Operation, PULL_DIVERGED, transfer};
use std::{fs, io, path::Path, process::Command};

fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(path)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn repository() -> io::Result<tempfile::TempDir> {
    let repo = tempfile::tempdir()?;
    let path = repo.path();
    git(path, &["init", "-q", "-b", "main"]);
    fs::write(path.join("file"), "base\n")?;
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", "base"]);
    git(path, &["switch", "-qc", "upstream"]);
    fs::write(path.join("file"), "remote\n")?;
    git(path, &["commit", "-qam", "upstream"]);
    git(path, &["switch", "-q", "main"]);
    // The tracking remote is ".". This exercises a real pull without a server.
    git(path, &["branch", "--set-upstream-to=upstream"]);
    Ok(repo)
}

const PULL: Operation = Operation::Pull { ff_only: true };

#[test]
fn divergent_pull_reports_policy_without_merging_rebasing_or_changing_config() -> io::Result<()> {
    let repo = repository()?;
    let path = repo.path();
    fs::write(path.join("local"), "local\n")?;
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", "local"]);
    let checked_out = fs::read(path.join("file"))?;
    let snapshot = || {
        (
            git(path, &["rev-parse", "HEAD"]),
            git(path, &["ls-files", "--stage"]),
            git(path, &["status", "--porcelain"]),
            fs::read(path.join(".git/config")).unwrap(),
        )
    };
    for policy in [None, Some("true"), Some("false")] {
        if let Some(value) = policy {
            git(path, &["config", "pull.rebase", value]);
        }
        let before = snapshot();
        let error = transfer(path, PULL, None, None).err().unwrap();
        assert_eq!(error.to_string(), PULL_DIVERGED);
        assert_eq!(snapshot(), before);
        assert_eq!(fs::read(path.join("file"))?, checked_out);
        assert!(!path.join(".git/MERGE_HEAD").exists());
        assert!(!path.join(".git/rebase-merge").exists());
    }
    Ok(())
}

#[test]
fn a_dirty_fast_forward_reports_a_regular_failure_and_a_clean_one_advances() -> io::Result<()> {
    let repo = repository()?;
    let path = repo.path();
    fs::write(path.join("file"), "editing\n")?;
    let error = transfer(path, PULL, None, None).err().unwrap().to_string();
    assert_ne!(error, PULL_DIVERGED);
    assert!(!error.contains("file\n") && !error.contains("editing"));
    assert_eq!(fs::read_to_string(path.join("file"))?, "editing\n");
    // Restore the exact checkout and index stat data, including Git's
    // configured line-ending conversion, before testing the clean pull.
    git(path, &["restore", "--worktree", "--", "file"]);
    assert_eq!(git(path, &["status", "--porcelain"]), "");
    transfer(path, PULL, None, None)?;
    assert_eq!(
        git(path, &["rev-parse", "HEAD"]),
        git(path, &["rev-parse", "upstream"])
    );
    Ok(())
}
