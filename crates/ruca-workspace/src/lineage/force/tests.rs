use super::*;
use std::process::Command;

fn git(path: &Path, args: &[&str]) -> io::Result<String> {
    let output = Command::new("git")
        .current_dir(path)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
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

/// A repository with one committed file and an ignore rule, and a linked worktree on `topic`.
fn fixture() -> io::Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let repo = dir.path().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    fs::write(repo.join("kept"), "one")?;
    fs::write(repo.join("other"), "one")?;
    fs::write(repo.join(".gitignore"), "built\n")?;
    git(&repo, &["add", "."])?;
    git(&repo, &["commit", "-qm", "initial"])?;
    let store = Store::new(dir.path().join("profile"));
    let project = store.add(&repo)?;
    let path = store
        .create_worktree(&project, "topic", Some(&dir.path().join("topic")))?
        .path;
    Ok(Fixture {
        dir,
        store,
        project,
        path,
    })
}

impl Fixture {
    fn show(&self) -> io::Result<ForcePlan> {
        self.store.preview_force_removal(&self.project, &self.path)
    }
    fn delete(&self, shown: &ForcePlan) -> io::Result<Option<String>> {
        self.store
            .force_remove_worktree(&self.project, shown, || Ok(()))
    }
    fn refusal(&self) -> String {
        let error = self.show().err().expect("a refusal").to_string();
        assert!(self.path.join("kept").is_file());
        error
    }
    fn listed(&self) -> io::Result<bool> {
        Ok(workspaces(&self.project)?
            .iter()
            .any(|w| w.path == self.path))
    }
}

fn kinds(plan: &ForcePlan) -> Vec<(&str, Vec<&str>)> {
    plan.lost
        .iter()
        .map(|l| (l.kind, l.files.iter().map(String::as_str).collect()))
        .collect()
}

#[test]
fn everything_that_goes_is_named_and_the_branch_stays() -> io::Result<()> {
    let f = fixture()?;
    git(
        &f.path,
        &["commit", "-q", "--allow-empty", "-m", "only here"],
    )?;
    let head = git(&f.path, &["rev-parse", "HEAD"])?;
    fs::write(f.path.join("kept"), "two")?;
    git(&f.path, &["add", "kept"])?;
    fs::write(f.path.join("kept"), "three")?;
    git(&f.path, &["update-index", "--assume-unchanged", "other"])?;
    fs::write(f.path.join("other"), "unseen by Git")?;
    fs::create_dir_all(f.path.join("new/deep/empty"))?;
    fs::write(f.path.join("new/deep/file"), "x")?;
    fs::create_dir(f.path.join("built"))?;
    fs::write(f.path.join("built/out"), "x")?;
    fs::hard_link(f.path.join("built/out"), f.path.join("built/same"))?;
    let shown = f.show()?;
    assert_eq!(
        kinds(&shown),
        [
            ("staged", vec!["kept"]),
            ("changed", vec!["kept"]),
            ("untracked", vec!["new/deep/file"]),
            ("ignored", vec!["built/out", "built/same"]),
            ("hidden", vec!["other"]),
        ]
    );
    assert_eq!(
        (shown.only_here, shown.branch.as_deref()),
        (1, Some("topic"))
    );
    // The ordinary deletion is as strict as before.
    assert!(
        f.store
            .remove_linked_worktree(&f.project, &f.path, &head, 0)
            .is_err()
    );
    f.delete(&shown)?;
    assert!(!f.path.exists() && !f.listed()?);
    assert_eq!(git(&f.project.path, &["rev-parse", "topic"])?, head);
    Ok(())
}

#[test]
fn anything_added_or_changed_after_it_was_shown_stops_the_deletion() -> io::Result<()> {
    let f = fixture()?;
    fs::write(f.path.join("draft"), "first")?;
    let child = f
        .store
        .create_worktree(&f.project, "child", Some(&f.dir.path().join("child")))?;
    let changes: [&dyn Fn() -> io::Result<()>; 7] = [
        &|| f.store.set_parent(&f.project, &child.path, Some(&f.path)),
        &|| fs::write(f.path.join("late"), "x"),
        // The same name and the same length, so Git's status reads as before.
        &|| fs::write(f.path.join("draft"), "other"),
        &|| git(&f.path, &["add", "draft"]).map(drop),
        &|| git(&f.path, &["commit", "-qm", "later"]).map(drop),
        &|| fs::create_dir_all(f.path.join("built/new")),
        &|| git(&f.path, &["switch", "-qc", "elsewhere"]).map(drop),
    ];
    for change in changes {
        let shown = f.show()?;
        change()?;
        let error = f.delete(&shown).unwrap_err().to_string();
        assert!(error.starts_with("Nothing was deleted"), "{error}");
        assert!(f.path.join("draft").is_file() && f.path.join("kept").is_file());
        assert!(f.listed()?);
    }
    f.delete(&f.show()?)?;
    assert!(!f.path.exists());
    Ok(())
}

#[test]
fn a_worktree_with_only_ignored_files_says_so() -> io::Result<()> {
    let f = fixture()?;
    fs::write(f.path.join("built"), "x")?;
    let shown = f.show()?;
    assert_eq!(kinds(&shown), [("ignored", vec!["built"])]);
    assert_eq!(shown.only_here, 0);
    f.delete(&shown)?;
    assert!(!f.path.exists());
    Ok(())
}

#[test]
fn commits_on_a_detached_head_are_counted_and_can_be_brought_back() -> io::Result<()> {
    let f = fixture()?;
    git(&f.path, &["checkout", "-q", "--detach"])?;
    assert_eq!(f.show()?.only_here, 0);
    for message in ["one", "two"] {
        git(&f.path, &["commit", "-q", "--allow-empty", "-m", message])?;
    }
    // Kept by nothing once the worktree is gone.
    git(&f.path, &["update-ref", "refs/worktree/mine", "HEAD"])?;
    let shown = f.show()?;
    assert_eq!((shown.only_here, &shown.branch), (2, &None));
    f.delete(&shown)?;
    assert!(!f.path.exists());
    git(&f.project.path, &["branch", "rescued", &shown.head])?;
    assert_eq!(
        git(&f.project.path, &["log", "-1", "--format=%s", "rescued"])?,
        "two"
    );
    Ok(())
}

#[test]
fn an_unfinished_merge_is_reported() -> io::Result<()> {
    let f = fixture()?;
    git(
        &f.project.path,
        &["commit", "-q", "--allow-empty", "-m", "m"],
    )?;
    git(&f.path, &["merge", "-q", "--no-ff", "--no-commit", "main"])?;
    assert_eq!(f.show()?.unfinished, Some("merge"));
    git(&f.path, &["merge", "--abort"])?;
    // Both keep their state in one folder.
    let state = f.project.path.join(".git/worktrees/topic/rebase-apply");
    fs::create_dir(&state)?;
    fs::write(state.join("applying"), "")?;
    assert_eq!(f.show()?.unfinished, Some("git am"));
    fs::rename(state.join("applying"), state.join("rebasing"))?;
    assert_eq!(f.show()?.unfinished, Some("rebase"));
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_link_that_leaves_the_worktree_goes_without_what_it_points_to() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let f = fixture()?;
    let outside = f.dir.path().join("outside");
    fs::create_dir(&outside)?;
    fs::write(outside.join("mine"), "x")?;
    symlink(&outside, f.path.join("folder"))?;
    symlink(outside.join("mine"), f.path.join("file"))?;
    let shown = f.show()?;
    assert_eq!(kinds(&shown), [("untracked", vec!["file", "folder"])]);
    f.delete(&shown)?;
    assert!(!f.path.exists());
    assert_eq!(fs::read_to_string(outside.join("mine"))?, "x");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_worktree_replaced_by_a_link_or_a_copy_is_not_deleted() -> io::Result<()> {
    let f = fixture()?;
    let shown = f.show()?;
    let moved = crate::canonical_path(f.dir.path())?.join("moved");
    fs::rename(&f.path, &moved)?;
    std::os::unix::fs::symlink(&moved, &f.path)?;
    for path in [&f.path, &moved] {
        assert!(f.store.preview_force_removal(&f.project, path).is_err());
    }
    assert!(f.delete(&shown).is_err());
    fs::remove_file(&f.path)?;
    let copied = Command::new("cp")
        .arg("-Rp")
        .args([&moved, &f.path])
        .status()?;
    assert!(copied.success());
    assert!(f.delete(&shown).is_err());
    assert!(moved.join("kept").is_file() && f.path.join("kept").is_file());
    Ok(())
}

#[test]
fn what_force_may_not_override_is_refused_with_its_reason() -> io::Result<()> {
    let f = fixture()?;
    let main = f
        .store
        .preview_force_removal(&f.project, &f.project.path)
        .err()
        .unwrap();
    assert!(main.to_string().contains("main checkout"), "{main}");
    assert!(
        f.store
            .preview_force_removal(&f.project, f.dir.path())
            .is_err()
    );

    let shown = f.show()?;
    let path = f.path.to_str().unwrap();
    git(&f.project.path, &["worktree", "lock", path])?;
    assert!(f.refusal().contains("locked"));
    assert!(f.delete(&shown).is_err());
    git(&f.project.path, &["worktree", "unlock", path])?;

    let nested = f.path.join("built/clone");
    fs::create_dir_all(&nested)?;
    git(&nested, &["init", "-q"])?;
    assert!(f.refusal().contains("another repository"));
    fs::remove_dir_all(&nested)?;
    git(
        f.dir.path(),
        &["init", "-q", "--bare", nested.to_str().unwrap()],
    )?;
    assert!(f.refusal().contains("another repository"));
    fs::remove_dir_all(&nested)?;

    let inner = f
        .store
        .create_worktree(&f.project, "inner", Some(&f.path.join("inner")))?;
    assert!(f.refusal().contains("another checkout"));
    assert!(inner.path.join("kept").is_file());
    Ok(())
}

#[test]
fn children_stay_on_their_own() -> io::Result<()> {
    let f = fixture()?;
    let child = f
        .store
        .create_worktree(&f.project, "child", Some(&f.dir.path().join("child")))?;
    f.store.set_parent(&f.project, &child.path, Some(&f.path))?;
    fs::write(child.path.join("work"), "x")?;
    fs::write(f.path.join("work"), "x")?;
    let shown = f.show()?;
    assert_eq!(shown.children, std::slice::from_ref(&child.path));
    f.delete(&shown)?;
    assert!(!f.path.exists() && child.path.join("work").is_file());
    assert!(f.store.lineage(&f.project)?.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_deletion_that_stops_partway_says_what_is_left_and_can_be_repeated() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture()?;
    let held = f.path.join("new");
    fs::create_dir(&held)?;
    fs::write(held.join("a"), "x")?;
    fs::write(held.join("b"), "x")?;
    fs::set_permissions(&held, fs::Permissions::from_mode(0o555))?;
    if fs::write(held.join("c"), "x").is_ok() {
        // The superuser is not held back by permissions.
        return Ok(());
    }
    let error = f.delete(&f.show()?).unwrap_err().to_string();
    fs::set_permissions(&held, fs::Permissions::from_mode(0o755))?;
    assert!(error.contains("stopped partway"), "{error}");
    assert!(error.contains(" of 5 files are left"), "{error}");
    assert!(held.join("a").is_file() && held.join("b").is_file());
    assert!(f.listed()?);
    f.delete(&f.show()?)?;
    assert!(!f.path.exists() && !f.listed()?);
    Ok(())
}

#[test]
fn a_file_that_was_not_read_is_never_deleted() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    fs::write(tmp.path().join("late"), "x")?;
    let dir = scoped::root(&crate::canonical_path(tmp.path())?)?;
    assert!(clear(&dir, Path::new(""), &mut BTreeMap::new()).is_err());
    assert!(tmp.path().join("late").is_file());
    Ok(())
}

#[test]
fn a_file_written_at_the_very_end_stays_and_so_does_the_worktree() -> io::Result<()> {
    let f = fixture()?;
    for name in ["kept", "other", ".gitignore"] {
        fs::remove_file(f.path.join(name))?;
    }
    fs::write(f.path.join("late"), "x")?;
    let error = take(&f.path, scoped::root(&f.path)?).unwrap_err();
    assert!(error.to_string().contains("added meanwhile"), "{error}");
    assert_eq!(fs::read(f.path.join("late"))?, b"x");
    assert!(f.listed()? && f.show()?.lost.len() == 2);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_go_stays_empty_and_is_no_longer_a_worktree() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture()?;
    let above = f.path.parent().unwrap();
    let shown = f.show()?;
    // Git reads the project beside it, and the profile is written there too.
    fs::create_dir_all(f.dir.path().join("profile"))?;
    fs::set_permissions(above, fs::Permissions::from_mode(0o555))?;
    let held = fs::write(above.join("probe"), "x").is_err();
    let deleted = f.delete(&shown);
    fs::set_permissions(above, fs::Permissions::from_mode(0o755))?;
    deleted?;
    assert!(!f.listed()?);
    assert_eq!(f.path.exists(), held);
    assert!(!held || fs::read_dir(&f.path)?.next().is_none());
    Ok(())
}

#[test]
fn the_git_folder_of_another_worktree_is_never_taken_for_this_one() -> io::Result<()> {
    let f = fixture()?;
    let shown = f.show()?;
    let other = f
        .store
        .create_worktree(&f.project, "second", Some(&f.dir.path().join("second")))?
        .path;
    own_admin(&f.path, &shown.checkout)?;
    fs::copy(other.join(".git"), f.path.join(".git"))?;
    assert!(own_admin(&f.path, &shown.checkout).is_err());
    assert!(f.delete(&shown).is_err());
    assert!(f.path.join("kept").is_file());
    git(&other, &["status"])?;
    Ok(())
}

#[test]
fn a_file_replaced_by_one_that_looks_the_same_stops_the_deletion() -> io::Result<()> {
    let f = fixture()?;
    let file = f.path.join("note");
    fs::write(&file, "one")?;
    let shown = f.show()?;
    let times = fs::FileTimes::new().set_modified(fs::metadata(&file)?.modified()?);
    let new = f.dir.path().join("new");
    fs::write(&new, "two")?;
    fs::File::options()
        .write(true)
        .open(&new)?
        .set_times(times)?;
    fs::rename(&new, &file)?;
    assert!(f.delete(&shown).is_err());
    assert_eq!(fs::read_to_string(&file)?, "two");
    Ok(())
}

#[test]
fn the_digest_of_a_plan_changes_with_anything_the_plan_holds() -> io::Result<()> {
    let f = fixture()?;
    fs::write(f.path.join("built"), "x")?;
    let shown = f.show()?.digest();
    assert_eq!(f.show()?.digest(), shown);
    fs::write(f.path.join("built"), "y")?;
    assert_ne!(f.show()?.digest(), shown);
    Ok(())
}

#[test]
fn a_child_that_got_another_parent_while_the_files_went_keeps_it() -> io::Result<()> {
    let f = fixture()?;
    let make = |name: &str| {
        let path = f.dir.path().join(name);
        f.store.create_worktree(&f.project, name, Some(&path))
    };
    let (moved, left) = (make("moved")?.path, make("left")?.path);
    f.store.set_parent(&f.project, &moved, Some(&left))?;
    f.store.set_parent(&f.project, &left, Some(&f.path))?;
    f.store.record_removed(&f.project, &f.path)?;
    let kept = f.store.project_metadata(&f.project)?;
    assert_eq!(kept[&moved].parent, Some(left.clone()));
    assert_eq!(f.store.lineage(&f.project)?.len(), 1);
    assert!(kept.get(&left).is_none_or(|meta| meta.parent.is_none()));
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_worktree_that_is_gone_is_not_called_kept_when_the_catalog_cannot_be_saved() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture()?;
    let (shown, profile) = (f.show()?, f.store.profile_dir());
    // Made before, as its folder takes no new file below.
    drop(activity::try_exclusive(profile, &f.path)?);
    fs::set_permissions(profile, fs::Permissions::from_mode(0o555))?;
    let held = fs::write(profile.join("probe"), "x").is_err();
    let deleted = f.delete(&shown);
    fs::set_permissions(profile, fs::Permissions::from_mode(0o755))?;
    assert_eq!(deleted?.is_some(), held);
    assert!(!f.path.exists() && !f.listed()?);
    Ok(())
}

#[test]
fn a_program_that_runs_in_the_folder_does_not_fail_the_ordinary_deletion() -> io::Result<()> {
    use std::io::{BufRead, BufReader};
    let f = fixture()?;
    let head = git(&f.path, &["rev-parse", "HEAD"])?;
    // It waits for more input in the folder, which Windows keeps for as long.
    let mut reader = Command::new("git")
        .current_dir(&f.path)
        .args(["cat-file", "--batch-check"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let mut input = reader.stdin.take().unwrap();
    writeln!(input, "HEAD")?;
    let mut said = String::new();
    BufReader::new(reader.stdout.take().unwrap()).read_line(&mut said)?;
    assert!(said.starts_with(&head), "{said}");
    let removed = f
        .store
        .remove_linked_worktree(&f.project, &f.path, &head, 0);
    drop(input);
    reader.wait()?;
    removed?;
    assert!(!f.listed()?);
    assert!(fs::read_dir(&f.path).map_or(true, |mut rows| cfg!(windows) && rows.next().is_none()));
    Ok(())
}

#[test]
fn what_comes_first_runs_only_when_no_git_works_in_the_worktree() -> io::Result<()> {
    let f = fixture()?;
    let (shown, profile) = (f.show()?, f.store.profile_dir());
    let fetch = activity::begin_in(profile, &f.path)?;
    let refused = f
        .store
        .force_remove_worktree(&f.project, &shown, || panic!("Git still works in it"));
    assert!(refused.is_err());
    drop(fetch);

    let failed = f.store.force_remove_worktree(&f.project, &shown, || {
        assert!(activity::try_exclusive(profile, &f.path).is_err());
        Err(io::Error::other("a terminal goes on"))
    });
    let why = failed.unwrap_err().to_string();
    assert_eq!(why, "Nothing was deleted: a terminal goes on");
    assert!(f.path.join(".git").exists() && f.listed()?);
    Ok(())
}

#[test]
fn a_plan_with_less_in_it_is_within_the_one_shown_and_one_with_anything_else_is_not()
-> io::Result<()> {
    let f = fixture()?;
    let built = f.path.join("built");
    fs::create_dir(&built)?;
    fs::write(built.join("one"), "1")?;
    fs::write(f.path.join("two"), "2")?;
    let shown = f.show()?;
    assert!(f.show()?.within(&shown));
    fs::remove_dir_all(&built)?;
    let less = f.show()?;
    assert!(less != shown && less.within(&shown) && !shown.within(&less));
    fs::write(f.path.join("two"), "3")?;
    assert!(!f.show()?.within(&shown));
    fs::remove_file(f.path.join("two"))?;
    git(&f.path, &["commit", "-q", "--allow-empty", "-m", "late"])?;
    assert!(!f.show()?.within(&shown));
    Ok(())
}

#[test]
fn an_empty_folder_for_submodules_that_git_refuses_is_not_in_the_way() -> io::Result<()> {
    let f = fixture()?;
    let head = git(&f.path, &["rev-parse", "HEAD"])?;
    let link = format!("160000,{head},module");
    git(&f.path, &["update-index", "--add", "--cacheinfo", &link])?;
    git(&f.path, &["commit", "-qm", "module"])?;
    fs::create_dir(f.path.join("module"))?;
    // Never fetched, as in a new worktree.
    let look = || f.store.preview_removal(&f.project, &f.path);
    let plan = look()?;
    assert!(plan.removable && plan.submodules.is_empty() && !plan.git_refuses);
    fs::create_dir(admin(&f.path)?.join("modules"))?;
    let plan = look()?;
    assert!(plan.removable && plan.submodules.is_empty() && plan.git_refuses);
    let mut remove = Command::new("git");
    remove.current_dir(&f.project.path);
    remove.args(["worktree", "remove"]).arg(&f.path);
    assert!(!remove.output()?.status.success() && f.listed()?);
    let head = plan.workspace.head.unwrap();
    f.store
        .remove_linked_worktree(&f.project, &f.path, &head, 0)?;
    assert!(!f.listed()? && !f.path.exists());
    Ok(())
}

#[test]
fn git_data_of_a_submodule_that_changed_since_it_was_read_is_kept() -> io::Result<()> {
    let f = fixture()?;
    let shown = f.show()?;
    let dir = own_admin(&f.path, &shown.checkout)?;
    let data = admin(&f.path)?.join("modules/lib");
    fs::create_dir_all(data.join("refs"))?;
    fs::write(data.join("HEAD"), "one")?;
    let was = modules(&dir)?;
    check_modules(&dir, &was)?;
    fs::write(data.join("refs/late"), "x")?;
    let error = check_modules(&dir, &was).unwrap_err().to_string();
    assert!(error.contains("changed meanwhile"), "{error}");
    fs::remove_file(data.join("refs/late"))?;
    fs::write(data.join("HEAD"), "two")?;
    assert!(check_modules(&dir, &was).is_err());
    fs::remove_file(data.join("HEAD"))?;
    assert!(check_modules(&dir, &was).is_err());
    Ok(())
}

#[test]
fn commits_that_only_its_own_log_has_go_only_when_that_was_said() -> io::Result<()> {
    let f = fixture()?;
    let commit = |message: &str| {
        git(&f.path, &["commit", "-q", "--allow-empty", "-m", message])?;
        git(&f.path, &["rev-parse", "HEAD"])
    };
    let logged = || -> io::Result<_> {
        let ordinary = f.store.preview_removal(&f.project, &f.path)?.only_logged;
        assert_eq!(f.show()?.only_logged, ordinary);
        Ok(ordinary)
    };
    // The log of the branch has it, and stays.
    commit("first")?;
    git(
        &f.path,
        &["commit", "-q", "--amend", "--allow-empty", "-m", "amended"],
    )?;
    assert_eq!(logged()?, 0);
    git(&f.path, &["checkout", "-q", "--detach"])?;
    commit("one")?;
    let two = commit("two")?;
    // Named as those of the detached HEAD.
    let shown = f.show()?;
    assert_eq!((shown.only_here, shown.only_logged), (2, 0));
    git(&f.path, &["checkout", "-q", "topic"])?;
    assert_eq!(logged()?, 2);
    for (hold, release) in [
        (["tag", "held", "HEAD"], ["tag", "-d", "held"]),
        (["branch", "held", "HEAD"], ["branch", "-D", "held"]),
        (
            ["update-ref", "refs/remotes/origin/held", "HEAD"],
            ["update-ref", "-d", "refs/remotes/origin/held"],
        ),
    ] {
        git(&f.project.path, &[hold[0], hold[1], &two])?;
        assert_eq!(logged()?, 0, "{hold:?}");
        git(&f.project.path, &release)?;
    }
    // An older stash has one, and only the log of the stashes has that.
    git(&f.path, &["checkout", "-q", "--detach"])?;
    commit("stashed on")?;
    for branch in ["topic", "-"] {
        fs::write(f.path.join("kept"), branch)?;
        git(&f.path, &["stash", "push", "-q"])?;
        git(&f.path, &["checkout", "-q", branch])?;
    }
    git(&f.path, &["checkout", "-q", "topic"])?;
    assert_eq!(logged()?, 2);

    let shown = f.show()?;
    let head = shown.head.clone();
    let remove = |logged| {
        f.store
            .remove_linked_worktree(&f.project, &f.path, &head, logged)
    };
    let refused = remove(0).err().unwrap().to_string();
    assert!(
        refused.contains("goes with it: 2. Run git log -g"),
        "{refused}"
    );
    git(&f.path, &["checkout", "-q", "--detach"])?;
    commit("three")?;
    git(&f.path, &["checkout", "-q", "topic"])?;
    assert!(remove(2).is_err());
    let error = f.delete(&shown).unwrap_err().to_string();
    assert!(error.starts_with("Nothing was deleted"), "{error}");
    let now = f.show()?;
    assert!(shown.within(&now) && !now.within(&shown));
    assert!(f.path.join("kept").is_file());
    remove(3)?;
    assert!(!f.listed()?);
    Ok(())
}
