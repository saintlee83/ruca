use std::{fs, path::Path, process::Command};

use ruca_workspace::local_base::{
    Outcome, Reason, Report, Request, Status, behind, fast_forward_checked_out, reconcile, refresh,
    sync, undo,
};
use tempfile::tempdir;

/// Runs Git in `path` with an identity for commits and returns what it printed.
fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(path)
        .args([
            "-c",
            "user.name=Orca Test",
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
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

/// A repository whose `main` has two commits its remote, a bare repository beside it, lacks
/// and lacks one the remote has, with `main` checked out nowhere: HEAD is on `develop`.
fn diverged(root: &Path) -> (std::path::PathBuf, Request) {
    let (repo, other) = (root.join("repo"), root.join("other"));
    git(root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
    git(root, &["init", "-q", "-b", "main", "repo"]);
    fs::write(repo.join("file"), "one\n").unwrap();
    git(&repo, &["add", "file"]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    git(&repo, &["branch", "develop"]);
    git(&repo, &["remote", "add", "origin", "../remote.git"]);
    git(&repo, &["push", "-q", "origin", "main"]);
    git(root, &["clone", "-q", "remote.git", "other"]);
    git(&other, &["commit", "-q", "--allow-empty", "-m", "upstream"]);
    git(&other, &["push", "-q", "origin", "main"]);
    git(&repo, &["fetch", "-q", "origin"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "local a"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "local b"]);
    git(&repo, &["switch", "-q", "develop"]);
    let request = Request {
        branch: "main".into(),
        local_oid: git(&repo, &["rev-parse", "main"]),
        remote_oid: git(&repo, &["rev-parse", "origin/main"]),
    };
    (repo, request)
}

fn tip(repo: &Path, name: &str) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--verify", "--quiet", name])
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8(out.stdout).unwrap().trim_end().to_owned())
}

/// The checkout, index and files Sync and Undo must never touch.
fn checkout(repo: &Path) -> (String, String, String, String) {
    (
        git(repo, &["symbolic-ref", "HEAD"]),
        git(repo, &["ls-files", "--stage"]),
        git(repo, &["status", "--porcelain"]),
        fs::read_to_string(repo.join("file")).unwrap(),
    )
}

#[test]
fn a_new_workspace_reports_local_only_commits_and_fast_forwards_a_branch_only_behind() {
    let dir = tempdir().unwrap();
    let (repo, request) = diverged(dir.path());
    let report = refresh(&repo, "origin/main", "topic");
    assert_eq!(
        report,
        Some(Report {
            branch: "main".into(),
            remote: "origin/main".into(),
            status: Status::LocalOnly {
                commits: 2,
                request: request.clone()
            },
        })
    );
    // A base that is no remote branch, and the branch the workspace itself made, are not looked at.
    assert_eq!(refresh(&repo, "main", "topic"), None);
    assert_eq!(refresh(&repo, "origin/main", "main"), None);
    // Behind only: the branch moves to the remote tip, refs only.
    git(
        &repo,
        &[
            "update-ref",
            "refs/heads/main",
            &format!("{}~2", request.local_oid),
        ],
    );
    let before = checkout(&repo);
    assert_eq!(refresh(&repo, "origin/main", "topic"), None);
    assert_eq!(tip(&repo, "main"), Some(request.remote_oid.clone()));
    assert_eq!(checkout(&repo), before);
    // Up to date, and a branch the repository lacks: nothing to tell.
    assert_eq!(refresh(&repo, "origin/main", "topic"), None);
    git(&repo, &["branch", "-q", "-D", "main"]);
    assert_eq!(refresh(&repo, "origin/main", "topic"), None);
}

#[test]
fn the_suggestion_counts_a_branch_only_behind_that_would_be_moved_and_moves_nothing() {
    let dir = tempdir().unwrap();
    let (repo, request) = diverged(dir.path());
    // Commits only local `main` has: not only behind, nothing to count.
    assert_eq!(behind(&repo, "origin/main"), None);
    // Behind only, by the one commit the remote has: counted, and nothing moves.
    let back = format!("{}~2", request.local_oid);
    git(&repo, &["update-ref", "refs/heads/main", &back]);
    let (local, before) = (tip(&repo, "main"), checkout(&repo));
    assert_eq!(
        behind(&repo, "origin/main"),
        Some(Report {
            branch: "main".into(),
            remote: "origin/main".into(),
            status: Status::Behind { commits: 1 },
        })
    );
    assert_eq!(
        (tip(&repo, "main"), checkout(&repo)),
        (local.clone(), before)
    );
    // A base that is no remote branch is not looked at.
    assert_eq!(behind(&repo, "main"), None);
    // Checked out, its checkout would be moved with it; with two of them, neither is.
    let linked = dir.path().join("linked");
    git(
        &repo,
        &["worktree", "add", "-q", linked.to_str().unwrap(), "main"],
    );
    let counted = behind(&repo, "origin/main").map(|report| report.status);
    assert_eq!(counted, Some(Status::Behind { commits: 1 }));
    git(&repo, &["switch", "-q", "--ignore-other-worktrees", "main"]);
    assert_eq!(behind(&repo, "origin/main"), None);
    git(&repo, &["switch", "-q", "develop"]);
    git(&repo, &["worktree", "remove", linked.to_str().unwrap()]);
    assert_eq!(tip(&repo, "main"), local);
    // Up to date: nothing to tell.
    git(
        &repo,
        &["update-ref", "refs/heads/main", &request.remote_oid],
    );
    assert_eq!(behind(&repo, "origin/main"), None);
}

#[test]
fn a_branch_checked_out_or_reserved_anywhere_is_never_reported_or_moved() {
    let dir = tempdir().unwrap();
    let (repo, request) = diverged(dir.path());
    let reported = refresh(&repo, "origin/main", "topic").map(|report| report.status);
    assert!(matches!(reported, Some(Status::LocalOnly { .. })));
    let linked = dir.path().join("linked");
    git(
        &repo,
        &["worktree", "add", "-q", linked.to_str().unwrap(), "main"],
    );
    assert_eq!(refresh(&repo, "origin/main", "topic"), None);
    let failed = sync(&repo, &request);
    assert_eq!(failed, Outcome::Failed(Reason::CheckedOut.into()));
    assert_eq!(tip(&repo, "main"), Some(request.local_oid.clone()));
    assert_eq!(tip(&repo, "main-backup"), None);
    // Behind and checked out: the checkout's files go with it, so the branch stays.
    git(&linked, &["reset", "-q", "--keep", "HEAD~2"]);
    let behind = tip(&repo, "main");
    assert_eq!(refresh(&repo, "origin/main", "topic"), None);
    assert_eq!(tip(&repo, "main"), behind);
    git(&linked, &["reset", "-q", "--keep", &request.local_oid]);
    git(&repo, &["worktree", "remove", linked.to_str().unwrap()]);

    // A rebase reserves its branch while its worktree shows a detached HEAD.
    git(&repo, &["switch", "-q", "--detach", "develop"]);
    let state = repo.join(".git/rebase-merge");
    fs::create_dir(&state).unwrap();
    fs::write(state.join("head-name"), "refs/heads/main\n").unwrap();
    assert_eq!(refresh(&repo, "origin/main", "topic"), None);
    assert_eq!(
        sync(&repo, &request),
        Outcome::Failed(Reason::CheckedOut.into())
    );
    assert_eq!(tip(&repo, "main"), Some(request.local_oid.clone()));
    fs::remove_dir_all(&state).unwrap();
}

#[test]
fn a_checked_out_base_is_fast_forwarded_only_when_nothing_there_is_in_the_way() {
    let dir = tempdir().unwrap();
    let (repo, _) = diverged(dir.path());
    let other = dir.path().join("other");
    fs::write(other.join("file"), "two\n").unwrap();
    fs::write(other.join("new"), "theirs\n").unwrap();
    fs::write(other.join(".gitignore"), "ignored\n").unwrap();
    git(&other, &["add", "."]);
    git(&other, &["commit", "-q", "-m", "files"]);
    git(&other, &["push", "-q", "origin", "main"]);
    git(&repo, &["fetch", "-q", "origin"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    git(&repo, &["switch", "-q", "main"]);
    let upstream = tip(&repo, "origin/main");
    let update = |created: &str| {
        // The branch-only update leaves a checked-out branch alone, whatever its state.
        let before = tip(&repo, "main");
        assert_eq!(refresh(&repo, "origin/main", created), None);
        assert_eq!(tip(&repo, "main"), before);
        fast_forward_checked_out(&dir.path().join("profile"), &repo, "origin/main", created);
    };
    let unmoved = |why: &str| {
        let (before, files) = (tip(&repo, "main"), checkout(&repo));
        update("topic");
        assert_eq!(tip(&repo, "main"), before, "{why}");
        assert_eq!(checkout(&repo), files, "{why}");
    };
    unmoved("local commits");
    git(&repo, &["reset", "-q", "--hard", "main~2"]);

    fs::write(repo.join("file"), "my edit\n").unwrap();
    unmoved("an uncommitted change");
    git(&repo, &["add", "file"]);
    unmoved("a staged change");
    git(&repo, &["reset", "-q", "--hard"]);
    fs::write(repo.join("new"), "mine\n").unwrap();
    unmoved("an untracked file the update has too");
    // Ignored files too are the user's own.
    let exclude = repo.join(".git/info/exclude");
    fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    fs::write(&exclude, "new\n").unwrap();
    unmoved("an ignored file the update has too");
    assert_eq!(fs::read_to_string(repo.join("new")).unwrap(), "mine\n");
    fs::remove_file(repo.join("new")).unwrap();
    // Unfinished work on a clean tree, with HEAD still on the branch.
    for name in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"] {
        let state = repo.join(".git").join(name);
        fs::write(&state, format!("{}\n", tip(&repo, "develop").unwrap())).unwrap();
        unmoved(name);
        fs::remove_file(state).unwrap();
    }
    for name in ["rebase-merge", "rebase-apply", "sequencer"] {
        let state = repo.join(".git").join(name);
        fs::create_dir(&state).unwrap();
        unmoved(name);
        fs::remove_dir(state).unwrap();
    }
    // The new workspace's own branch is not looked at.
    let before = tip(&repo, "main");
    update("main");
    assert_eq!(tip(&repo, "main"), before);

    // Clean, with an unrelated untracked file; settings that would squash or make a merge
    // commit do not apply.
    fs::write(repo.join("notes"), "mine\n").unwrap();
    git(&repo, &["config", "branch.main.mergeOptions", "--squash"]);
    git(&repo, &["config", "pull.twohead", "ours"]);
    update("topic");
    assert_eq!(tip(&repo, "main"), upstream);
    assert_eq!(git(&repo, &["symbolic-ref", "HEAD"]), "refs/heads/main");
    assert_eq!(git(&repo, &["status", "--porcelain"]), "?? notes");
    assert_eq!(fs::read_to_string(repo.join("file")).unwrap(), "two\n");
    assert_eq!(fs::read_to_string(repo.join("notes")).unwrap(), "mine\n");
}

#[test]
fn sync_saves_the_commits_on_a_backup_branch_and_undo_puts_them_back() {
    let dir = tempdir().unwrap();
    let (repo, request) = diverged(dir.path());
    fs::write(repo.join("file"), "my edit\n").unwrap();
    let before = checkout(&repo);
    // Repository code never runs: this hook would refuse every ref update.
    let hooks = repo.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    fs::write(hooks.join("reference-transaction"), "#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let executable = fs::Permissions::from_mode(0o755);
        fs::set_permissions(hooks.join("reference-transaction"), executable).unwrap();
    }

    let synced = sync(&repo, &request);
    assert_eq!(
        synced,
        Outcome::Done {
            backup: "main-backup".into(),
            checked_out_after: false
        }
    );
    assert_eq!(tip(&repo, "main"), Some(request.remote_oid.clone()));
    assert_eq!(tip(&repo, "main-backup"), Some(request.local_oid.clone()));
    assert_eq!(checkout(&repo), before);
    // Nothing is left to sync, and a second look agrees it committed.
    assert_eq!(
        sync(&repo, &request),
        Outcome::Failed(Reason::Changed.into())
    );
    assert_eq!(reconcile(&repo, &request, "main-backup"), synced);

    let restored = undo(&repo, &request, "main-backup");
    assert!(matches!(restored, Outcome::Done { ref backup, .. } if backup == "main-backup"));
    assert_eq!(tip(&repo, "main"), Some(request.local_oid.clone()));
    assert_eq!(tip(&repo, "main-backup"), Some(request.local_oid.clone()));
    assert_eq!(checkout(&repo), before);
    let log = git(
        &repo,
        &["reflog", "show", "--format=%gs", "refs/heads/main"],
    );
    assert!(log.starts_with("ruca: undo sync of main, local commits stay on main-backup\n"));
    assert!(log.contains("ruca: sync main to remote, local commits on main-backup"));
}

#[test]
fn undo_leaves_a_branch_that_moved_or_is_checked_out_since_the_sync() {
    let dir = tempdir().unwrap();
    let (repo, request) = diverged(dir.path());
    assert!(matches!(sync(&repo, &request), Outcome::Done { .. }));
    let linked = dir.path().join("linked");
    git(
        &repo,
        &["worktree", "add", "-q", linked.to_str().unwrap(), "main"],
    );
    assert_eq!(
        undo(&repo, &request, "main-backup"),
        Outcome::Failed(Reason::CheckedOut.into())
    );
    git(&linked, &["commit", "-q", "--allow-empty", "-m", "newer"]);
    git(&repo, &["worktree", "remove", linked.to_str().unwrap()]);
    let newer = tip(&repo, "main");
    assert_eq!(
        undo(&repo, &request, "main-backup"),
        Outcome::Failed(Reason::Changed.into())
    );
    assert_eq!(tip(&repo, "main"), newer);
    assert_eq!(tip(&repo, "main-backup"), Some(request.local_oid.clone()));
}

#[test]
fn sync_refuses_a_branch_that_moved_since_it_was_counted() {
    let dir = tempdir().unwrap();
    let (repo, request) = diverged(dir.path());
    let tree = format!("{}^{{tree}}", request.local_oid);
    let newer = git(
        &repo,
        &[
            "commit-tree",
            &tree,
            "-p",
            &request.local_oid,
            "-m",
            "newer",
        ],
    );
    git(&repo, &["update-ref", "refs/heads/main", &newer]);
    assert_eq!(
        sync(&repo, &request),
        Outcome::Failed(Reason::Changed.into())
    );
    assert_eq!(tip(&repo, "main"), Some(newer));
    assert_eq!(tip(&repo, "main-backup"), None);
}

#[test]
fn sync_skips_backup_names_taken_in_any_case_or_as_a_folder_of_branches() {
    let dir = tempdir().unwrap();
    let (repo, request) = diverged(dir.path());
    git(&repo, &["branch", "MAIN-Backup", &request.remote_oid]);
    git(&repo, &["pack-refs", "--all"]);
    git(
        &repo,
        &["branch", "main-backup-2/nested", &request.remote_oid],
    );
    assert_eq!(
        sync(&repo, &request),
        Outcome::Done {
            backup: "main-backup-3".into(),
            checked_out_after: false
        }
    );
    assert_eq!(tip(&repo, "MAIN-Backup"), Some(request.remote_oid.clone()));
    assert_eq!(tip(&repo, "main-backup-3"), Some(request.local_oid.clone()));
    assert_eq!(tip(&repo, "main"), Some(request.remote_oid.clone()));
}

#[test]
fn sync_refuses_a_symbolic_branch_bad_ids_and_nothing_local_only() {
    let dir = tempdir().unwrap();
    let (repo, request) = diverged(dir.path());
    git(
        &repo,
        &["symbolic-ref", "refs/heads/alias", "refs/heads/main"],
    );
    let not_eligible = Outcome::Failed(Reason::NotEligible.into());
    let alias = Request {
        branch: "alias".into(),
        ..request.clone()
    };
    assert_eq!(sync(&repo, &alias), not_eligible);
    let zero = Request {
        local_oid: "0".repeat(request.local_oid.len()),
        ..request.clone()
    };
    assert_eq!(sync(&repo, &zero), not_eligible);
    let behind = Request {
        local_oid: git(&repo, &["rev-parse", "main~2"]),
        ..request.clone()
    };
    git(&repo, &["update-ref", "refs/heads/main", &behind.local_oid]);
    assert_eq!(sync(&repo, &behind), not_eligible);
    assert_eq!(tip(&repo, "main-backup"), None);
    assert_eq!(tip(&repo, "main"), Some(behind.local_oid));
}
