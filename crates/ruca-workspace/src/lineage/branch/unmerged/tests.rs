use super::super::tests::{Fixture, fixture, git};
use super::*;
use std::fs;

impl Fixture {
    fn unmerged(&self, name: &str, own: Option<&Path>) -> io::Result<Option<UnmergedBranch>> {
        let head = self.repo(&["rev-parse", &format!("refs/heads/{name}")]);
        self.store.unmerged_branch(&self.project, name, &head, own)
    }

    /// As the dialog asks, with the worktree still there.
    fn seen(&self) -> io::Result<UnmergedBranch> {
        let found = self.unmerged("topic", Some(&self.path))?;
        Ok(found.expect("it is there and not merged"))
    }

    fn drop_unmerged(&self, shown: &UnmergedBranch) -> io::Result<()> {
        self.store.delete_unmerged_branch(&self.project, shown)
    }

    fn own_commit(&self, message: &str) {
        git(
            &self.path,
            &["commit", "-q", "--allow-empty", "-m", message],
        );
    }
}

/// As GitHub answers for a pull request that was squashed.
fn squashed(mut shown: UnmergedBranch) -> UnmergedBranch {
    let into = "main".into();
    shown.pull = Pull::Merged { number: 7, into };
    shown
}

/// Runs `delete` while `race` happens between the last look at the branch and Git's write.
fn racing(race: impl Fn() + 'static, delete: impl FnOnce() -> io::Result<()>) -> String {
    use local_base::tests::BEFORE_WRITE;
    BEFORE_WRITE.set(Some(Box::new(race)));
    let error = delete().unwrap_err().to_string();
    BEFORE_WRITE.set(None);
    error
}

#[test]
fn a_squashed_branch_goes_with_its_log_and_settings_and_can_come_back() -> io::Result<()> {
    let f = fixture()?;
    f.own_commit("second");
    f.repo(&["merge", "-q", "--squash", "topic"]);
    f.repo(&["commit", "-qm", "squashed"]);
    let shown = f.seen()?;
    assert_eq!((&*shown.name, &*shown.base), ("topic", "main"));
    assert_eq!((shown.beyond, shown.lost, shown.logged), (2, 2, 0));
    // The project is on this computer only, so GitHub is not asked.
    assert_eq!((&shown.pull, &shown.first), (&Pull::Unknown, &None));
    let short = f.repo(&["rev-parse", "--short", "topic"]);
    assert_eq!(shown.newest[0], format!("{short} second"));
    assert!(shown.newest[1].ends_with(" own"));
    assert_eq!(shown.ask(&f.project), Pull::Unknown);
    f.repo(&["remote", "add", "origin", "https://github.com/acme/app"]);
    assert_eq!(f.seen()?.pull, Pull::Asked);
    assert_eq!(shown.names(&f.project), ["topic"]);
    f.repo(&["config", "branch.topic.merge", "refs/heads/pr/topic"]);
    assert_eq!(shown.names(&f.project), ["topic", "pr/topic"]);

    let shown = squashed(shown);
    // Its worktree has to go first.
    assert!(f.drop_unmerged(&shown).is_err() && f.there("topic"));
    f.remove();
    f.repo(&["config", "branch.topic.description", "mine"]);
    f.drop_unmerged(&shown)?;
    assert!(!f.there("topic") && f.there("main"));
    let settings = f.project.path.join(".git/config");
    assert!(!fs::read_to_string(settings)?.contains("topic"));
    assert!(!f.project.path.join(".git/logs/refs/heads/topic").exists());
    // It is gone already, which is what was asked for.
    f.drop_unmerged(&shown)?;
    f.repo(&["branch", "topic", &shown.head]);
    assert_eq!(f.repo(&["log", "-1", "--format=%s", "topic"]), "second");
    Ok(())
}

#[test]
fn a_branch_that_moved_or_would_lose_more_than_was_shown_stays() -> io::Result<()> {
    let f = fixture()?;
    f.repo(&["update-ref", "refs/remotes/origin/topic", "topic"]);
    let shown = f.seen()?;
    assert_eq!((shown.beyond, shown.lost), (1, 0));
    assert!(shown.newest.is_empty());
    // While the dialog is open.
    f.own_commit("late");
    let late = f.repo(&["rev-parse", "topic"]);
    f.remove();
    for shown in [shown.clone(), squashed(shown.clone())] {
        let error = f.drop_unmerged(&shown).unwrap_err().to_string();
        assert!(error.contains("changed since"), "{error}");
        assert_eq!(f.repo(&["rev-parse", "topic"]), late);
    }
    // Only its log has the commit now.
    f.repo(&["branch", "-f", "topic", &shown.head]);
    assert!(f.drop_unmerged(&squashed(shown.clone())).is_err() && f.there("topic"));
    f.repo(&["reflog", "expire", "--expire=all", "refs/heads/topic"]);
    // The remote branch had its commit, too, and is gone. What GitHub merged is not lost.
    f.repo(&["update-ref", "-d", "refs/remotes/origin/topic"]);
    assert!(f.drop_unmerged(&shown).is_err() && f.there("topic"));
    f.drop_unmerged(&squashed(shown))?;
    assert!(!f.there("topic"));
    Ok(())
}

#[test]
fn a_commit_or_a_checkout_at_the_last_moment_keeps_the_branch() -> io::Result<()> {
    let f = fixture()?;
    let shown = f.seen()?;
    f.remove();
    let repo = f.project.path.clone();
    let late = f.repo(&["commit-tree", "-p", "topic", "-m", "late", "topic^{tree}"]);
    let to = late.clone();
    let race = move || drop(git(&repo, &["update-ref", "refs/heads/topic", &to]));
    let error = racing(race, || f.drop_unmerged(&shown));
    assert!(error.contains("moved to another commit"), "{error}");
    assert_eq!(f.repo(&["rev-parse", "topic"]), late);

    f.repo(&["update-ref", "refs/heads/topic", &shown.head]);
    f.repo(&["reflog", "expire", "--expire=all", "refs/heads/topic"]);
    let (repo, twin) = (f.project.path.clone(), f.dir.path().join("twin"));
    let at = twin.to_str().unwrap().to_owned();
    let race = move || drop(git(&repo, &["worktree", "add", "-q", &at, "topic"]));
    let error = racing(race, || f.drop_unmerged(&shown));
    assert!(error.contains("checked out at the last moment"), "{error}");
    assert_eq!(git(&twin, &["rev-parse", "HEAD"]), shown.head);
    assert_eq!(
        git(&twin, &["status", "--porcelain", "--branch"]),
        "## topic"
    );
    // Seen before Git is asked.
    let error = f.drop_unmerged(&shown).unwrap_err().to_string();
    assert!(error.contains("is in use") && f.there("topic"), "{error}");
    Ok(())
}

#[test]
fn only_the_branch_itself_goes_wherever_git_keeps_it() -> io::Result<()> {
    let f = fixture()?;
    f.remove();
    let names = ["fix/a", "fix/a-b", "fix/deep/a", "topic", "topics"];
    for name in &names[..3] {
        f.repo(&["branch", name, "topic"]);
    }
    f.repo(&["branch", "topics", "topic"]);
    f.repo(&["tag", "fix/a", "main"]);
    let rest = |gone: &str| {
        let there = f.repo(&["for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads"]);
        let mut rest = names.to_vec();
        rest.retain(|name| *name != gone);
        let mut there: Vec<_> = there.lines().map(str::to_owned).collect();
        there.retain(|name| name != "main");
        assert_eq!(there, rest, "without {gone}");
    };
    for packed in [false, true] {
        for name in ["fix/a", "topic"] {
            if packed {
                f.repo(&["pack-refs", "--all"]);
            }
            let shown = f.unmerged(name, None)?.unwrap();
            assert_eq!(shown.lost, 0);
            f.drop_unmerged(&shown)?;
            rest(name);
            f.repo(&["branch", name, &shown.head]);
        }
    }
    assert_eq!(f.repo(&["tag"]), "fix/a");
    // The base got its commit while the dialog was open.
    let shown = f.unmerged("topic", None)?.unwrap();
    f.repo(&["merge", "-q", "--ff-only", "topic"]);
    f.drop_unmerged(&shown)?;
    assert!(!f.there("topic") && f.there("topics"));
    Ok(())
}

#[test]
fn the_base_of_another_branch_a_default_one_and_one_in_use_stay() -> io::Result<()> {
    let f = fixture()?;
    let path = Some(&*f.path);
    // Made from it and gone on.
    f.repo(&["branch", "next", "topic"]);
    assert_eq!(f.seen()?.first, None);
    let on = f.repo(&["commit-tree", "-p", "topic", "-m", "on", "topic^{tree}"]);
    f.repo(&["branch", "-f", "next", &on]);
    let shown = f.seen()?;
    assert!(
        shown
            .first
            .as_ref()
            .unwrap()
            .starts_with("next is based on it")
    );
    let other = f.repo(&[
        "commit-tree",
        "-p",
        "main",
        "-p",
        "topic",
        "-m",
        "in",
        "topic^{tree}",
    ]);
    // One that merged it in is not.
    f.repo(&["branch", "-f", "next", &other]);
    assert_eq!(f.seen()?.first, None);
    f.repo(&["branch", "-D", "next"]);
    // It follows it.
    f.repo(&["branch", "-q", "--track", "after", "topic"]);
    f.repo(&["branch", "-qf", "after", "main"]);
    f.repo(&["config", "branch.after.remote", "."]);
    f.repo(&["config", "branch.after.merge", "refs/heads/topic"]);
    assert!(f.seen()?.first.unwrap().starts_with("after is based on it"));
    f.remove();
    let error = f.drop_unmerged(&squashed(shown)).unwrap_err().to_string();
    assert!(error.starts_with("after is based on it") && f.there("topic"));
    f.repo(&["branch", "-D", "after"]);

    // A rebase that goes on there has it, although HEAD is on no branch.
    f.repo(&["worktree", "add", "-q", f.path.to_str().unwrap(), "topic"]);
    fs::write(f.project.path.join("a"), "other")?;
    f.repo(&["add", "."]);
    f.repo(&["commit", "-qm", "conflict"]);
    let mut rebase = std::process::Command::new("git");
    rebase.current_dir(&f.path);
    rebase.args([
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
    ]);
    rebase.args(["rebase", "-q", "main"]);
    assert!(!rebase.output()?.status.success());
    assert_eq!(f.unmerged("topic", path)?, None);
    assert_eq!(f.unmerged("topic", None)?, None);
    git(&f.path, &["rebase", "--abort"]);
    assert!(f.unmerged("topic", path)?.is_some());
    // Another worktree than the one that goes.
    assert_eq!(f.unmerged("topic", None)?, None);
    f.remove();

    for name in ["master", "Trunk", "release"] {
        f.repo(&["branch", name, "topic"]);
    }
    f.repo(&["config", "init.defaultBranch", "trunk"]);
    f.repo(&["branch", "base", "main"]);
    f.store.set_base(&f.project.path, Some("base"))?;
    // Only a default branch went on from it, as after a merge that is not on the remote yet.
    f.repo(&["branch", "-f", "master", &on]);
    assert_eq!(f.unmerged("release", None)?.unwrap().first, None);
    // A disk that ignores case has a file for that name, too.
    let head = f.repo(&["rev-parse", "release"]);
    let other = f
        .store
        .unmerged_branch(&f.project, "Release", &head, None)?;
    assert_eq!(other, None);
    f.store.set_base(&f.project.path, Some("release"))?;
    for name in ["main", "master", "Trunk", "release"] {
        assert_eq!(f.unmerged(name, None)?, None, "{name}");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn no_hook_runs_and_a_lock_is_told() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture()?;
    let shown = f.seen()?;
    f.remove();
    let hooks = f.project.path.join(".git/hooks");
    fs::create_dir_all(&hooks)?;
    let hook = hooks.join("reference-transaction");
    fs::write(&hook, "#!/bin/sh\ntouch ran\n")?;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755))?;
    // Another Git writes to it.
    let lock = f.project.path.join(".git/refs/heads/topic.lock");
    fs::write(&lock, "")?;
    let error = f.drop_unmerged(&shown).unwrap_err().to_string();
    assert!(error.contains("topic.lock") && f.there("topic"), "{error}");
    fs::remove_file(lock)?;
    f.drop_unmerged(&shown)?;
    assert!(!f.there("topic") && !f.project.path.join("ran").exists());
    Ok(())
}

#[test]
fn a_branch_with_a_twin_that_differs_only_in_case_stays() -> io::Result<()> {
    let f = fixture()?;
    let shown = f.seen()?;
    f.remove();
    // Packed, both can be there on a disk that ignores case, too. Git deletes both there.
    f.repo(&["pack-refs", "--all"]);
    f.repo(&["branch", "Topic", "main"]);
    let twins = || {
        let format = "--format=%(refname:lstrip=2)";
        let listed = f.repo(&["for-each-ref", format, "refs/heads/"]);
        listed.lines().filter(|name| *name != "main").count()
    };
    assert_eq!(twins(), 2);
    assert_eq!(f.unmerged("topic", None)?, None);
    let main = f.repo(&["rev-parse", "main"]);
    let merged = f.store.merged_branch(&f.project, "Topic", &main, None)?;
    assert_eq!(merged, None);
    assert!(f.drop_unmerged(&shown).is_err() && twins() == 2);
    Ok(())
}
