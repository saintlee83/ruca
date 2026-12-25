#![cfg(any(target_os = "linux", target_os = "macos"))]
use ruca_workspace::{Store, canonical_path, workspace_meta::Patch};
use std::{fs, io, path::Path, process::Command};
use tempfile::tempdir;

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().into()
}

#[test]
fn reclaims_clean_checkout_and_restores_current_branch_without_overwriting_an_occupant()
-> io::Result<()> {
    let tmp = tempdir()?;
    let base = canonical_path(tmp.path())?;
    let repo = base.join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "main"]);
    fs::write(repo.join("payload"), vec![b'x'; 2 * 1024 * 1024])?;
    fs::write(repo.join(".gitignore"), "ignored\n")?;
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "seed"]);
    let store = Store::new(base.join("profile"));
    let p = store.add(&repo)?;
    let w = store.create_worktree(&p, "feature", None)?;
    let head = w.head.as_ref().unwrap();
    let patch = Patch {
        name: Some("review later".into()),
        comment: Some("saved note".into()),
        ..Default::default()
    };
    store.workspace_metadata(&p, &w, patch)?;
    store.set_parent(&p, &w.path, Some(&p.path))?;
    let original = ruca_workspace::lineage::Checkout::read(&p.path, &w.path)?;
    let task = "https://github.com/acme/repo/issues/19";
    store.link_created_task(&p, &w, task, &original, true)?;
    let before = store.publish_caller_parent(&p, &w.path, &original)?;
    assert!(store.archive_checkout(&p, &w.path, "incorrect").is_err());
    fs::write(w.path.join("ignored"), "preserve")?;
    assert!(store.archive_checkout(&p, &w.path, head).is_err());
    assert!(store.workspaces(&p, true)?.is_empty());
    fs::remove_file(w.path.join("ignored"))?;
    // Only its own log has this commit, and no archive keeps that.
    git(&w.path, &["checkout", "--detach"]);
    git(&w.path, &["commit", "--allow-empty", "-m", "left"]);
    let left = git(&w.path, &["rev-parse", "HEAD"]);
    git(&w.path, &["checkout", "feature"]);
    let refused = store.archive_checkout(&p, &w.path, head).unwrap_err();
    assert!(refused.to_string().contains("git log -g"), "{refused}");
    git(&repo, &["tag", "left", &left]);
    assert_eq!(store.archive_checkout(&p, &w.path, head)?, w);
    assert!(!w.path.try_exists()?);
    assert_eq!(git(&repo, &["rev-parse", "refs/heads/feature"]), *head);
    assert_eq!(store.workspaces(&p, true)?, vec![w.clone()]);
    assert!(
        store
            .workspaces(&p, false)?
            .iter()
            .all(|row| row.path != w.path)
    );
    assert_eq!(store.archive_checkout(&p, &w.path, head)?, w);
    fs::create_dir(&w.path)?;
    fs::write(w.path.join("winner"), b"other")?;
    assert!(store.restore_checkout(&p, &w.path).is_err());
    assert_eq!(fs::read(w.path.join("winner"))?, b"other");
    fs::rename(&w.path, base.join("winner-dir"))?;
    let held = base.join("different-worktree");
    git(
        &repo,
        &["worktree", "add", held.to_str().unwrap(), "feature"],
    );
    assert!(store.restore_checkout(&p, &w.path).is_err());
    fs::write(held.join("payload"), b"new committed bytes")?;
    git(&held, &["add", "payload"]);
    git(&held, &["commit", "-m", "advance preserved branch"]);
    let advanced = git(&held, &["rev-parse", "HEAD"]);
    git(&repo, &["worktree", "remove", held.to_str().unwrap()]);
    drop(store);
    let store = Store::new(base.join("profile"));
    let restored = store.restore_checkout(&p, &w.path)?;
    let links = store.references(&p.path, &restored.path)?;
    assert_eq!(links.len(), 1);
    assert!(links[0].selected && links[0].url == task);
    assert_eq!(restored.head.as_deref(), Some(advanced.as_str()));
    assert_eq!(fs::read(w.path.join("payload"))?, b"new committed bytes");
    assert!(store.workspaces(&p, true)?.is_empty());
    assert!(store.workspaces(&p, false)?.iter().all(|row| {
        !row.path
            .to_string_lossy()
            .contains("worktree-archive-staging")
    }));
    assert_eq!(
        store
            .workspace_metadata(&p, &restored, Patch::default())?
            .comment,
        "saved note"
    );
    assert_eq!(store.lineage(&p)?.get(&w.path), Some(&p.path));
    assert_ne!(
        store.published_caller_parent(&w.path)?.unwrap().instance_id,
        before.instance_id
    );
    assert_eq!(store.restore_checkout(&p, &w.path)?, restored);
    fs::write(w.path.join("post-restore"), "write")?;
    git(&w.path, &["add", "post-restore"]);
    git(&w.path, &["commit", "-m", "ordinary write"]);
    assert_eq!(fs::read(base.join("winner-dir/winner"))?, b"other");
    Ok(())
}

#[test]
fn a_worktree_checks_out_an_existing_branch_as_it_is() -> io::Result<()> {
    let tmp = tempdir()?;
    let base = canonical_path(tmp.path())?;
    let repo = base.join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "main"]);
    fs::write(repo.join("file"), "main\n")?;
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "seed"]);
    git(&repo, &["branch", "topic"]);
    git(&repo, &["checkout", "-q", "topic"]);
    fs::write(repo.join("file"), "topic\n")?;
    git(&repo, &["commit", "-qam", "on topic"]);
    git(&repo, &["checkout", "-q", "main"]);
    let store = Store::new(base.join("profile"));
    let p = store.add(&repo)?;
    let w = store.create_worktree_on_branch(&p, "topic", None, None)?;
    assert_eq!(w.branch.as_deref(), Some("topic"));
    assert_eq!(
        w.head.as_deref(),
        Some(git(&w.path, &["rev-parse", "HEAD"]).as_str())
    );
    assert!(store.workspaces(&p, false)?.contains(&w));
    assert_eq!(fs::read_to_string(w.path.join("file"))?, "topic\n");
    assert_eq!(git(&w.path, &["log", "-1", "--format=%s"]), "on topic");
    // A branch the repository does not have is refused, and nothing is made for it.
    assert!(
        store
            .create_worktree_on_branch(&p, "nowhere", None, None)
            .is_err()
    );
    assert!(!base.join("profile/worktrees/repo/nowhere").exists());
    Ok(())
}
