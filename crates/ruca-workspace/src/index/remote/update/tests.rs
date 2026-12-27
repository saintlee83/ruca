use super::{
    super::{
        Online, Operation, Target,
        force::tests::{clone, git, rewritten, save},
        pull_policy_tests::ENDED,
        transfer_online,
    },
    *,
};
use std::path::PathBuf;

fn update(path: &Path, how: Bring) -> io::Result<Target> {
    let online = Online::default();
    transfer_online(path, Operation::Update(how), None, None, Some(&online))
}

/// `topic` with a commit here and another one on the remote.
fn diverged() -> (tempfile::TempDir, PathBuf) {
    let (dir, path) = rewritten();
    let other = clone(dir.path(), "other");
    // Of someone else, so that a test that takes it off again has not rewritten it.
    git(&other, &["config", "user.email", "bo@example.invalid"]);
    git(&other, &["switch", "-q", "topic"]);
    save(&other, "theirs");
    git(&other, &["push", "-q", "origin", "topic"]);
    git(&path, &["reset", "-q", "--hard", "origin/topic"]);
    save(&path, "ours");
    (dir, path)
}

fn parents(path: &Path) -> usize {
    let parents = git(path, &["log", "-1", "--format=%P"]);
    parents.split_whitespace().count()
}

#[test]
fn a_branch_that_moved_on_here_and_there_goes_by_the_settings() -> io::Result<()> {
    const STOPS: usize = 0;
    const REBASED: usize = 1;
    const MERGED: usize = 2;
    let (_dir, path) = diverged();
    let ours = git(&path, &["rev-parse", "HEAD"]);
    for (settings, how, expected) in [
        (&[][..], Bring::Configured, STOPS),
        (&[("pull.rebase", "true")], Bring::Configured, REBASED),
        (&[("pull.rebase", "1")], Bring::Configured, REBASED),
        (&[("pull.rebase", "false")], Bring::Configured, MERGED),
        (&[("pull.rebase", "merges")], Bring::Configured, REBASED),
        // That is edited in a terminal.
        (&[("pull.rebase", "interactive")], Bring::Configured, STOPS),
        (
            &[("pull.rebase", "true"), ("branch.topic.rebase", "false")],
            Bring::Configured,
            MERGED,
        ),
        (&[("pull.ff", "true")], Bring::Configured, MERGED),
        (&[("pull.ff", "false")], Bring::Configured, MERGED),
        (
            &[("pull.ff", "only"), ("pull.rebase", "true")],
            Bring::Configured,
            STOPS,
        ),
        // Git does not take this for an answer either.
        (&[("merge.ff", "true")], Bring::Configured, STOPS),
        (
            &[("pull.rebase", "false"), ("merge.ff", "only")],
            Bring::Configured,
            STOPS,
        ),
        // A click counts for more than any of them.
        (&[], Bring::Merge, MERGED),
        (&[], Bring::Rebase, REBASED),
        (
            &[("pull.ff", "only"), ("merge.ff", "only")],
            Bring::Merge,
            MERGED,
        ),
        (
            &[("pull.ff", "only"), ("pull.rebase", "false")],
            Bring::Rebase,
            REBASED,
        ),
    ] {
        for (key, value) in settings {
            git(&path, &["config", key, value]);
        }
        let done = update(&path, how);
        if expected == STOPS {
            let error = done.err().expect("this stops").to_string();
            assert_eq!(error, PULL_DIVERGED, "{settings:?}");
            assert_eq!(git(&path, &["rev-parse", "HEAD"]), ours);
        } else {
            done?;
            assert_eq!(parents(&path), expected, "{settings:?} {how:?}");
            git(
                &path,
                &["merge-base", "--is-ancestor", "origin/topic", "HEAD"],
            );
        }
        assert_eq!(git(&path, &["status", "--porcelain"]), "");
        if expected == MERGED {
            // As `git pull` words it, and not by an ID.
            let subject = git(&path, &["log", "-1", "--format=%s"]);
            assert!(subject.starts_with("Merge branch 'topic' of "), "{subject}");
        }
        git(&path, &["reset", "-q", "--hard", &ours]);
        for (key, _) in settings {
            git(&path, &["config", "--unset", key]);
        }
    }
    for key in ["pull.rebase", "pull.ff"] {
        git(&path, &["config", key, "sideways"]);
        let error = update(&path, Bring::Configured).err().unwrap().to_string();
        assert!(error.contains("the value sideways"), "{error}");
        assert_eq!(git(&path, &["rev-parse", "HEAD"]), ours);
        git(&path, &["config", "--unset", key]);
    }
    Ok(())
}

#[test]
fn a_merge_that_is_not_finished_is_not_forgotten() -> io::Result<()> {
    let (_dir, path) = diverged();
    git(&path, &["config", "rebase.autoStash", "true"]);
    git(&path, &["switch", "-qc", "side", "HEAD~1"]);
    save(&path, "side");
    git(&path, &["switch", "-q", "topic"]);
    git(&path, &["merge", "-q", "--no-commit", "side"]);
    let side = git(&path, &["rev-parse", "side"]);
    for how in [Bring::Merge, Bring::Rebase] {
        let error = update(&path, how).err().unwrap().to_string();
        assert!(error.contains("Finish or abort the merge"), "{error}");
    }
    let base = git(&path, &["rev-parse", "main"]);
    let rebase = crate::index::BranchAction::Rebase { base: &base };
    let error = crate::index::change_branch(&path, rebase).unwrap_err();
    let error = error.to_string();
    assert!(error.contains("Finish or abort the merge"), "{error}");
    assert_eq!(git(&path, &["rev-parse", "MERGE_HEAD"]), side);
    Ok(())
}

#[test]
fn a_branch_that_is_only_behind_or_ahead_is_not_rewritten() -> io::Result<()> {
    let (_dir, path) = diverged();
    let ours = git(&path, &["rev-parse", "HEAD"]);
    git(&path, &["fetch", "-q"]);
    let theirs = git(&path, &["rev-parse", "origin/topic"]);
    for (key, value, merges) in [
        ("pull.rebase", "true", false),
        ("pull.ff", "only", false),
        ("pull.ff", "false", true),
        ("merge.ff", "false", true),
    ] {
        git(&path, &["reset", "-q", "--hard", "HEAD~1"]);
        git(&path, &["config", key, value]);
        update(&path, Bring::Configured)?;
        let expected = if merges { "HEAD^2" } else { "HEAD" };
        assert_eq!(git(&path, &["rev-parse", expected]), theirs, "{key}");
        git(&path, &["config", "--unset", key]);
        git(&path, &["reset", "-q", "--hard", &ours]);
    }
    // A merge that is only here is not taken apart when there is nothing to pull.
    update(&path, Bring::Merge)?;
    let merged = git(&path, &["rev-parse", "HEAD"]);
    git(&path, &["config", "pull.rebase", "true"]);
    update(&path, Bring::Configured)?;
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), merged);
    Ok(())
}

#[test]
fn a_merge_among_the_commits_survives_a_rebase_that_was_chosen() -> io::Result<()> {
    let (_dir, path) = diverged();
    git(&path, &["switch", "-qc", "side", "HEAD~1"]);
    save(&path, "side");
    git(&path, &["switch", "-q", "topic"]);
    git(&path, &["merge", "-q", "--no-edit", "side"]);
    update(&path, Bring::Rebase)?;
    assert_eq!(parents(&path), 2);
    assert!(path.join("side").is_file() && path.join("theirs").is_file());
    Ok(())
}

#[test]
fn a_commit_that_someone_took_off_the_remote_is_not_lost_here() -> io::Result<()> {
    let (dir, path) = rewritten();
    git(&path, &["reset", "-q", "--hard", "origin/topic"]);
    let other = clone(dir.path(), "other");
    git(&other, &["switch", "-q", "topic"]);
    git(&other, &["reset", "-q", "--hard", "HEAD~1"]);
    save(&other, "instead");
    git(&other, &["push", "-q", "--force", "origin", "topic"]);
    save(&path, "ours");
    git(&path, &["config", "pull.rebase", "true"]);
    update(&path, Bring::Configured)?;
    let subjects = git(&path, &["log", "--format=%s"]);
    assert_eq!(subjects, "ours\nfirst\ninstead\nbase");
    Ok(())
}

#[test]
fn a_pull_does_not_bring_back_what_the_user_rewrote() -> io::Result<()> {
    let (dir, path) = rewritten();
    let own = git(&path, &["rev-parse", "HEAD"]);
    git(&path, &["config", "pull.rebase", "true"]);
    let error = update(&path, Bring::Configured).err().unwrap();
    assert_eq!(error.to_string(), PULL_REWRITTEN);
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), own);
    // With something new of someone else there, it is an ordinary pull again.
    let other = clone(dir.path(), "other");
    git(&other, &["switch", "-q", "topic"]);
    save(&other, "theirs");
    git(&other, &["push", "-q", "origin", "topic"]);
    update(&path, Bring::Configured)?;
    let subjects = git(&path, &["log", "--format=%s"]);
    assert_eq!(subjects, "second\ntheirs\nfirst\nbase");
    // The user can want them back.
    git(&path, &["reset", "-q", "--hard", &own]);
    update(&path, Bring::Merge)?;
    assert_eq!(parents(&path), 2);
    Ok(())
}

#[test]
fn nothing_is_pulled_into_another_branch_or_an_unrelated_one() -> io::Result<()> {
    let (dir, path) = diverged();
    let main = git(&path, &["rev-parse", "main"]);
    let repo = path.clone();
    ENDED.set(Some(Box::new(move || {
        git(&repo, &["switch", "-q", "main"]);
    })));
    let done = update(&path, Bring::Rebase);
    ENDED.set(None);
    let error = done.err().unwrap().to_string();
    assert!(
        error.contains("topic is not checked out any more"),
        "{error}"
    );
    assert_eq!(git(&path, &["rev-parse", "main"]), main);

    git(&path, &["switch", "-q", "--orphan", "alone"]);
    save(&path, "alone");
    let remote = dir.path().join("remote.git");
    git(
        &path,
        &["push", "-q", remote.to_str().unwrap(), "topic:alone"],
    );
    git(&path, &["config", "branch.alone.remote", "origin"]);
    git(&path, &["config", "branch.alone.merge", "refs/heads/alone"]);
    let error = update(&path, Bring::Merge).err().unwrap().to_string();
    assert!(error.contains("have no commit in common"), "{error}");
    assert!(!error.contains("shallow"));
    Ok(())
}

#[test]
fn files_in_the_way_and_uncommitted_changes_stop_it_before_it_begins() -> io::Result<()> {
    let (_dir, path) = diverged();
    let ours = git(&path, &["rev-parse", "HEAD"]);
    for how in [Bring::Merge, Bring::Rebase] {
        fs::write(path.join("theirs"), "mine")?;
        let error = update(&path, how).err().unwrap().to_string();
        assert!(
            error.starts_with("Files that Git does not track"),
            "{error}"
        );
        fs::write(path.join(".git/info/exclude"), "theirs\n")?;
        let error = update(&path, how).err().unwrap().to_string();
        assert!(error.contains("ignored files of yours: theirs."), "{error}");
        assert_eq!(fs::read_to_string(path.join("theirs"))?, "mine");
        fs::rename(path.join("theirs"), path.join(".git/moved"))?;
        fs::write(path.join(".git/info/exclude"), "")?;
        assert_eq!(git(&path, &["rev-parse", "HEAD"]), ours);
        assert_eq!(git(&path, &["status", "--porcelain"]), "");
    }
    fs::write(path.join("ours"), "edited")?;
    let error = update(&path, Bring::Rebase).err().unwrap().to_string();
    assert!(
        error.starts_with("Files with uncommitted changes"),
        "{error}"
    );
    // The setting of a pull goes before the one of a rebase.
    git(&path, &["config", "pull.autoStash", "true"]);
    update(&path, Bring::Rebase)?;
    assert_eq!(fs::read_to_string(path.join("ours"))?, "edited");
    Ok(())
}
