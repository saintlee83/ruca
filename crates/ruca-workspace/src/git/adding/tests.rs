use super::*;
use crate::{Store, workspaces};
use std::{cell::RefCell, os::unix::fs::PermissionsExt, time::Instant};

fn run(path: &Path, args: &[&str]) -> String {
    let output = git(path)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git {args:?}: {said}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// A repository that `fill` puts files into, and the place its hooks write to.
struct Fixture {
    _root: tempfile::TempDir,
    store: Store,
    project: Project,
}

impl Fixture {
    fn new(fill: impl FnOnce(&Path)) -> Self {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        fs::create_dir(&repo).unwrap();
        run(&repo, &["init", "-q", "-b", "main"]);
        fill(&repo);
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "-qm", "initial"]);
        let store = Store::new(root.path().join("profile"));
        let project = store.add(&repo).unwrap();
        Self {
            _root: root,
            store,
            project,
        }
    }

    fn hook(&self, script: &str) {
        let hook = self.project.path.join(".git/hooks/post-checkout");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn at(&self, name: &str) -> PathBuf {
        self.project.path.with_file_name(name)
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.at(name)).unwrap()
    }
}

fn wait_for(path: &Path) {
    let limit = Instant::now() + Duration::from_secs(90);
    while !path.exists() {
        assert!(Instant::now() < limit, "{} never came", path.display());
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn folders(repo: &Path) {
    for file in [
        "top",
        "app/one",
        "app/deep/two",
        "docs/three",
        "lib/a b/four",
    ] {
        fs::create_dir_all(repo.join(file).parent().unwrap()).unwrap();
        fs::write(repo.join(file), file).unwrap();
    }
}

#[test]
fn a_sparse_worktree_never_has_the_other_folders_and_its_hook_sees_what_it_always_did() {
    let f = Fixture::new(folders);
    let repo = &f.project.path;
    let dirs = ["app/deep".to_owned(), "lib/a b".to_owned()];
    f.store.sparse_preset(repo, "some", Some(&dirs)).unwrap();
    f.hook("echo \"$* ${GIT_DIR-none}\" > ../said; pwd > ../where; find . -name .git -prune -o -type f -print | sort > ../files");
    let head = run(repo, &["rev-parse", "HEAD"]);
    let there = "./app/deep/two\n./app/one\n./lib/a b/four\n./top\n";
    let make = |name: &str, existing| {
        let at = f.at(name);
        let made = match existing {
            true => f
                .store
                .create_worktree_on_branch(&f.project, name, Some(&at), Some("some")),
            false => f
                .store
                .create_worktree_with(&f.project, name, Some(&at), None, Some("some")),
        };
        let path = made.unwrap().path;
        assert_eq!(
            f.read("said"),
            format!("{} {head} 1 none\n", "0".repeat(40))
        );
        assert_eq!(f.read("where").trim_end(), path.to_str().unwrap());
        assert_eq!(f.read("files"), there);
        assert_eq!(run(&path, &["status", "--porcelain"]), "");
        assert_eq!(run(&path, &["sparse-checkout", "list"]), dirs.join("\n"));
        assert_eq!(run(&path, &["symbolic-ref", "--short", "HEAD"]), name);
        path
    };
    make("fix", false);
    run(repo, &["branch", "old"]);
    make("old", true);
    // The main checkout has all its files, and what was set for it alone comes along.
    assert!(repo.join("docs/three").exists());
    assert_eq!(run(repo, &["status", "--porcelain"]), "");
    run(repo, &["config", "--worktree", "ruca.test", "kept"]);
    let path = make("next", false);
    assert_eq!(run(&path, &["config", "--worktree", "ruca.test"]), "kept");
    // The same out of a main checkout that is sparse itself.
    run(repo, &["sparse-checkout", "set", "--cone", "docs"]);
    make("other", false);
    assert!(repo.join("docs/three").exists() && !repo.join("app").exists());
}

#[test]
fn several_sparse_worktrees_made_at_once_all_get_their_own_folders() {
    let f = Fixture::new(folders);
    let repo = &f.project.path;
    let presets = [
        ("app", "app/deep/two"),
        ("docs", "docs/three"),
        ("lib", "lib/a b/four"),
    ];
    for (dir, _) in presets {
        let dirs = [dir.to_owned()];
        f.store.sparse_preset(repo, dir, Some(&dirs)).unwrap();
    }
    std::thread::scope(|scope| {
        for i in 0..9 {
            let (f, (preset, _)) = (&f, presets[i % 3]);
            scope.spawn(move || {
                let name = format!("at-once-{i}");
                let at = f.at(&name);
                f.store
                    .create_worktree_with(&f.project, &name, Some(&at), None, Some(preset))
                    .unwrap();
            });
        }
    });
    for i in 0..9 {
        let at = f.at(&format!("at-once-{i}"));
        for (n, (_, file)) in presets.into_iter().enumerate() {
            assert_eq!(at.join(file).exists(), n == i % 3, "{i} {file}");
        }
        assert_eq!(run(&at, &["status", "--porcelain"]), "");
    }
}

#[test]
fn several_workers_write_the_same_files_and_are_set_for_one_command() {
    let f = Fixture::new(|repo| {
        for i in 0..300 {
            fs::write(repo.join(format!("file{i}.txt")), format!("line {i}\n")).unwrap();
        }
        fs::write(repo.join("raised.up"), "text\n").unwrap();
        fs::write(repo.join("program"), "#!/bin/sh\n").unwrap();
        fs::set_permissions(repo.join("program"), fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("file1.txt", repo.join("link")).unwrap();
        fs::write(
            repo.join(".gitattributes"),
            "file7.txt eol=crlf\n*.up filter=up\n",
        )
        .unwrap();
        run(repo, &["config", "filter.up.smudge", "tr a-z A-Z"]);
        run(repo, &["config", "filter.up.clean", "tr A-Z a-z"]);
        run(repo, &["config", "filter.up.required", "true"]);
    });
    let repo = &f.project.path;
    f.hook("git config --get checkout.workers > ../workers");
    let made = f
        .store
        .create_worktree(&f.project, "fix", Some(&f.at("fix")));
    let path = made.unwrap().path;
    assert_eq!(f.read("workers"), "4\n");
    let text = |name: &str| fs::read_to_string(path.join(name)).unwrap();
    for i in (0..300).filter(|i| *i != 7) {
        assert_eq!(text(&format!("file{i}.txt")), format!("line {i}\n"));
    }
    assert_eq!(text("file7.txt"), "line 7\r\n");
    assert_eq!(text("raised.up"), "TEXT\n");
    assert_eq!(
        fs::read_link(path.join("link")).unwrap(),
        Path::new("file1.txt")
    );
    let mode = fs::metadata(path.join("program")).unwrap().permissions();
    assert_eq!(mode.mode() & 0o111, 0o111);
    assert_eq!(run(&path, &["status", "--porcelain"]), "");
    let set = git(repo)
        .args(["config", "--get", "checkout.workers"])
        .output()
        .unwrap();
    assert_eq!(
        set.status.code(),
        Some(1),
        "it is not left in a configuration"
    );
    // The user's own number stays.
    run(repo, &["config", "checkout.workers", "2"]);
    let made = f
        .store
        .create_worktree(&f.project, "own", Some(&f.at("own")));
    made.unwrap();
    assert_eq!(f.read("workers"), "2\n");
}

#[test]
fn a_stopped_checkout_leaves_no_files_and_no_branch_but_all_that_was_there() {
    let f = Fixture::new(|repo| {
        for i in 0..100 {
            fs::write(repo.join(format!("file{i}")), "text").unwrap();
        }
        fs::write(repo.join("slow"), "text").unwrap();
        fs::write(repo.join(".gitattributes"), "slow filter=slow\n").unwrap();
    });
    let repo = &f.project.path;
    let started = f.at("started");
    let smudge = format!("touch '{}'; sleep 600", started.display());
    run(repo, &["config", "filter.slow.smudge", &smudge]);
    run(repo, &["config", "filter.slow.required", "true"]);
    run(repo, &["branch", "old"]);
    fs::write(f.at("beside"), "mine").unwrap();
    let branches = || run(repo, &["for-each-ref", "refs/heads"]);
    let before = branches();
    for (name, existing, workers) in [("fix", false, "4"), ("old", true, "4"), ("fix", false, "1")]
    {
        run(repo, &["config", "checkout.workers", workers]);
        let _ = fs::remove_file(&started);
        let stop = AtomicBool::new(false);
        let error = std::thread::scope(|scope| {
            let making = scope.spawn(|| {
                let seen = RefCell::new(vec![]);
                let watch = Watch {
                    stop: &stop,
                    progress: &|now| seen.borrow_mut().push(now),
                    written: &|| panic!("the files are not written"),
                };
                let at = f.at(name);
                let made = f.store.create_worktree_watched(
                    &f.project,
                    name,
                    Some(&at),
                    None,
                    None,
                    existing,
                    &watch,
                );
                (made.unwrap_err(), seen.into_inner())
            });
            wait_for(&started);
            // One worker writes them in their order, and waits for the last one now.
            if workers == "1" {
                std::thread::sleep(Duration::from_millis(500));
            }
            stop.store(true, Ordering::Relaxed);
            let (error, seen) = making.join().unwrap();
            if workers == "1" {
                let last = seen.last().unwrap();
                assert!(
                    last.phase == "Updating files" && last.percent > 90,
                    "{seen:?}"
                );
            }
            error
        });
        assert_eq!(error.kind(), ErrorKind::Interrupted, "{error}");
        assert!(!f.at(name).exists());
        assert_eq!(branches(), before);
        assert_eq!(workspaces(&f.project).unwrap().len(), 1);
        assert_eq!(f.read("beside"), "mine");
    }
    // Nothing is in the way of the next try, and one that is stopped before it began never runs.
    run(repo, &["config", "filter.slow.smudge", "cat"]);
    let (stop, at) = (AtomicBool::new(true), f.at("fix"));
    let watch = Watch {
        stop: &stop,
        progress: &|_| (),
        written: &|| (),
    };
    let make = || {
        f.store
            .create_worktree_watched(&f.project, "fix", Some(&at), None, None, false, &watch)
    };
    assert_eq!(make().unwrap_err().kind(), ErrorKind::Interrupted);
    assert!(!at.exists());
    stop.store(false, Ordering::Relaxed);
    assert_eq!(make().unwrap().path, at);
}

#[test]
fn what_a_killed_git_left_is_taken_away_too() {
    let f = Fixture::new(folders);
    let made = f
        .store
        .create_worktree(&f.project, "fix", Some(&f.at("fix")));
    let path = made.unwrap().path;
    // As Git leaves it when it had no time to clean up.
    fs::remove_file(path.join(".git")).unwrap();
    let locked = f.project.path.join(".git/worktrees/fix/locked");
    fs::write(locked, "initializing").unwrap();
    discard(&f.project, &path);
    assert!(!path.exists());
    assert!(!run(&f.project.path, &["worktree", "list"]).contains("fix"));
}

#[test]
fn a_hook_is_not_stopped_and_what_it_says_is_kept_without_the_progress() {
    let f = Fixture::new(folders);
    f.hook("touch ../runs; while [ ! -e ../go ]; do sleep 0.05; done; echo 'no luck' >&2; exit $(cat ../go)");
    for (name, code) in [("fine", "0"), ("bad", "3")] {
        let (stop, written) = (AtomicBool::new(false), AtomicBool::new(false));
        for old in ["go", "runs"] {
            let _ = fs::remove_file(f.at(old));
        }
        let made = std::thread::scope(|scope| {
            let making = scope.spawn(|| {
                let watch = Watch {
                    stop: &stop,
                    progress: &|_| (),
                    written: &|| written.store(true, Ordering::Relaxed),
                };
                let at = f.at(name);
                f.store.create_worktree_watched(
                    &f.project,
                    name,
                    Some(&at),
                    None,
                    None,
                    false,
                    &watch,
                )
            });
            wait_for(&f.at("runs"));
            let limit = Instant::now() + Duration::from_secs(90);
            while !written.load(Ordering::Relaxed) {
                assert!(Instant::now() < limit);
                std::thread::sleep(Duration::from_millis(5));
            }
            stop.store(true, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(200));
            fs::write(f.at("go.new"), code).unwrap();
            fs::rename(f.at("go.new"), f.at("go")).unwrap();
            making.join().unwrap()
        });
        assert!(f.at(name).join("top").exists());
        match made {
            Ok(made) => assert_eq!((name, made.path), ("fine", f.at("fine"))),
            Err(error) => {
                let said = error.to_string();
                assert!(name == "bad" && said.contains("no luck"), "{said}");
                assert!(
                    said.contains("remains on disk") && !said.contains('%'),
                    "{said}"
                );
            }
        }
    }
}
