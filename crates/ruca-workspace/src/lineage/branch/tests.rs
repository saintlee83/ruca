use super::*;
use std::{cell::RefCell, fs, process::Command};

type Race = Option<Box<dyn Fn()>>;
thread_local! {
    /// What happens between the last look at the branch and Git's deletion of it.
    pub(super) static BEFORE_DELETE: RefCell<Race> = const { RefCell::new(None) };
}

pub(super) fn git(path: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(path)
        .args(["-c", "user.name=Test", "-c", "commit.gpgSign=false"])
        .args(["-c", "user.email=test@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?}: {error}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

pub(super) struct Fixture {
    pub dir: tempfile::TempDir,
    pub store: Store,
    pub project: Project,
    pub path: PathBuf,
}

/// A repository on `main`, and the worktree `topic` with one commit of its own.
pub(super) fn fixture() -> io::Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let repo = dir.path().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "initial"]);
    let store = Store::new(dir.path().join("profile"));
    let project = store.add(&repo)?;
    let path = store
        .create_worktree(&project, "topic", Some(&dir.path().join("topic")))?
        .path;
    fs::write(path.join("a"), "a")?;
    git(&path, &["add", "."]);
    git(&path, &["commit", "-qm", "own"]);
    Ok(Fixture {
        dir,
        store,
        project,
        path,
    })
}

impl Fixture {
    pub fn repo(&self, args: &[&str]) -> String {
        git(&self.project.path, args)
    }
    fn look(&self, name: &str, own: Option<&Path>) -> io::Result<Option<MergedBranch>> {
        let head = self.repo(&["rev-parse", &format!("refs/heads/{name}")]);
        self.store.merged_branch(&self.project, name, &head, own)
    }
    /// As the dialog asks, with the worktree still there.
    fn shown(&self) -> io::Result<Option<MergedBranch>> {
        self.look("topic", Some(&self.path))
    }
    fn merge(&self) {
        self.repo(&["merge", "-q", "--no-ff", "-m", "merged", "topic"]);
    }
    pub fn remove(&self) {
        self.repo(&["worktree", "remove", self.path.to_str().unwrap()]);
    }
    fn delete(&self, shown: &MergedBranch) -> io::Result<()> {
        self.store.delete_merged_branch(&self.project, shown)
    }
    pub fn there(&self, name: &str) -> bool {
        !self.repo(&["branch", "--list", name]).is_empty()
    }
}

#[test]
fn only_a_branch_whose_every_commit_is_in_the_base_goes_and_only_after_its_worktree()
-> io::Result<()> {
    let f = fixture()?;
    assert_eq!(f.shown()?, None);
    // The changes are in main, the commits are not.
    f.repo(&["merge", "-q", "--squash", "topic"]);
    f.repo(&["commit", "-qm", "squashed"]);
    assert_eq!(f.shown()?, None);
    f.merge();
    let shown = f.shown()?.unwrap();
    assert_eq!((&*shown.name, &*shown.base), ("topic", "main"));
    assert_eq!(shown.first, None);

    assert!(f.delete(&shown).is_err() && f.there("topic"));
    f.remove();
    f.delete(&shown)?;
    assert!(!f.there("topic") && f.there("main"));
    // Nothing is lost with it.
    f.repo(&["merge-base", "--is-ancestor", &shown.head, "main"]);
    // It is gone already, which is what was asked for.
    f.delete(&shown)
}

#[test]
fn a_default_branch_and_one_in_use_elsewhere_are_never_offered() -> io::Result<()> {
    let f = fixture()?;
    f.merge();
    // A second worktree has it too.
    let twin = f.dir.path().join("twin");
    let twin = twin.to_str().unwrap();
    f.repo(&["worktree", "add", "-q", "--force", twin, "topic"]);
    assert_eq!(f.shown()?, None);
    f.repo(&["worktree", "remove", twin]);
    assert!(f.shown()?.is_some());
    assert_eq!(f.look("topic", None)?, None);
    // Another name of it.
    f.repo(&["symbolic-ref", "refs/heads/alias", "refs/heads/topic"]);
    assert_eq!(f.look("alias", None)?, None);
    // As the base, it would have all commits of the branch it is, merged or not.
    assert_eq!(f.shown()?, None);
    f.repo(&["symbolic-ref", "--delete", "refs/heads/alias"]);

    f.repo(&["branch", "release"]);
    for name in ["master", "Trunk", "stable"] {
        f.repo(&["branch", name]);
    }
    assert!(f.look("stable", None)?.is_some());
    f.repo(&["config", "init.defaultBranch", "trunk"]);
    f.repo(&["update-ref", "refs/remotes/my/fork/stable", "main"]);
    let head = "refs/remotes/my/fork/HEAD";
    f.repo(&["symbolic-ref", head, "refs/remotes/my/fork/stable"]);
    f.store.set_base(&f.project.path, Some("release"))?;
    for name in ["main", "master", "Trunk", "stable", "release"] {
        assert_eq!(f.look(name, None)?, None, "{name}");
    }
    Ok(())
}

#[test]
fn a_branch_with_an_unknown_remote_state_is_not_offered_and_one_git_keeps_says_why()
-> io::Result<()> {
    let f = fixture()?;
    f.merge();
    let own = f.repo(&["rev-parse", "topic"]);
    f.repo(&["config", "branch.topic.remote", "origin"]);
    f.repo(&["config", "branch.topic.merge", "refs/heads/topic"]);
    // No remote of that name, so nothing says what is there.
    assert_eq!(f.shown()?, None);
    f.repo(&["config", "remote.origin.url", "/nowhere"]);
    let fetch = "+refs/heads/*:refs/remotes/origin/*";
    f.repo(&["config", "remote.origin.fetch", fetch]);
    // Gone there, as after a merged pull request.
    assert_eq!(f.shown()?.unwrap().first, None);
    // Behind there: Git keeps it although main has its commits.
    f.repo(&["update-ref", "refs/remotes/origin/topic", "topic~"]);
    let shown = f.shown()?.unwrap();
    assert!(
        shown
            .first
            .as_ref()
            .unwrap()
            .contains("Push the branch first")
    );
    f.remove();
    let kept = f.delete(&shown).unwrap_err().to_string();
    assert!(kept.contains("origin/topic does not have") && f.there("topic"));

    // A local one it follows.
    f.repo(&["branch", "early", "main~"]);
    f.repo(&["branch", "-q", "--set-upstream-to=early", "topic"]);
    let first = f.look("topic", None)?.unwrap().first.unwrap();
    assert!(first.starts_with("early does not have"), "{first}");
    f.repo(&["branch", "--unset-upstream", "topic"]);

    // Without it there, the branch in the main checkout decides.
    f.repo(&["update-ref", "-d", "refs/remotes/origin/topic"]);
    f.repo(&["checkout", "-q", "-b", "older", "main~"]);
    let shown = f.look("topic", None)?.unwrap();
    assert!(shown.first.as_ref().unwrap().starts_with("older in "));
    assert!(f.delete(&shown).is_err() && f.there("topic"));
    f.repo(&["checkout", "-q", "main"]);
    f.delete(&f.look("topic", None)?.unwrap())?;
    assert!(!f.there("topic"));
    f.repo(&["merge-base", "--is-ancestor", &own, "main"]);
    Ok(())
}

#[test]
fn a_branch_that_moved_since_it_was_shown_stays() -> io::Result<()> {
    let f = fixture()?;
    f.merge();
    let shown = f.shown()?.unwrap();
    f.remove();
    let own = f.repo(&["commit-tree", "-p", "topic", "-m", "late", "topic^{tree}"]);
    f.repo(&["branch", "-f", "topic", &own]);
    let error = f.delete(&shown).unwrap_err().to_string();
    assert!(error.contains("changed since"), "{error}");
    assert_eq!(f.repo(&["rev-parse", "topic"]), own);

    // At the last moment, to a commit that Git finds merged too.
    f.repo(&["branch", "-f", "topic", &shown.head]);
    let shown = f.look("topic", None)?.unwrap();
    let repo = f.project.path.clone();
    let race = move || drop(git(&repo, &["branch", "-f", "topic", "main"]));
    BEFORE_DELETE.set(Some(Box::new(race)));
    let error = f.delete(&shown).unwrap_err().to_string();
    BEFORE_DELETE.set(None);
    assert!(error.contains("moved to another commit"), "{error}");
    assert_eq!(
        f.repo(&["rev-parse", "topic"]),
        f.repo(&["rev-parse", "main"])
    );
    Ok(())
}

#[test]
fn commits_that_only_its_log_has_are_counted_and_a_new_one_keeps_the_branch() -> io::Result<()> {
    let f = fixture()?;
    f.merge();
    let shown = f.shown()?.unwrap();
    assert_eq!(shown.logged, 0);
    git(&f.path, &["commit", "-q", "--allow-empty", "-m", "late"]);
    let late = git(&f.path, &["rev-parse", "HEAD"]);
    git(&f.path, &["reset", "-q", "--hard", "HEAD~"]);
    f.remove();
    let error = f.delete(&shown).unwrap_err().to_string();
    assert!(error.contains("changed since") && f.there("topic"));
    let now = f.look("topic", None)?.unwrap();
    assert_eq!((&now.head, now.logged), (&shown.head, 1));
    // Something else has it.
    f.repo(&["tag", "late", &late]);
    assert_eq!(f.look("topic", None)?, Some(shown.clone()));
    f.delete(&shown)?;
    // A branch without a log.
    f.repo(&["-c", "core.logAllRefUpdates=false", "branch", "quiet"]);
    assert_eq!(f.look("quiet", None)?.unwrap().logged, 0);
    Ok(())
}

#[test]
fn a_replaced_or_grafted_commit_does_not_make_a_branch_merged() -> io::Result<()> {
    let f = fixture()?;
    f.repo(&["commit", "-q", "--allow-empty", "-m", "next"]);
    f.repo(&["replace", "--graft", "main", "topic"]);
    f.repo(&["merge-base", "--is-ancestor", "topic", "main"]);
    assert_eq!(f.shown()?, None);
    f.repo(&["replace", "--delete", "main"]);
    let (main, topic) = (
        f.repo(&["rev-parse", "main"]),
        f.repo(&["rev-parse", "topic"]),
    );
    let info = f.project.path.join(".git/info");
    fs::create_dir_all(&info)?;
    fs::write(info.join("grafts"), format!("{main} {topic}\n"))?;
    f.repo(&["merge-base", "--is-ancestor", "topic", "main"]);
    assert_eq!(f.shown()?, None);
    Ok(())
}

#[cfg(unix)]
#[test]
fn no_hook_of_the_repository_runs() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture()?;
    f.merge();
    let shown = f.shown()?.unwrap();
    f.remove();
    let hooks = f.project.path.join(".git/hooks");
    fs::create_dir_all(&hooks)?;
    let hook = hooks.join("reference-transaction");
    fs::write(&hook, "#!/bin/sh\ntouch ran\n")?;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755))?;
    f.delete(&shown)?;
    assert!(!f.there("topic") && !f.project.path.join("ran").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_refusal_of_git_says_what_can_be_done() -> io::Result<()> {
    let f = fixture()?;
    f.merge();
    let shown = f.shown()?.unwrap();
    f.remove();
    // Another Git writes to it.
    fs::write(f.project.path.join(".git/refs/heads/topic.lock"), "")?;
    let error = f.delete(&shown).unwrap_err().to_string();
    assert!(error.contains("run git branch -d topic in "), "{error}");
    assert!(!error.contains("-D") && f.there("topic"));
    Ok(())
}
