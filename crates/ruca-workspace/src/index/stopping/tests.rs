use super::*;
use crate::{
    git,
    index::{
        BranchAction, SequenceOperation, change_branch, change_branch_online, commit_staged,
        commit_staged_online, paused,
        remote::{Bring, Operation, push_destination, transfer_online},
    },
};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// As macOS looks at a new script for long before it runs.
const LONG: Duration = Duration::from_secs(120);

struct Repo {
    _dir: tempfile::TempDir,
    /// Beside the checkout, for what the hooks leave.
    beside: PathBuf,
    path: PathBuf,
}

/// Says something, tells that it is there, and does not end by itself, nor does its child.
const HANGS: &str = "echo looking at the files; BESIDE=\"$BESIDE\" sh -c 'echo $$ > \"$BESIDE/child.new\"; mv \"$BESIDE/child.new\" \"$BESIDE/child\"; exec sleep 600'";

impl Repo {
    fn new() -> Self {
        Self::of("files")
    }

    /// An older Git makes one of files all the same.
    fn of(references: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let beside = crate::canonical_path(dir.path()).unwrap();
        let path = beside.join("repo");
        fs::create_dir(&path).unwrap();
        let repo = Self {
            _dir: dir,
            beside,
            path,
        };
        let mut init = git::git(&repo.path);
        init.env("GIT_DEFAULT_REF_FORMAT", references);
        git::checked(init.args(["init", "-q", "-b", "main"]).output().unwrap()).unwrap();
        for (key, value) in [
            ("user.name", "Test"),
            ("user.email", "t@example.invalid"),
            ("commit.gpgSign", "false"),
            ("core.hooksPath", ".git/hooks"),
            ("core.autocrlf", "false"),
            ("gc.auto", "0"),
            ("maintenance.auto", "false"),
        ] {
            repo.git(&["config", key, value]);
        }
        fs::create_dir_all(repo.path.join(".git/hooks")).unwrap();
        repo.commit("base", "base\n");
        repo
    }

    fn git(&self, args: &[&str]) -> String {
        let out = git::git(&self.path).args(args).output().unwrap();
        let text = String::from_utf8_lossy(&git::checked(out).unwrap()).into_owned();
        text.trim_end().to_owned()
    }

    fn write(&self, file: &str, text: &str) {
        fs::write(self.path.join(file), text).unwrap();
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.path.join(file)).unwrap()
    }

    fn commit(&self, file: &str, text: &str) -> String {
        self.write(file, text);
        self.git(&["add", file]);
        self.git(&["commit", "-qm", file]);
        self.git(&["rev-parse", "HEAD"])
    }

    /// `side` with three commits is checked out, and `main` went on by one of its own, returned.
    fn apart(&self) -> String {
        self.git(&["switch", "-qc", "side"]);
        for file in ["one", "two", "three"] {
            self.commit(file, "side\n");
        }
        self.git(&["switch", "-q", "main"]);
        let theirs = self.commit("theirs", "main\n");
        self.git(&["switch", "-q", "side"]);
        theirs
    }

    fn script(&self, at: PathBuf, script: &str) -> PathBuf {
        let beside = self.beside.display();
        fs::write(&at, format!("#!/bin/sh\nBESIDE='{beside}'\n{script}\n")).unwrap();
        let run = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        fs::set_permissions(&at, run).unwrap();
        at
    }

    fn hook(&self, name: &str, script: &str) -> PathBuf {
        self.script(self.path.join(".git/hooks").join(name), script)
    }

    /// Commits are signed from now on, and the one after `good` of them hangs.
    fn signs(&self, good: usize) {
        let script = format!(
            "echo x >> \"$BESIDE/signed\"\nif [ $(wc -l < \"$BESIDE/signed\") -gt {good} ]; then {HANGS}; fi\ncat > /dev/null\necho '[GNUPG:] SIG_CREATED x' >&2\necho '-----BEGIN PGP SIGNATURE-----'\necho x\necho '-----END PGP SIGNATURE-----'"
        );
        let gpg = self.script(self.beside.join("gpg"), &script);
        self.git(&["config", "gpg.program", gpg.to_str().unwrap()]);
        self.git(&["config", "commit.gpgSign", "true"]);
    }

    fn child(&self) -> Option<i32> {
        fs::read_to_string(self.beside.join("child"))
            .ok()?
            .trim()
            .parse()
            .ok()
    }

    /// Runs `change`, and stops it once its hook hangs and what that said is there to be shown.
    fn stopped<T: std::fmt::Debug>(
        &self,
        change: impl FnOnce(&Online) -> std::io::Result<T>,
    ) -> (String, bool) {
        let online = Online::default();
        let error = std::thread::scope(|scope| {
            scope.spawn(|| {
                let deadline = Instant::now() + LONG;
                let said = || online.work().is_some_and(|work| !work.server);
                while (self.child().is_none() || !said()) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(10));
                }
                online.stop();
            });
            change(&online).unwrap_err()
        });
        assert_eq!(error.kind(), std::io::ErrorKind::Interrupted, "{error}");
        assert!(online.work().is_none());
        let child = self.child().expect("the hook hung");
        let deadline = Instant::now() + LONG;
        while alive(child) {
            assert!(Instant::now() < deadline, "the hook's child still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
        fs::remove_file(self.beside.join("child")).unwrap();
        (error.to_string(), made(&error))
    }

    fn subjects(&self) -> String {
        self.git(&["log", "--format=%s"]).replace('\n', " ")
    }
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the process is there.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[test]
fn a_commit_whose_hook_hangs_is_stopped_with_all_it_started_and_nothing_else() {
    let repo = Repo::new();
    // Of the same name, and not of this command.
    let mut other = Command::new("sleep").arg("600").spawn().unwrap();
    repo.write("file", "staged\n");
    repo.git(&["add", "file"]);
    let hook = repo.hook("pre-commit", HANGS);
    let online = Online::default();
    // What it says is there while it runs.
    let error = std::thread::scope(|scope| {
        scope.spawn(|| {
            let deadline = Instant::now() + LONG;
            let says = || {
                let work = online.work();
                work.is_some_and(|work| work.stops() && &*work.said == "looking at the files")
            };
            while (repo.child().is_none() || !says()) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(says());
            online.stop();
        });
        commit_staged_online(&repo.path, "try it", Some(&online)).unwrap_err()
    });
    assert_eq!(error.to_string(), "Stopped. Nothing was committed.");
    assert!(!made(&error));
    assert!(!alive(repo.child().unwrap()));
    assert!(other.try_wait().unwrap().is_none());
    other.kill().unwrap();
    other.wait().unwrap();
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "file");
    assert!(!repo.path.join(".git/index.lock").exists());
    fs::remove_file(hook).unwrap();
    commit_staged_online(&repo.path, "try it", Some(&Online::default())).unwrap();
    assert_eq!(repo.subjects(), "try it base");
}

#[test]
fn a_commit_that_was_made_before_the_stop_is_told_as_made() {
    let repo = Repo::new();
    repo.write("file", "staged\n");
    repo.git(&["add", "file"]);
    repo.hook("post-commit", HANGS);
    let (said, made) =
        repo.stopped(|online| commit_staged_online(&repo.path, "done\n\nmore", Some(online)));
    assert!(made);
    let id = repo.git(&["rev-parse", "--short", "HEAD"]);
    assert_eq!(
        said,
        format!("The commit was made before the stop: {id} done.")
    );
}

/// Has the hook of a commit leave a lock, and start a Git that waits for a program that does not
/// listen to any signal.
fn locked(repo: &Repo) -> PathBuf {
    repo.write("file", "staged\n");
    repo.git(&["add", "file"]);
    repo.script(
        repo.beside.join("deaf"),
        &format!("trap '' INT TERM\n{HANGS}"),
    );
    repo.hook(
        "pre-commit",
        ": > .git/index.lock\ngit -c \"alias.waits=!$BESIDE/deaf\" waits",
    )
}

#[test]
fn what_does_not_listen_is_killed_and_its_lock_goes() {
    let repo = Repo::new();
    let hook = locked(&repo);
    let commit = |online: &Online| commit_staged_online(&repo.path, "try", Some(online));
    let (said, _) = repo.stopped(|online| {
        let done = commit(online);
        assert!(online.git_killed());
        done
    });
    assert_eq!(said, "Stopped. Nothing was committed.");
    assert!(!repo.path.join(".git/index.lock").exists());
    fs::remove_file(hook).unwrap();
    commit_staged(&repo.path, "try").unwrap();
}

#[test]
fn a_lock_that_another_git_can_hold_stays_and_is_named() {
    for killed in [true, false] {
        let repo = Repo::new();
        // An alias stands in for a Git that works here for long.
        let mut other = killed.then(|| {
            locked(&repo);
            git::git(&repo.path)
                .args(["-c", "alias.works=!read end", "works"])
                .stdin(Stdio::piped())
                .spawn()
                .unwrap()
        });
        if !killed {
            // One in a container cannot be seen, but none of this command was killed.
            repo.write("file", "staged\n");
            repo.git(&["add", "file"]);
            repo.hook("pre-commit", &format!(": > .git/index.lock\n{HANGS}"));
        }
        let commit = |online: &Online| commit_staged_online(&repo.path, "try", Some(online));
        let (said, _) = repo.stopped(commit);
        let lock = repo.path.join(".git/index.lock");
        assert!(lock.exists(), "{killed}");
        if let Some(other) = &mut other {
            assert!(other.try_wait().unwrap().is_none());
            drop(other.stdin.take());
            other.wait().unwrap();
        }
        let named = format!("Git's lock file {} is in the way.", lock.display());
        assert!(said.contains(&named), "{said}");
    }
}

#[test]
fn a_hook_brings_back_what_it_put_aside_as_after_ctrl_c() {
    let repo = Repo::new();
    repo.write("base", "staged\n");
    repo.git(&["add", "base"]);
    repo.write("base", "not staged\n");
    // As the pre-commit tool does. Other signals just end it.
    repo.hook(
        "pre-commit",
        &format!(
            "mv base \"$BESIDE/aside\"\ntrap 'mv \"$BESIDE/aside\" base; exit 1' INT\n{HANGS}"
        ),
    );
    repo.stopped(|online| commit_staged_online(&repo.path, "try", Some(online)));
    assert_eq!(repo.read("base"), "not staged\n");
}

#[test]
fn a_merge_that_git_had_not_noted_yet_is_taken_back_with_the_changes_it_set_aside() {
    for (references, staged) in [("files", false), ("files", true), ("reftable", false)] {
        taken_back(&Repo::of(references), staged);
    }
}

fn taken_back(repo: &Repo, staged: bool) {
    let theirs = repo.apart();
    repo.git(&["config", "merge.autostash", "true"]);
    repo.write("base", "mine\n");
    if staged {
        repo.git(&["add", "base"]);
    }
    let hook = repo.hook("pre-merge-commit", HANGS);
    let merge = |online: &Online| {
        change_branch_online(
            &repo.path,
            BranchAction::Merge { commit: &theirs },
            Some(online),
        )
    };
    let (said, _) = repo.stopped(merge);
    assert!(
        said.starts_with("Stopped. Nothing was merged."),
        "{staged}: {said}"
    );
    assert!(
        said.ends_with(" Your uncommitted changes, which it had set aside, are back."),
        "{said}"
    );
    assert_eq!(repo.read("base"), "mine\n");
    // Git itself brings it back like that.
    assert_eq!(repo.git(&["status", "--porcelain"]), " M base");
    assert_eq!(repo.git(&["stash", "list"]), "");

    // After the merge only the hook is left out.
    fs::remove_file(hook).unwrap();
    repo.hook("post-merge", HANGS);
    let (said, _) = repo.stopped(merge);
    assert!(
        said.starts_with("The merge was finished before the stop. side is at "),
        "{said}"
    );
    assert!(
        said.ends_with("Your uncommitted changes, which it had set aside, are back."),
        "{said}"
    );
    assert_eq!(repo.read("base"), "mine\n");
    assert_eq!(paused::read(&repo.path).unwrap(), None);
    assert_eq!(repo.git(&["rev-parse", "HEAD^2"]), theirs);
}

#[test]
fn a_merge_that_waits_for_its_signature_stays_open_and_can_go_on() {
    let repo = Repo::new();
    let theirs = repo.apart();
    repo.signs(0);
    let (said, _) = repo.stopped(|online| {
        change_branch_online(
            &repo.path,
            BranchAction::Merge { commit: &theirs },
            Some(online),
        )
    });
    assert_eq!(
        said,
        "Stopped. The merge is still open. Continue or abort it."
    );
    repo.git(&["config", "commit.gpgSign", "false"]);
    change_branch(&repo.path, BranchAction::Continue(SequenceOperation::Merge)).unwrap();
    assert_eq!(repo.git(&["rev-parse", "HEAD^2"]), theirs);
}

#[test]
fn a_rebase_that_was_stopped_in_a_step_goes_on_with_that_step() {
    // It hangs as the second commit is signed, or before anything of it is applied.
    for signing in [true, false] {
        let repo = Repo::new();
        let theirs = repo.apart();
        if signing {
            repo.signs(1);
        } else {
            repo.git(&["switch", "-q", "main"]);
            repo.commit("two", "main\n");
            repo.git(&["switch", "-q", "side"]);
            repo.write(".git/info/attributes", "two merge=slow\n");
            let slow = repo.script(repo.beside.join("slow"), HANGS);
            repo.git(&["config", "merge.slow.driver", slow.to_str().unwrap()]);
        }
        let base = repo.git(&["rev-parse", "main"]);
        let (said, _) = repo.stopped(|online| {
            change_branch_online(
                &repo.path,
                BranchAction::Rebase { base: &base },
                Some(online),
            )
        });
        assert_eq!(
            said,
            "Stopped. The rebase is still open at step 2 of 3. Retry the step, or abort it."
        );
        if signing {
            // The rebase noted that it signs.
            repo.signs(100);
        } else {
            repo.git(&["config", "merge.slow.driver", "true"]);
            repo.write(".git/info/attributes", "two merge=union\n");
        }
        change_branch(
            &repo.path,
            BranchAction::Continue(SequenceOperation::Rebase),
        )
        .unwrap();
        let between = if signing { "" } else { "two " };
        assert_eq!(
            repo.subjects(),
            format!("three two one {between}theirs base")
        );
        assert_eq!(repo.git(&["merge-base", "HEAD", "main"]), base);
        assert!(signing || theirs != base);
    }
}

#[test]
fn a_rebase_stopped_before_its_first_or_after_its_last_step_is_not_left_open() {
    for (hook, said) in [
        ("pre-rebase", "Stopped. Nothing was rebased."),
        (
            "post-rewrite",
            "The rebase was finished before the stop. side is at ",
        ),
    ] {
        let repo = Repo::new();
        let theirs = repo.apart();
        repo.git(&["config", "rebase.autostash", "true"]);
        repo.git(&["config", "rebase.updateRefs", "true"]);
        repo.git(&["branch", "below", "side~1"]);
        repo.write("base", "mine\n");
        repo.hook(hook, HANGS);
        let (told, _) = repo.stopped(|online| {
            change_branch_online(
                &repo.path,
                BranchAction::Rebase { base: &theirs },
                Some(online),
            )
        });
        assert!(told.starts_with(said), "{told}");
        assert!(
            told.ends_with("which it had set aside, are back."),
            "{told}"
        );
        assert_eq!(paused::read(&repo.path).unwrap(), None);
        assert_eq!(repo.git(&["branch", "--show-current"]), "side");
        assert_eq!(repo.read("base"), "mine\n");
        let rebased = repo.subjects() == "three two one theirs base";
        assert_eq!(rebased, hook == "post-rewrite");
        // Also the branch that it takes along.
        assert_eq!(
            repo.git(&["rev-parse", "below"]),
            repo.git(&["rev-parse", "side~1"])
        );
    }
}

#[test]
fn a_rebase_that_git_noted_only_in_part_is_left_or_can_be_aborted() {
    // Detached, before anything. By patches, as it left the branch, and at its second patch.
    for (hook, patches) in [
        ("pre-rebase", false),
        ("pre-rebase", true),
        ("post-checkout", true),
        ("applypatch-msg", true),
    ] {
        let repo = Repo::new();
        let theirs = repo.apart();
        repo.git(&["config", "rebase.autostash", "true"]);
        if patches {
            repo.git(&["config", "rebase.backend", "apply"]);
        } else {
            repo.git(&["switch", "-q", "--detach"]);
        }
        repo.write("base", "mine\n");
        let begun = hook == "applypatch-msg";
        let second = "if [ ! -e \"$BESIDE/one\" ]; then : > \"$BESIDE/one\"; exit 0; fi\n";
        repo.hook(hook, &format!("{}{HANGS}", if begun { second } else { "" }));
        let (said, _) = repo.stopped(|online| {
            change_branch_online(
                &repo.path,
                BranchAction::Rebase { base: &theirs },
                Some(online),
            )
        });
        if begun {
            assert_eq!(
                said,
                "Stopped. The rebase is still open at step 2 of 3. Abort it, as a skip can leave the commit out that it was at."
            );
            let abort = BranchAction::Abort(SequenceOperation::Rebase);
            change_branch(&repo.path, abort).unwrap();
        } else {
            assert_eq!(
                said,
                "Stopped. Nothing was rebased. Your uncommitted changes, which it had set aside, are back.",
                "{hook}"
            );
        }
        assert_eq!(paused::read(&repo.path).unwrap(), None);
        let on = if patches { "side" } else { "" };
        assert_eq!(repo.git(&["branch", "--show-current"]), on, "{hook}");
        assert_eq!(repo.subjects(), "three two one base");
        assert_eq!(repo.read("base"), "mine\n");
        assert_eq!(repo.git(&["stash", "list"]), "");
    }
}

#[test]
fn a_rebase_that_cannot_go_back_to_its_branch_says_so() {
    let repo = Repo::new();
    let theirs = repo.apart();
    let side = repo.git(&["rev-parse", "side"]);
    repo.git(&["config", "rebase.backend", "apply"]);
    // An edit made meanwhile to a file that the branch does not have.
    repo.hook("post-checkout", &format!("echo edited > theirs\n{HANGS}"));
    let (said, _) = repo.stopped(|online| {
        let rebase = BranchAction::Rebase { base: &theirs };
        change_branch_online(&repo.path, rebase, Some(online))
    });
    let id = repo.git(&["rev-parse", "--short", "HEAD"]);
    let told = format!(
        "Stopped. Nothing was rebased. side has all its commits, but is not checked out any more: HEAD is at {id} theirs. Switch to side."
    );
    assert!(said.starts_with(&told), "{said}");
    assert_eq!(repo.git(&["rev-parse", "side"]), side);
    assert_eq!(repo.read("theirs"), "edited\n");
}

#[test]
fn a_stopped_cherry_pick_stays_open_and_a_stopped_revert_is_taken_back() {
    let repo = Repo::new();
    let theirs = repo.apart();
    repo.signs(0);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let (said, _) = repo.stopped(|online| {
        change_branch_online(
            &repo.path,
            BranchAction::Revert { commit: &head },
            Some(online),
        )
    });
    assert_eq!(said, "Stopped. Nothing was reverted.");
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
    let (said, _) = repo.stopped(|online| {
        change_branch_online(
            &repo.path,
            BranchAction::CherryPick { commit: &theirs },
            Some(online),
        )
    });
    assert_eq!(
        said,
        "Stopped. The cherry-pick is still open. Retry the step, or abort it."
    );
    repo.git(&["config", "commit.gpgSign", "false"]);
    let go_on = BranchAction::Continue(SequenceOperation::CherryPick);
    change_branch(&repo.path, go_on).unwrap();
    assert_eq!(repo.subjects(), "theirs three two one base");
}

#[test]
fn a_switch_whose_hook_hangs_says_what_is_checked_out() {
    let repo = Repo::new();
    repo.apart();
    repo.hook("post-checkout", HANGS);
    let (said, _) = repo.stopped(|online| {
        change_branch_online(
            &repo.path,
            BranchAction::Switch { name: "main" },
            Some(online),
        )
    });
    assert_eq!(said, "main was checked out before the stop.");
}

#[test]
fn what_a_pull_brings_in_can_be_stopped_and_a_closing_window_lets_it_end() {
    let repo = Repo::new();
    repo.git(&["init", "-q", "--bare", "../origin.git"]);
    repo.git(&["remote", "add", "origin", "../origin.git"]);
    repo.git(&["push", "-q", "-u", "origin", "main"]);
    let theirs = repo.commit("theirs", "x\n");
    repo.git(&["push", "-q"]);
    repo.git(&["reset", "-q", "--hard", "HEAD~1"]);
    repo.commit("ours", "x\n");
    let hook = repo.hook("pre-merge-commit", HANGS);
    let pull = |online: &Online| {
        let merge = Operation::Update(Bring::Merge);
        transfer_online(&repo.path, merge, None, None, Some(online)).map(|_| ())
    };
    let (said, _) = repo.stopped(pull);
    assert_eq!(said, "Stopped. Nothing was merged.");
    assert_eq!(repo.subjects(), "ours base");

    // Closing ends only the wait for a server.
    let slow = "echo x > \"$BESIDE/child\"; while [ -e \"$BESIDE/child\" ]; do sleep 0.1; done";
    fs::write(
        &hook,
        format!("#!/bin/sh\nBESIDE='{}'\n{slow}\n", repo.beside.display()),
    )
    .unwrap();
    let online = Online::default();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let deadline = Instant::now() + LONG;
            while !repo.beside.join("child").exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            online.leave();
            std::thread::sleep(Duration::from_millis(200));
            fs::remove_file(repo.beside.join("child")).unwrap();
        });
        pull(&online).unwrap();
    });
    assert_eq!(repo.git(&["rev-parse", "HEAD^2"]), theirs);
    assert!(pull(&online).is_err());
}

#[test]
fn only_a_push_to_another_place_than_the_usual_one_has_to_be_asked_about() {
    let repo = Repo::new();
    let to = |usual: bool, place: &str| {
        let to = push_destination(&repo.path).unwrap();
        assert_eq!(
            (!to.elsewhere, &*format!("{}/{}", to.remote, to.target)),
            (usual, place)
        );
    };
    let track = |branch: &str, remote: &str, merge: &str| {
        repo.git(&["config", &format!("branch.{branch}.remote"), remote]);
        repo.git(&[
            "config",
            &format!("branch.{branch}.merge"),
            &format!("refs/heads/{merge}"),
        ]);
    };
    // The one remote there is, whatever its name.
    repo.git(&["remote", "add", "upstream", "../upstream.git"]);
    track("main", "upstream", "main");
    to(true, "upstream/main");
    repo.git(&["remote", "add", "origin", "../origin.git"]);
    // The branch of a fork that follows the original project.
    to(false, "upstream/main");
    repo.git(&["config", "remote.pushDefault", "origin"]);
    to(true, "origin/main");
    repo.git(&["config", "remote.pushDefault", "upstream"]);
    to(true, "upstream/main");
    repo.git(&["config", "--unset", "remote.pushDefault"]);
    track("main", "origin", "main");
    to(true, "origin/main");

    repo.git(&["switch", "-qc", "topic"]);
    to(true, "origin/topic");
    track("topic", "origin", "main");
    to(true, "origin/topic");
    track("topic", "upstream", "main");
    to(false, "upstream/main");
    track("topic", "upstream", "topic");
    to(false, "upstream/topic");
    // Published to a remote of someone the user works with.
    repo.git(&["remote", "add", "ada", "../ada.git"]);
    track("topic", "ada", "topic");
    to(true, "ada/topic");
    track("topic", "ada", "fix");
    to(false, "ada/fix");
    repo.git(&["switch", "-q", "main"]);
    track("main", "ada", "main");
    to(false, "ada/main");
}
