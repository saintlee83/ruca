use super::*;
use crate::index::remote::Bring;
use std::{cell::RefCell, fs, path::PathBuf, process::Command};

thread_local! {
    /// What happens between the last look at the branch and its push.
    pub(super) static BEFORE_PUSH: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

fn plan(path: &Path) -> io::Result<Plan> {
    super::plan(path, &Online::default())
}

pub(in crate::index) fn git(path: &Path, args: &[&str]) -> String {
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

pub(in crate::index) fn save(path: &Path, subject: &str) -> String {
    fs::write(path.join(subject), subject).unwrap();
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", subject]);
    git(path, &["rev-parse", "HEAD"])
}

pub(in crate::index) fn clone(root: &Path, name: &str) -> PathBuf {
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
pub(in crate::index) fn rewritten() -> (tempfile::TempDir, PathBuf) {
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

pub(in crate::index) fn there(root: &Path, branch: &str) -> String {
    git(&root.join("remote.git"), &["rev-parse", branch])
}

#[test]
fn a_plan_names_the_commits_it_replaces_and_sends_what_was_committed_since() -> io::Result<()> {
    let (dir, path) = rewritten();
    assert_eq!(counterpart(&path)?, Counterpart::Rewritten);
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
    plan.send(&path, &Online::default())?;
    assert_eq!(there(dir.path(), "topic"), tip);
    Ok(())
}

#[test]
fn a_stopped_git_am_waits_for_no_other_commits_and_is_not_pushed_or_pulled() -> io::Result<()> {
    use crate::index::{
        BranchAction, change_branch,
        remote::{Operation, transfer_online},
    };
    let (dir, path) = rewritten();
    let online = Online::default();
    let shown = plan(&path)?;
    let sent = there(dir.path(), "topic");
    let tip = git(&path, &["rev-parse", "HEAD"]);
    // What is there already cannot be added again. Without conflicts, Git lets all of this pass.
    let patch = dir.path().join("second.patch");
    let mail = git(&path, &["format-patch", "-1", "--stdout"]);
    fs::write(&patch, mail + "\n")?;
    let mut am = Command::new("git");
    am.current_dir(&path).arg("am").arg(&patch);
    assert!(!am.output()?.status.success());

    let pull = Operation::Update(Bring::Configured);
    let push = Operation::Push {
        force_with_lease: false,
    };
    let branch = |action| change_branch(&path, action).map(|_| ());
    for (what, done) in [
        ("plan", plan(&path).map(|_| ())),
        ("force push", shown.send(&path, &online)),
        (
            "pull",
            transfer_online(&path, pull, None, None, Some(&online)).map(|_| ()),
        ),
        (
            "push",
            transfer_online(&path, push, None, None, Some(&online)).map(|_| ()),
        ),
        ("merge", branch(BranchAction::Merge { commit: &sent })),
        ("pick", branch(BranchAction::CherryPick { commit: &sent })),
        ("revert", branch(BranchAction::Revert { commit: &tip })),
        (
            "forward",
            branch(BranchAction::FastForward { commit: &tip }),
        ),
    ] {
        let refused = done.expect_err(what).to_string();
        assert!(refused.contains("Finish or abort the git am"), "{refused}");
    }
    assert!(!path.join(".git/FETCH_HEAD").exists());
    assert_eq!(there(dir.path(), "topic"), sent);
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), tip);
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
    let refused = shown
        .send(&path, &Online::default())
        .unwrap_err()
        .to_string();
    assert!(refused.contains("nothing was replaced"), "{refused}");
    assert!(refused.contains("[rejected]"), "{refused}");
    let refused = plan(&path).err().unwrap().to_string();
    assert!(
        refused.contains("not where it was last fetched"),
        "{refused}"
    );
    assert_eq!(there(dir.path(), "topic"), theirs);
    // A fetch in the background does not widen what was agreed to.
    git(&path, &["fetch", "-q"]);
    assert!(shown.send(&path, &Online::default()).is_err());
    assert_eq!(there(dir.path(), "topic"), theirs);
    // Now it is known, and still nothing that the user took off.
    assert_eq!(counterpart(&path)?, Counterpart::Shared);
    let refused = plan(&path).err().unwrap().to_string();
    assert!(refused.contains("commits of someone else"), "{refused}");
    Ok(())
}

#[test]
fn another_history_or_branch_than_the_one_shown_is_not_pushed() -> io::Result<()> {
    let (dir, path) = rewritten();
    let before = there(dir.path(), "topic");
    let shown = plan(&path)?;
    git(&path, &["reset", "-q", "--hard", "main"]);
    assert!(shown.check(&path).is_err());
    let refused = shown
        .send(&path, &Online::default())
        .unwrap_err()
        .to_string();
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
    assert_eq!(counterpart(&path)?, Counterpart::None);
    assert!(plan(&path).is_err());
    git(&path, &["switch", "-q", "main"]);
    assert_eq!(counterpart(&path)?, Counterpart::Shared);
    assert!(plan(&path)?.default);
    git(
        &path,
        &["commit", "-q", "--amend", "--allow-empty", "-m", "anew"],
    );
    assert_eq!(counterpart(&path)?, Counterpart::RewrittenDefault);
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
fn a_shallow_clone_replaces_nothing_below_where_it_ends() -> io::Result<()> {
    let (dir, _) = rewritten();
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
    for (key, value) in [
        ("user.name", "Ada"),
        ("user.email", "ada@example.invalid"),
        ("commit.gpgSign", "false"),
    ] {
        git(&shallow, &["config", key, value]);
    }
    assert_eq!(plan(&shallow)?.replaced, 0);
    // Git writes the amended commit without the parent it does not have, so that a push of it
    // would take off all that the branch builds on.
    let amend = ["commit", "-q", "--amend", "-m", "again"];
    git(&shallow, &amend);
    assert_eq!(counterpart(&shallow)?, Counterpart::Shared);
    let refused = plan(&shallow).err().unwrap().to_string();
    assert!(refused.contains("git fetch --unshallow"), "{refused}");
    // Where the whole of what goes is known, it is as in any other clone.
    git(&shallow, &["reset", "-q", "--hard", "origin/topic"]);
    save(&shallow, "third");
    git(&shallow, &["push", "-q", "origin", "topic"]);
    git(&shallow, &amend);
    assert_eq!(counterpart(&shallow)?, Counterpart::Rewritten);
    assert_eq!(plan(&shallow)?.replaced, 1);
    Ok(())
}

#[test]
fn a_replaced_or_grafted_commit_does_not_hide_what_is_lost() -> io::Result<()> {
    let (dir, path) = rewritten();
    let shown = plan(&path)?;
    let (tip, lost) = (
        there(dir.path(), "topic"),
        git(&path, &["rev-parse", "HEAD"]),
    );
    let hides = |path: &Path| {
        git(path, &["merge-base", "--is-ancestor", &tip, &lost]);
    };
    git(&path, &["replace", "--graft", "HEAD", &tip]);
    hides(&path);
    let found = plan(&path)?;
    assert_eq!((found.replaced, &found.latest), (1, &shown.latest));
    git(&path, &["replace", "--delete", "HEAD"]);
    let info = path.join(".git/info");
    fs::create_dir_all(&info)?;
    fs::write(info.join("grafts"), format!("{lost} {tip}\n"))?;
    hides(&path);
    assert_eq!(plan(&path)?.replaced, 1);
    // A branch that only seems to build on what was shown is not pushed either.
    fs::remove_file(info.join("grafts"))?;
    git(&path, &["reset", "-q", "--hard", "main"]);
    save(&path, "unrelated");
    git(&path, &["replace", "--graft", "HEAD", &lost]);
    git(&path, &["merge-base", "--is-ancestor", &lost, "HEAD"]);
    assert!(shown.send(&path, &Online::default()).is_err());
    assert_eq!(there(dir.path(), "topic"), tip);
    Ok(())
}

#[test]
fn subjects_are_named_in_every_encoding() -> io::Result<()> {
    let (_dir, path) = rewritten();
    git(&path, &["reset", "-q", "--hard", "origin/topic"]);
    git(&path, &["commit", "-q", "--allow-empty", "-m", "caf\u{e9}"]);
    git(&path, &["push", "-q", "origin", "topic"]);
    git(&path, &["reset", "-q", "--hard", "main"]);
    git(&path, &["config", "i18n.logOutputEncoding", "ISO-8859-1"]);
    let plan = plan(&path)?;
    assert_eq!((plan.replaced, plan.latest.len()), (2, 2));
    assert!(
        plan.latest[0].ends_with(" Ada: caf\u{e9}"),
        "{:?}",
        plan.latest
    );
    Ok(())
}

#[test]
fn the_address_that_is_pushed_to_is_asked_and_kept() -> io::Result<()> {
    let (dir, path) = rewritten();
    let root = dir.path();
    git(root, &["clone", "-q", "--bare", "remote.git", "fork.git"]);
    let fork = root.join("fork.git");
    git(&fork, &["symbolic-ref", "HEAD", "refs/heads/topic"]);
    let before = plan(&path)?;
    assert!(!before.default);
    let pushed_to = |to: &Path| {
        let to = to.to_str().unwrap();
        git(&path, &["remote", "set-url", "--push", "origin", to]);
    };
    pushed_to(&fork);
    // It has the same commit there, but it is not the place that was shown.
    for refused in [before.check(&path), before.send(&path, &Online::default())] {
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains("another address"), "{refused}");
    }
    let shown = plan(&path)?;
    assert!(shown.default);
    // What is there now counts, not what is where the remote is fetched from.
    let main = git(&path, &["rev-parse", "main"]);
    git(&fork, &["update-ref", "refs/heads/topic", &main]);
    let refused = plan(&path).err().unwrap().to_string();
    assert!(refused.contains("another address"), "{refused}");
    assert!(shown.send(&path, &Online::default()).is_err());
    git(
        &path,
        &[
            "remote",
            "set-url",
            "--add",
            "--push",
            "origin",
            "elsewhere",
        ],
    );
    assert!(plan(&path).is_err());
    Ok(())
}

#[test]
fn a_branch_that_moves_at_the_last_moment_is_pushed_as_it_was_looked_at() -> io::Result<()> {
    let (dir, path) = rewritten();
    let own = git(&path, &["rev-parse", "HEAD"]);
    git(&path, &["branch", "--unset-upstream"]);
    let shown = plan(&path)?;
    let repo = path.clone();
    let race = move || drop(git(&repo, &["reset", "-q", "--hard", "main"]));
    BEFORE_PUSH.set(Some(Box::new(race)));
    let sent = shown.send(&path, &Online::default());
    BEFORE_PUSH.set(None);
    sent?;
    assert_eq!(there(dir.path(), "topic"), own);
    assert_eq!(
        git(&path, &["rev-parse", "--symbolic-full-name", "@{upstream}"]),
        "refs/remotes/origin/topic"
    );
    Ok(())
}

#[test]
fn a_shallow_clone_that_cuts_off_a_merged_branch_says_so() -> io::Result<()> {
    let (dir, path) = rewritten();
    git(&path, &["switch", "-qc", "side", "main"]);
    for name in ["one", "two", "three"] {
        save(&path, name);
    }
    git(&path, &["switch", "-q", "topic"]);
    git(&path, &["merge", "-q", "--no-edit", "side"]);
    git(&path, &["push", "-q", "--force", "origin", "topic"]);
    let remote = dir.path().join("remote.git").display().to_string();
    let remote = remote.replace('\\', "/");
    let url = format!("file:///{}", remote.trim_start_matches('/'));
    let args = [
        "clone",
        "-q",
        "--depth=2",
        "--branch=topic",
        &url,
        "shallow",
    ];
    git(dir.path(), &args);
    let shallow = crate::canonical_path(&dir.path().join("shallow"))?;
    git(&shallow, &["config", "user.email", "ada@example.invalid"]);
    git(&shallow, &["reset", "-q", "--hard", "HEAD^1"]);
    // The histories meet, and still two of the merged commits are not known here.
    git(&shallow, &["merge-base", "origin/topic", "HEAD"]);
    let refused = plan(&shallow).err().unwrap().to_string();
    assert!(refused.contains("This is a shallow clone"), "{refused}");
    git(&path, &["reset", "-q", "--hard", "HEAD^1"]);
    assert_eq!(plan(&path)?.replaced, 4);
    Ok(())
}

/// A clone of someone else, on `topic`.
fn colleague(root: &Path) -> PathBuf {
    let other = clone(root, "colleague");
    git(&other, &["config", "user.name", "Bo"]);
    git(&other, &["config", "user.email", "bo@example.invalid"]);
    git(&other, &["switch", "-q", "topic"]);
    other
}

/// Adds a commit of someone else to `topic` on the remote.
fn someone_pushes(root: &Path) {
    let other = colleague(root);
    save(&other, "theirs");
    git(&other, &["push", "-q", "origin", "topic"]);
}

/// Takes `topic` to where the remote has it.
fn pulls(path: &Path) {
    git(path, &["reset", "-q", "--hard", "origin/topic"]);
    git(path, &["pull", "-q", "--ff-only"]);
}

#[test]
fn only_what_the_user_took_off_the_branch_can_be_replaced() -> io::Result<()> {
    type Way = (&'static str, fn(&Path, &Path), Counterpart);
    let ways: [Way; 14] = [
        ("a reset of own commits", |_, _| {}, Counterpart::Rewritten),
        (
            "an amend",
            |_, path| {
                git(path, &["reset", "-q", "--hard", "origin/topic"]);
                git(path, &["commit", "-q", "--amend", "-m", "again"]);
                save(path, "more");
            },
            Counterpart::Rewritten,
        ),
        (
            "a rebase, also over a commit of someone else",
            |root, path| {
                someone_pushes(root);
                git(path, &["reset", "-q", "--hard", "origin/topic"]);
                git(path, &["pull", "-q", "--ff-only"]);
                git(path, &["switch", "-q", "main"]);
                save(path, "newer");
                git(path, &["switch", "-q", "topic"]);
                git(path, &["rebase", "-q", "main"]);
                save(path, "more");
            },
            Counterpart::Rewritten,
        ),
        (
            "a rebase in another worktree",
            |root, path| {
                git(path, &["reset", "-q", "--hard", "origin/topic"]);
                git(path, &["switch", "-q", "main"]);
                save(path, "newer");
                let linked = root.join("linked");
                git(path, &["worktree", "add", "-q", "../linked", "topic"]);
                git(&linked, &["rebase", "-q", "main"]);
                git(path, &["worktree", "remove", "../linked"]);
                git(path, &["switch", "-q", "topic"]);
            },
            Counterpart::Rewritten,
        ),
        (
            "a reset of a commit of someone else",
            |root, path| {
                someone_pushes(root);
                git(path, &["reset", "-q", "--hard", "origin/topic"]);
                git(path, &["pull", "-q", "--ff-only"]);
                git(path, &["reset", "-q", "--hard", "HEAD~1"]);
                git(path, &["commit", "-q", "--amend", "-m", "again"]);
            },
            Counterpart::Shared,
        ),
        (
            "a rebase that leaves out a commit of someone else",
            |root, path| {
                someone_pushes(root);
                pulls(path);
                save(path, "more");
                git(path, &["rebase", "-q", "--onto", "HEAD~2", "HEAD~1"]);
            },
            Counterpart::Shared,
        ),
        (
            "one of two commits of someone else, made in the same second",
            |root, path| {
                let other = colleague(root);
                for name in ["one", "two"] {
                    fs::write(other.join(name), name).unwrap();
                    git(&other, &["add", "."]);
                    let date = "--date=2026-01-01T00:00:00Z";
                    git(&other, &["commit", "-q", date, "-m", "wip"]);
                }
                git(&other, &["push", "-q", "origin", "topic"]);
                pulls(path);
                git(path, &["reset", "-q", "--hard", "main"]);
                git(path, &["cherry-pick", "origin/topic~1"]);
            },
            Counterpart::Shared,
        ),
        (
            "a rebase over a merge that someone else made",
            |root, path| {
                git(path, &["switch", "-q", "main"]);
                save(path, "newer");
                git(path, &["push", "-q", "origin", "main"]);
                git(path, &["switch", "-q", "topic"]);
                let other = colleague(root);
                git(&other, &["merge", "-q", "--no-edit", "origin/main"]);
                git(&other, &["push", "-q", "origin", "topic"]);
                pulls(path);
                git(path, &["rebase", "-q", "main"]);
            },
            Counterpart::Rewritten,
        ),
        (
            "a reset of what someone else rebased",
            |root, path| {
                let other = colleague(root);
                let date = "--date=2026-01-01T00:00:00Z";
                git(&other, &["commit", "-q", "--amend", date, "-m", "first"]);
                git(&other, &["push", "-q", "--force", "origin", "topic"]);
                git(path, &["fetch", "-q"]);
                git(path, &["reset", "-q", "--hard", "origin/topic"]);
                git(path, &["reset", "-q", "--hard", "main"]);
                save(path, "instead");
            },
            Counterpart::Shared,
        ),
        (
            "a reset of a commit under the same address by another name",
            |root, path| {
                let other = colleague(root);
                git(&other, &["config", "user.email", "ada@example.invalid"]);
                save(&other, "theirs");
                git(&other, &["push", "-q", "origin", "topic"]);
                pulls(path);
                git(path, &["reset", "-q", "--hard", "HEAD~1"]);
                save(path, "instead");
            },
            Counterpart::Shared,
        ),
        (
            "a push by someone else after the rebase",
            |root, path| {
                someone_pushes(root);
                git(path, &["fetch", "-q"]);
            },
            Counterpart::Shared,
        ),
        (
            "nothing but commits",
            |_, path| {
                git(path, &["reset", "-q", "--hard", "origin/topic"]);
                save(path, "more");
            },
            Counterpart::Shared,
        ),
        (
            "a branch made anew",
            |_, path| {
                git(path, &["switch", "-qC", "side", "main"]);
                git(path, &["branch", "-q", "-D", "topic"]);
                git(path, &["branch", "-q", "-m", "topic"]);
            },
            Counterpart::Shared,
        ),
        (
            "no log of the branch",
            |_, path| {
                git(
                    path,
                    &["reflog", "expire", "--expire=now", "refs/heads/topic"],
                );
            },
            Counterpart::Shared,
        ),
    ];
    for (what, make, expected) in ways {
        let (dir, path) = rewritten();
        make(dir.path(), &path);
        assert_eq!(counterpart(&path)?, expected, "{what}");
        let replaces = plan(&path).is_ok_and(|plan| plan.replaced > 0);
        assert_eq!(replaces, expected == Counterpart::Rewritten, "{what}");
    }
    Ok(())
}

#[test]
fn a_branch_is_pushed_under_its_own_name_to_where_git_is_set_to_push() -> io::Result<()> {
    let (_dir, path) = rewritten();
    git(&path, &["remote", "add", "fork", "../fork.git"]);
    for (follows, merge, pushes, expected) in [
        (".", "main", None, ("origin", "topic")),
        ("origin", "main", None, ("origin", "topic")),
        (".", "main", Some("fork"), ("fork", "topic")),
        ("origin", "main", Some("fork"), ("fork", "topic")),
        ("origin", "topic", Some("fork"), ("fork", "topic")),
        // As the branch of a pull request from a fork is set up.
        ("fork", "other", None, ("fork", "other")),
    ] {
        git(&path, &["config", "branch.topic.remote", follows]);
        let merge = format!("refs/heads/{merge}");
        git(&path, &["config", "branch.topic.merge", &merge]);
        for key in ["branch.topic.pushRemote", "remote.pushDefault"] {
            if let Some(remote) = pushes {
                git(&path, &["config", key, remote]);
            }
            let (_, remote, branch) = push_target(&path)?;
            assert_eq!((&*remote, &*branch), expected, "{follows} {merge} {key}");
            if pushes.is_some() {
                git(&path, &["config", "--unset", key]);
            }
        }
    }
    Ok(())
}
