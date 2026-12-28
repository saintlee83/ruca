use super::*;
use force::ForcePlan;

fn git(path: &Path, args: &[&str]) -> io::Result<String> {
    let output = Command::new("git")
        .current_dir(path)
        .args(["-c", "user.name=Test", "-c", "core.autocrlf=false"])
        .args(["-c", "user.email=test@example.invalid"])
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .output()?;
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

struct Fixture {
    dir: tempfile::TempDir,
    store: Store,
    project: Project,
    path: PathBuf,
}

/// A linked worktree with the submodule `mods/lib`, which has one of its own, `deep`.
fn fixture() -> io::Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let make = |name: &str| -> io::Result<PathBuf> {
        let path = dir.path().join(name);
        fs::create_dir(&path)?;
        git(&path, &["init", "-q", "-b", "main"])?;
        // Git for Windows sets it for all, and writes other line ends than these.
        git(&path, &["config", "core.autocrlf", "false"])?;
        fs::write(path.join("code"), "one")?;
        fs::write(path.join("other"), "one")?;
        fs::write(path.join(".gitignore"), "built\n")?;
        git(&path, &["add", "."])?;
        git(&path, &["commit", "-qm", "initial"])?;
        Ok(path)
    };
    make("deep")?;
    let lib = make("lib")?;
    git(&lib, &["submodule", "--quiet", "add", "../deep", "deep"])?;
    git(&lib, &["commit", "-qm", "deep"])?;
    let repo = make("repo")?;
    git(
        &repo,
        &["submodule", "--quiet", "add", "../lib", "mods/lib"],
    )?;
    git(&repo, &["commit", "-qm", "lib"])?;
    let store = Store::new(dir.path().join("profile"));
    let project = store.add(&repo)?;
    let path = store
        .create_worktree(&project, "topic", Some(&dir.path().join("topic")))?
        .path;
    let update = ["submodule", "--quiet", "update", "--init", "--recursive"];
    git(&path, &update)?;
    Ok(Fixture {
        dir,
        store,
        project,
        path,
    })
}

impl Fixture {
    fn lib(&self) -> PathBuf {
        self.path.join("mods/lib")
    }
    fn data(&self) -> io::Result<PathBuf> {
        Ok(force::admin(&self.path)?.join("modules/mods/lib"))
    }
    fn plan(&self) -> io::Result<Removal> {
        self.store.preview_removal(&self.project, &self.path)
    }
    fn show(&self) -> io::Result<ForcePlan> {
        self.store.preview_force_removal(&self.project, &self.path)
    }
    fn force(&self, shown: &ForcePlan) -> io::Result<Option<String>> {
        self.store
            .force_remove_worktree(&self.project, shown, || Ok(()))
    }
    fn remove(&self) -> io::Result<Removal> {
        let head = git(&self.path, &["rev-parse", "HEAD"])?;
        self.store
            .remove_linked_worktree(&self.project, &self.path, &head, 0)
    }
    fn refused(&self) -> String {
        let error = self.remove().err().expect("a refusal").to_string();
        assert!(self.path.join("code").is_file());
        error
    }
    fn gone(&self) -> io::Result<()> {
        assert!(!self.path.exists());
        assert!(!self.project.path.join(".git/worktrees/topic").exists());
        let rows = workspaces(&self.project)?;
        assert!(rows.iter().all(|w| w.path != self.path));
        // What it was cloned from, and its branch.
        for name in ["lib", "deep"] {
            git(&self.dir.path().join(name), &["fsck", "--strict"])?;
        }
        git(&self.project.path, &["rev-parse", "--verify", "topic"])?;
        Ok(())
    }
}

fn names(all: &[Submodule]) -> Vec<&str> {
    all.iter().map(|module| &*module.name).collect()
}

/// The lines that name what is lost with submodules.
fn losses(plan: &ForcePlan) -> String {
    let lines = plan.submodules.iter().flat_map(Submodule::losses);
    lines.collect::<Vec<_>>().join("\n")
}

fn commit(path: &Path, message: &str) -> io::Result<()> {
    git(path, &["commit", "-q", "--allow-empty", "-m", message]).map(drop)
}

#[test]
fn a_workspace_goes_with_submodules_that_lose_nothing() -> io::Result<()> {
    let f = fixture()?;
    let plan = f.plan()?;
    assert_eq!(names(&plan.submodules), ["mods/lib", "mods/lib/deep"]);
    assert!(plan.submodules.iter().all(|m| m.checked_out && !m.loses()));
    assert!(plan.removable && !plan.dirty_or_ignored && plan.submodules_unread.is_none());
    f.remove()?;
    f.gone()
}

type Change = fn(&Fixture) -> io::Result<()>;

#[test]
fn work_in_a_submodule_is_named_and_only_a_forced_deletion_takes_it() -> io::Result<()> {
    let cases: [(&str, Change); 24] = [
        ("mods/lib: 1 changed file: code", |f| {
            fs::write(f.lib().join("code"), "two")
        }),
        ("mods/lib: 1 staged file: code", |f| {
            fs::write(f.lib().join("code"), "two")?;
            git(&f.lib(), &["add", "code"]).map(drop)
        }),
        ("mods/lib: 1 untracked file: new/file", |f| {
            // Not hidden by what its own configuration says.
            git(&f.lib(), &["config", "status.showUntrackedFiles", "no"])?;
            let ignore = ["config", "submodule.mods/lib.ignore", "all"];
            git(&f.path, &ignore)?;
            fs::create_dir(f.lib().join("new"))?;
            fs::write(f.lib().join("new/file"), "x")
        }),
        ("mods/lib: 1 ignored file: built", |f| {
            fs::write(f.lib().join("built"), "x")
        }),
        ("mods/lib: 1 file Git was told not to check", |f| {
            git(&f.lib(), &["update-index", "--assume-unchanged", "other"])?;
            fs::write(f.lib().join("other"), "two")
        }),
        ("mods/lib/deep: 1 changed file: code", |f| {
            fs::write(f.lib().join("deep/code"), "two")
        }),
        ("mods/lib: 1 commit is on none of its remotes", |f| {
            git(&f.lib(), &["checkout", "-q", "-b", "mine"])?;
            commit(&f.lib(), "on a branch")?;
            git(&f.lib(), &["checkout", "-q", "--detach", "origin/main"]).map(drop)
        }),
        ("a tag only", |f| {
            commit(&f.lib(), "a tag only")?;
            git(&f.lib(), &["tag", "mine"])?;
            git(&f.lib(), &["checkout", "-q", "origin/main"])?;
            fs::remove_file(f.data()?.join("logs/HEAD"))
        }),
        ("its log only", |f| {
            commit(&f.lib(), "its log only")?;
            git(&f.lib(), &["checkout", "-q", "origin/main"]).map(drop)
        }),
        ("mods/lib: 4 commits are on none of its remotes", |f| {
            for text in ["two", "three"] {
                fs::write(f.lib().join("code"), text)?;
                git(&f.lib(), &["add", "code"])?;
                git(&f.lib(), &["stash", "push", "-q"])?;
            }
            Ok(())
        }),
        ("mods/lib/deep: 1 commit is on none", |f| {
            commit(&f.lib().join("deep"), "nested")?;
            git(&f.lib().join("deep"), &["checkout", "-q", "origin/main"]).map(drop)
        }),
        ("mods/lib: An unfinished merge", |f| {
            fs::write(f.data()?.join("MERGE_HEAD"), "")
        }),
        ("mods/lib/deep: An unfinished rebase", |f| {
            fs::create_dir(f.data()?.join("modules/deep/rebase-merge"))
        }),
        // Not checked out any more: only Git's data of it is left.
        ("mods/lib: 1 commit is on none", |f| {
            commit(&f.lib(), "left behind")?;
            git(&f.path, &["submodule", "--quiet", "deinit", "-f", "--all"]).map(drop)
        }),
        ("mods/lib: 1 staged file: code", |f| {
            fs::write(f.lib().join("code"), "two")?;
            git(&f.lib(), &["add", "code"])?;
            fs::remove_dir_all(f.lib())?;
            fs::create_dir(f.lib())
        }),
        // Nor is it when its folder has only files.
        ("mods/lib: 2 untracked files: a, b/c", |f| {
            fs::remove_dir_all(f.lib())?;
            fs::remove_dir_all(force::admin(&f.path)?.join("modules"))?;
            fs::create_dir_all(f.lib().join("b"))?;
            fs::write(f.lib().join("a"), "x")?;
            fs::write(f.lib().join("b/c"), "x")
        }),
        // Its own folder has Git's data.
        ("clone: 1 commit is on none", |f| {
            git(&f.path, &["clone", "-q", "../lib", "clone"])?;
            git(&f.path, &["add", "clone"])?;
            commit(&f.path, "clone")?;
            git(&f.path.join("clone"), &["checkout", "-q", "--detach"])?;
            commit(&f.path.join("clone"), "embedded")?;
            git(&f.path.join("clone"), &["checkout", "-q", "main"]).map(drop)
        }),
        // No branch, no commit, but one that was made.
        ("mods/lib: 1 commit is on none", |f| {
            commit(&f.lib(), "left for an empty branch")?;
            git(&f.lib(), &["checkout", "-q", "--orphan", "empty"]).map(drop)
        }),
        ("mods/lib: An unfinished cherry-pick or revert", |f| {
            fs::create_dir(f.data()?.join("sequencer"))
        }),
        // A name like that of a remote branch, but there is no such remote.
        ("a made up name", |f| {
            commit(&f.lib(), "a made up name")?;
            let name = ["update-ref", "refs/remotes/other/main", "HEAD"];
            git(&f.lib(), &name)?;
            git(&f.lib(), &["checkout", "-q", "origin/main"]).map(drop)
        }),
        // Pushed to a folder that is gone.
        ("a lost copy", |f| {
            git(f.dir.path(), &["init", "-q", "--bare", "copy"])?;
            pushed(f, "../../../copy", "a lost copy")?;
            fs::remove_dir_all(f.dir.path().join("copy"))
        }),
        // Each of the two is a remote of the other, and both go.
        ("in both", |f| {
            git(&f.path, &["clone", "-q", "../lib", "twin"])?;
            git(&f.path, &["add", "twin"])?;
            commit(&f.path, "twin")?;
            let twin = f.path.join("twin");
            git(&twin, &["remote", "add", "lib", "../mods/lib"])?;
            commit(&f.lib(), "in both")?;
            git(&f.lib(), &["branch", "work"])?;
            git(&f.lib(), &["checkout", "-q", "origin/main"])?;
            git(&twin, &["fetch", "-q", "lib"])?;
            git(&twin, &["branch", "work", "lib/work"])?;
            git(&f.lib(), &["remote", "add", "twin", "../../twin"])?;
            git(&f.lib(), &["fetch", "-q", "twin"]).map(drop)
        }),
        // Older versions of Git put it there for a submodule with this name.
        ("mods/lib/extra: 2 commits are on none", |f| {
            let extra = f.data()?.join("extra");
            let extra = extra.to_str().unwrap();
            git(&f.path, &["clone", "-q", "--bare", "../lib", extra]).map(drop)
        }),
        ("mods/lib: 1 untracked file: tests/a.git/objects/new", |f| {
            example(f)?;
            fs::write(f.lib().join("tests/a.git/objects/new"), "x")
        }),
    ];
    for (at, (says, change)) in cases.into_iter().enumerate() {
        let f = fixture()?;
        change(&f)?;
        let plan = f.plan()?;
        assert!(!plan.removable, "{at} {says}");
        assert_eq!(plan.submodules_unread, None, "{at} {says}");
        let refused = f.refused();
        // One at another commit is a change of the workspace itself, as before.
        assert!(
            plan.dirty_or_ignored || refused.contains(says),
            "{at} {says}: {refused}"
        );
        let shown = f.show()?;
        let lost = losses(&shown);
        assert!(lost.contains(says), "{at} {says}: {lost}");
        f.force(&shown)?;
        f.gone()?;
    }
    Ok(())
}

/// Commits in `mods/lib`, and pushes that only to a new remote at `url`.
fn pushed(f: &Fixture, url: &str, message: &str) -> io::Result<()> {
    commit(&f.lib(), message)?;
    git(&f.lib(), &["remote", "add", "copy", url])?;
    git(&f.lib(), &["push", "-q", "copy", "HEAD:refs/heads/main"])?;
    git(&f.lib(), &["checkout", "-q", "origin/main"]).map(drop)
}

/// `mods/lib` gets files that look like a repository, as the tests of libgit2 have them.
fn example(f: &Fixture) -> io::Result<()> {
    let lib = f.dir.path().join("lib");
    for name in ["HEAD", "objects/a", "refs/a"] {
        let file = lib.join("tests/a.git").join(name);
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(file, "x")?;
    }
    git(&lib, &["add", "."])?;
    commit(&lib, "tests")?;
    git(&f.lib(), &["fetch", "-q"])?;
    git(&f.lib(), &["checkout", "-q", "origin/main"])?;
    git(&f.path, &["add", "mods/lib"])?;
    commit(&f.path, "newer")
}

#[test]
fn a_copy_that_stays_and_files_that_look_like_a_repository_hold_nothing_back() -> io::Result<()> {
    let f = fixture()?;
    git(f.dir.path(), &["init", "-q", "--bare", "copy"])?;
    pushed(&f, "../../../copy", "mine")?;
    example(&f)?;
    let plan = f.plan()?;
    assert!(plan.removable, "{:?}", plan.submodules);
    f.remove()?;
    f.gone()?;
    git(&f.dir.path().join("copy"), &["log", "-1", "main"]).map(drop)
}

#[cfg(unix)]
#[test]
fn odd_names_are_found_again() -> io::Result<()> {
    let f = fixture()?;
    let (name, at) = ("-odd \"n\" ", "p \"q\" \n한 ");
    let add = ["submodule", "--quiet", "add", "--name", name, "../lib", at];
    git(&f.path, &add)?;
    commit(&f.path, "odd")?;
    commit(&f.path.join(at), "in an odd place")?;
    git(&f.path.join(at), &["checkout", "-q", "origin/main"])?;
    let shown = f.show()?;
    assert_eq!(names(&shown.submodules), ["mods/lib", "mods/lib/deep", at]);
    assert!(losses(&shown).contains("in an odd place"));
    assert!(f.refused().contains("in an odd place"));
    f.force(&shown)?;
    f.gone()
}

#[test]
fn build_output_in_a_submodule_is_told_apart() -> io::Result<()> {
    let f = fixture()?;
    let exclude = f.data()?.join("info/exclude");
    fs::create_dir_all(exclude.parent().unwrap())?;
    fs::write(exclude, "__pycache__\n")?;
    fs::create_dir(f.lib().join("__pycache__"))?;
    fs::write(f.lib().join("__pycache__/a.pyc"), "x")?;
    let refused = f.refused();
    assert!(
        refused.contains("Build output: mods/lib/__pycache__/"),
        "{refused}"
    );
    let shown = f.show()?;
    assert_eq!(losses(&shown), "");
    let made: Vec<_> = shown.submodules.iter().flat_map(Submodule::made).collect();
    assert_eq!(made, ["mods/lib/__pycache__/"]);
    f.force(&shown)?;
    f.gone()
}

#[test]
fn one_that_the_workspace_does_not_list_any_more_is_still_looked_into() -> io::Result<()> {
    let f = fixture()?;
    commit(&f.lib().join("deep"), "nested work")?;
    git(&f.path, &["rm", "-q", "--cached", "mods/lib"])?;
    git(&f.path, &["rm", "-q", "-f", ".gitmodules"])?;
    commit(&f.path, "no submodules")?;
    // Its folder is an untracked one now.
    assert!(f.plan()?.dirty_or_ignored);
    f.refused();
    let shown = f.show()?;
    assert_eq!(names(&shown.submodules), ["mods/lib", "mods/lib/deep"]);
    assert!(losses(&shown).contains("nested work"));
    f.force(&shown)?;
    f.gone()
}

#[test]
fn an_embedded_one_goes_when_all_of_it_is_on_its_remote() -> io::Result<()> {
    let f = fixture()?;
    let clone = ["clone", "-q", "--recurse-submodules", "../lib", "clone"];
    git(&f.path, &clone)?;
    git(&f.path, &["add", "clone"])?;
    commit(&f.path, "clone")?;
    let plan = f.plan()?;
    assert_eq!(
        names(&plan.submodules),
        ["clone", "clone/deep", "mods/lib", "mods/lib/deep"]
    );
    assert!(plan.removable);
    f.remove()?;
    f.gone()
}

#[test]
fn what_cannot_be_judged_is_never_deleted() -> io::Result<()> {
    let cases: [(&str, Change); 7] = [
        ("also serves another checkout, at", |f| {
            git(&f.lib(), &["worktree", "add", "-q", "../../../side"]).map(drop)
        }),
        ("is not where Git keeps it", |f| {
            fs::rename(f.data()?, f.dir.path().join("moved"))?;
            let moved = crate::canonical_path(&f.dir.path().join("moved"))?;
            let pointer = format!("gitdir: {}\n", moved.display());
            fs::write(f.lib().join(".git"), pointer)
        }),
        ("is not where Git keeps it", |f| {
            fs::write(f.lib().join(".git"), "gitdir: /nowhere\n")
        }),
        ("Git cannot read its submodule mods/lib", |f| {
            fs::write(f.data()?.join("refs/heads/broken"), "1".repeat(40))
        }),
        ("something unknown among the data", |f| {
            fs::remove_file(f.data()?.join("HEAD"))
        }),
        ("something unknown among the data", |f| {
            fs::write(f.data()?.join("modules/note"), "mine")
        }),
        // A submodule of another worktree that borrows from this one.
        ("reads commits from a submodule of this workspace", |f| {
            let (side, data) = (f.dir.path().join("side"), f.data()?);
            let side = side.to_str().unwrap();
            git(&f.project.path, &["worktree", "add", "-q", side])?;
            let update = ["submodule", "--quiet", "update", "--init", "--reference"];
            let from = data.to_str().unwrap();
            git(Path::new(side), &[&update[..], &[from]].concat()).map(drop)
        }),
    ];
    for (at, (says, change)) in cases.into_iter().enumerate() {
        let f = fixture()?;
        let shown = f.show()?;
        change(&f)?;
        let plan = f.plan()?;
        let why = plan.submodules_unread.unwrap_or_default();
        assert!(!plan.removable && why.contains(says), "{at} {says}: {why}");
        assert!(f.refused().contains(says), "{at} {says}");
        let why = f.show().err().expect("a refusal").to_string();
        assert!(why.contains(says), "{at} {says}: {why}");
        assert!(f.force(&shown).is_err());
        assert!(f.lib().join("code").is_file() && f.path.join(".git").is_file());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let f = fixture()?;
        commit(&f.lib(), "its log only")?;
        git(&f.lib(), &["checkout", "-q", "origin/main"])?;
        let log = f.data()?.join("logs/HEAD");
        fs::set_permissions(&log, fs::Permissions::from_mode(0o000))?;
        // The superuser reads it all the same.
        if fs::File::open(&log).is_err() {
            assert!(f.refused().contains("logs/HEAD") && f.show().is_err());
        }
    }
    // Git does not even read the workspace then.
    let f = fixture()?;
    fs::write(f.data()?.join("config"), "[broken")?;
    assert!(f.plan().is_err() && f.show().is_err());
    f.refused();
    Ok(())
}

#[test]
fn a_repository_that_is_no_submodule_keeps_the_workspace() -> io::Result<()> {
    let f = fixture()?;
    let other = f.lib().join("built");
    fs::create_dir(&other)?;
    git(&other, &["init", "-q"])?;
    let why = f.show().err().expect("a refusal").to_string();
    assert!(why.contains("another repository at"), "{why}");
    // Status says nothing of one without files. The deletion looks again.
    f.refused();
    // Nor does it say that a folder for a submodule holds one without a checkout.
    fs::remove_dir_all(f.lib())?;
    fs::remove_dir_all(force::admin(&f.path)?.join("modules"))?;
    git(&f.path, &["init", "-q", "--bare", "mods/lib"])?;
    f.refused();
    let why = f.show().err().expect("a refusal").to_string();
    assert!(why.contains("another repository at"), "{why}");
    Ok(())
}

#[test]
fn a_change_in_a_submodule_after_it_was_shown_stops_the_deletion() -> io::Result<()> {
    let f = fixture()?;
    fs::write(f.path.join("draft"), "x")?;
    let changes: [Change; 6] = [
        |f| commit(&f.lib(), "late"),
        |f| fs::write(f.lib().join("deep/late"), "x"),
        |f| git(&f.lib(), &["branch", "late"]).map(drop),
        |f| git(&f.lib().join("deep"), &["tag", "late"]).map(drop),
        |f| fs::write(f.data()?.join("MERGE_HEAD"), ""),
        |f| git(&f.path, &["submodule", "--quiet", "deinit", "-f", "--all"]).map(drop),
    ];
    for (at, change) in changes.into_iter().enumerate() {
        let shown = f.show()?;
        assert!(f.show()? == shown, "{at}: only looking changes nothing");
        change(&f)?;
        let now = f.show()?;
        assert!(now.digest() != shown.digest(), "{at}");
        if at < 5 {
            assert!(!now.within(&shown), "{at}");
        }
        let error = f.force(&shown).unwrap_err().to_string();
        assert!(error.starts_with("Nothing was deleted"), "{at}: {error}");
        assert!(f.path.join("draft").is_file());
    }
    f.force(&f.show()?)?;
    f.gone()
}

#[cfg(unix)]
#[test]
fn nothing_that_a_submodule_names_runs_or_leads_elsewhere() -> io::Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let f = fixture()?;
    let (lib, data) = (f.lib(), f.data()?);
    let root = crate::canonical_path(f.dir.path())?;
    let (ran, program) = (root.join("ran"), root.join("program"));
    let script = format!("#!/bin/sh\necho x >> '{}'\ncat\n", ran.display());
    fs::write(&program, script)?;
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755))?;
    let program = program.to_str().unwrap();
    let outside = root.join("outside");
    fs::create_dir(&outside)?;
    fs::write(outside.join("mine"), "x")?;
    for (name, value) in [
        ("core.fsmonitor", program),
        ("core.hooksPath", outside.to_str().unwrap()),
        ("filter.evil.clean", program),
        ("filter.evil.process", program),
        ("filter.evil.required", "true"),
        ("diff.external", program),
        ("core.sshCommand", program),
    ] {
        git(&data, &["config", name, value])?;
    }
    fs::copy(program, outside.join("post-index-change"))?;
    fs::create_dir_all(data.join("info"))?;
    fs::write(data.join("info/attributes"), "* filter=evil\n")?;
    // Git has to read it again to know that nothing changed.
    fs::write(lib.join("code"), "one")?;
    symlink(&outside, lib.join("folder"))?;
    symlink(&outside, data.join("folder"))?;
    let look = || -> io::Result<_> {
        let why = f.plan()?.submodules_unread;
        assert!(why.is_none(), "{why:?}");
        let shown = f.show()?;
        assert!(!ran.exists());
        Ok(shown)
    };
    look()?;
    git(
        &data,
        &["config", "core.worktree", outside.to_str().unwrap()],
    )?;
    let shown = look()?;
    let lost = losses(&shown);
    assert!(lost.contains("1 untracked file: folder"), "{lost}");
    f.force(&shown)?;
    assert!(!ran.exists());
    assert_eq!(fs::read_to_string(outside.join("mine"))?, "x");
    f.gone()
}

#[cfg(unix)]
#[test]
fn a_deletion_that_stops_partway_can_be_repeated() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture()?;
    commit(&f.lib(), "mine")?;
    let held = f.lib().join("held");
    fs::create_dir(&held)?;
    fs::write(held.join("a"), "x")?;
    let mode = |mode| fs::set_permissions(&held, fs::Permissions::from_mode(mode));
    mode(0o555)?;
    if fs::write(held.join("b"), "x").is_ok() {
        // The superuser is not held back by permissions.
        return Ok(());
    }
    let error = f.force(&f.show()?).unwrap_err().to_string();
    mode(0o755)?;
    assert!(error.contains("stopped partway"), "{error}");
    assert!(error.contains("submodules can be there in part"), "{error}");
    // Its data goes last, so its commits are still known.
    let shown = f.show()?;
    let lost = losses(&shown);
    assert!(lost.contains("1 commit is on none"), "{lost}");
    f.force(&shown)?;
    f.gone()
}
