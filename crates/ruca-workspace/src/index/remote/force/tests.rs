use super::*;
use std::{fs, path::PathBuf, process::Command};

fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(path)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    text.trim_end().to_owned()
}

fn save(path: &Path, subject: &str) -> String {
    fs::write(path.join(subject), subject).unwrap();
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", subject]);
    git(path, &["rev-parse", "HEAD"])
}

fn clone(root: &Path, name: &str) -> PathBuf {
    git(root, &["clone", "-q", "remote.git", name]);
    let path = crate::canonical_path(&root.join(name)).unwrap();
    for (key, value) in [
        ("user.name", "Ada"),
        ("user.email", "ada@example.invalid"),
        ("commit.gpgSign", "false"),
    ] {
        git(&path, &["config", key, value]);
    }
    path
}

/// A remote with `main` and `topic`, and a clone where the pushed commit of `topic` was replaced.
fn rewritten() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
    let path = clone(root, "work");
    git(&path, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    save(&path, "base");
    git(&path, &["push", "-q", "-u", "origin", "main"]);
    git(&path, &["switch", "-qc", "topic"]);
    save(&path, "first");
    git(&path, &["push", "-q", "-u", "origin", "topic"]);
    git(&path, &["reset", "-q", "--hard", "main"]);
    save(&path, "second");
    (dir, path)
}

fn there(root: &Path, branch: &str) -> String {
    git(&root.join("remote.git"), &["rev-parse", branch])
}

#[test]
fn a_plan_names_the_commits_it_replaces_and_sends_what_was_committed_since() -> io::Result<()> {
    let (dir, path) = rewritten();
    assert!(offered(&path)?);
    let plan = plan(&path)?;
    assert_eq!(
        (&*plan.branch, &*plan.remote, &*plan.target, plan.default),
        ("topic", "origin", "topic", false)
    );
    assert_eq!((plan.replaced, plan.latest.len()), (1, 1));
    assert!(plan.latest[0].ends_with(" Ada: first"), "{:?}", plan.latest);
    plan.check(&path)?;
    let tip = save(&path, "third");
    // Now it is another checkout than the one that was shown.
    assert!(plan.check(&path).is_err());
    plan.send(&path)?;
    assert_eq!(there(dir.path(), "topic"), tip);
    Ok(())
}

#[test]
fn commits_nobody_fetched_are_never_replaced() -> io::Result<()> {
    let (dir, path) = rewritten();
    let shown = plan(&path)?;
    let other = clone(dir.path(), "other");
    git(&other, &["switch", "-q", "topic"]);
    let theirs = save(&other, "theirs");
    git(&other, &["push", "-q", "origin", "topic"]);
    let refused = shown.send(&path).unwrap_err().to_string();
    assert!(
        refused.contains("only replaced while it is where"),
        "{refused}"
    );
    let refused = plan(&path).err().unwrap().to_string();
    assert!(
        refused.contains("not where it was last fetched"),
        "{refused}"
    );
    assert_eq!(there(dir.path(), "topic"), theirs);
    // A fetch in the background does not widen what was agreed to.
    git(&path, &["fetch", "-q"]);
    assert!(shown.send(&path).is_err());
    assert_eq!(there(dir.path(), "topic"), theirs);
    assert_eq!(plan(&path)?.replaced, 2);
    Ok(())
}

#[test]
fn another_history_or_branch_than_the_one_shown_is_not_pushed() -> io::Result<()> {
    let (dir, path) = rewritten();
    let before = there(dir.path(), "topic");
    let shown = plan(&path)?;
    git(&path, &["reset", "-q", "--hard", "main"]);
    assert!(shown.check(&path).is_err());
    let refused = shown.send(&path).unwrap_err().to_string();
    assert!(refused.contains("no longer builds on"), "{refused}");
    git(&path, &["switch", "-qc", "elsewhere"]);
    assert!(shown.check(&path).is_err());
    assert_eq!(there(dir.path(), "topic"), before);
    Ok(())
}

#[test]
fn the_default_branch_and_a_branch_the_remote_lacks_are_not_offered() -> io::Result<()> {
    let (dir, path) = rewritten();
    git(&path, &["switch", "-qc", "unpublished"]);
    assert!(!offered(&path)?);
    assert!(plan(&path).is_err());
    git(&path, &["switch", "-q", "main"]);
    assert!(!offered(&path)?);
    assert!(plan(&path)?.default);
    // The remote's word counts, not a name, and not what was last fetched.
    git(
        &dir.path().join("remote.git"),
        &["symbolic-ref", "HEAD", "refs/heads/topic"],
    );
    assert!(!plan(&path)?.default);
    git(&path, &["switch", "-q", "topic"]);
    assert!(plan(&path)?.default);
    Ok(())
}

#[test]
fn a_shallow_clone_does_not_claim_to_know_every_commit_it_replaces() -> io::Result<()> {
    let (dir, path) = rewritten();
    assert!(!plan(&path)?.at_least);
    let remote = dir.path().join("remote.git").display().to_string();
    let remote = remote.replace('\\', "/");
    let url = format!("file:///{}", remote.trim_start_matches('/'));
    let args = [
        "clone",
        "-q",
        "--depth=1",
        "--branch=topic",
        &url,
        "shallow",
    ];
    git(dir.path(), &args);
    let shallow = crate::canonical_path(&dir.path().join("shallow"))?;
    assert!(!plan(&shallow)?.at_least);
    // Git writes the amended commit without the parent it does not have.
    let author = [
        "-c",
        "user.name=Ada",
        "-c",
        "user.email=ada@example.invalid",
    ];
    let amend = ["commit", "-q", "--amend", "--no-gpg-sign", "-m", "again"];
    git(&shallow, &[&author[..], &amend[..]].concat());
    let plan = plan(&shallow)?;
    assert_eq!((plan.replaced, plan.at_least), (1, true));
    Ok(())
}
