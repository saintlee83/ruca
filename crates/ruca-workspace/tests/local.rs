use std::{fs, io, path::Path, process::Command, thread};

use ruca_workspace::{ProjectKind, Store, canonical_path, create_worktree, workspaces};
use tempfile::tempdir;

fn git(path: &Path, args: &[&str]) {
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
}

#[test]
fn concurrent_registration_preserves_every_project_and_refuses_corrupt_state() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("profile");
    let store = Store::new(data.clone());
    thread::scope(|scope| {
        for index in 0..12 {
            let path = dir.path().join(index.to_string());
            fs::create_dir(&path).unwrap();
            let store = &store;
            scope.spawn(move || store.add_as(&path, ProjectKind::Folder).unwrap());
        }
    });
    let projects = Store::new(data.clone()).list().unwrap();
    assert_eq!(projects.len(), 12);
    let folder = &projects[0];
    assert_eq!(workspaces(folder).unwrap()[0].path, folder.path);
    assert_eq!(store.remove(&folder.path).unwrap(), *folder);
    assert!(folder.path.is_dir());
    assert_eq!(store.list().unwrap().len(), 11);
    let catalog = data.join("projects.json");
    fs::write(&catalog, b"broken catalog").unwrap();
    assert!(store.add_as(&folder.path, ProjectKind::Folder).is_err());
    assert_eq!(fs::read(catalog).unwrap(), b"broken catalog");
}

#[test]
fn folder_detection_and_missing_projects() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("folder");
    fs::create_dir(&path).unwrap();
    let store = Store::new(dir.path().join("profile"));
    assert!(store.add_as(&path, ProjectKind::Git).is_err());
    let project = store.add(&path).unwrap();
    assert_eq!(project.kind, ProjectKind::Folder);
    assert!(create_worktree(&project, "new", &dir.path().join("work")).is_err());
    fs::remove_dir(&path).unwrap();
    assert!(workspaces(&project).is_err());
    assert_eq!(store.remove(&project.path).unwrap(), project);
}

#[test]
fn repository_and_its_linked_worktrees_share_one_project() -> io::Result<()> {
    let dir = tempdir()?;
    let parent = canonical_path(dir.path())?;
    let repo = parent.join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q"]);
    git(&repo, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let store = Store::new(parent.join("profile"));
    let subfolder = repo.join("subfolder");
    fs::create_dir(&subfolder)?;
    let project = store.add(&subfolder)?;
    assert_eq!(project.path, repo);
    assert_eq!(project.kind, ProjectKind::Git);
    assert_eq!(workspaces(&project)?[0].head, None);
    git(&repo, &["commit", "-qm", "initial", "--allow-empty"]);
    let name = if cfg!(windows) {
        "다른 작업"
    } else {
        "다른 작업\nline"
    };
    let dest = parent.join(name);
    let worktree = create_worktree(&project, "topic/one", &dest)?;
    assert_eq!(worktree.path, dest);
    let rows = workspaces(&project)?;
    assert!(rows[0].is_main);
    assert_eq!(rows[0].branch.as_deref(), Some("main"));
    assert_eq!(rows[1], worktree);
    assert_eq!(store.add(&dest)?, project);
    assert_eq!(store.list()?, std::slice::from_ref(&project));
    let independent = store.add_as(&subfolder, ProjectKind::Folder)?;
    assert_eq!(independent.path, subfolder);
    assert!(store.add_as(&repo, ProjectKind::Folder).is_err());

    // An occupied destination, invalid ref, or attempt to write into .git must leave HEAD and files intact.
    let sentinel = dest.join("local changes");
    fs::write(&sentinel, b"keep")?;
    assert!(create_worktree(&project, "other", &dest).is_err());
    assert!(create_worktree(&project, "@{-1}", &parent.join("invalid")).is_err());
    assert!(create_worktree(&project, "metadata", &repo.join(".git/danger")).is_err());
    assert!(!repo.join(".git/danger").exists());
    store.set_archived(&project, &worktree.path, true)?;
    assert_eq!(store.workspaces(&project, true)?, vec![worktree.clone()]);
    assert_eq!(store.workspaces(&project, false)?, rows[..1]);
    assert!(store.set_archived(&project, &repo, true).is_err());
    store.set_archived(&project, &worktree.path, false)?;
    assert_eq!(store.workspaces(&project, false)?, rows);
    assert_eq!(fs::read(sentinel)?, b"keep");
    assert_eq!(workspaces(&project)?, rows);
    Ok(())
}

#[test]
fn change_views_distinguish_index_and_working_tree_and_bound_large_patches() -> io::Result<()> {
    use ruca_workspace::{ChangeView, read_changes};
    let dir = tempdir()?;
    git(dir.path(), &["init", "-q"]);
    let file = dir.path().join("file");
    fs::write(&file, "staged\n")?;
    git(dir.path(), &["add", "file"]);
    fs::write(&file, "working\n")?;
    let index = read_changes(dir.path(), ChangeView::Staged)?;
    assert!(index.text.contains("+staged") && !index.text.contains("+working"));
    let work = read_changes(dir.path(), ChangeView::Unstaged)?;
    assert!(work.text.contains("+working") && !work.truncated);
    fs::write(&file, "changed line\n".repeat(40_000))?;
    let large = read_changes(dir.path(), ChangeView::Unstaged)?;
    assert!(large.truncated);
    assert_eq!(large.text.len(), 256 * 1024);
    Ok(())
}

#[test]
fn the_branch_view_holds_commits_and_edits_since_the_base_but_not_the_base_itself() -> io::Result<()>
{
    use ruca_workspace::{ChangeView, read_changes};
    let dir = tempdir()?;
    git(dir.path(), &["init", "-q", "-b", "main"]);
    let file = dir.path().join("file");
    fs::write(&file, "base\n")?;
    git(dir.path(), &["add", "file"]);
    git(
        dir.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "base",
        ],
    );
    git(dir.path(), &["switch", "-qc", "feature"]);
    fs::write(&file, "base\ncommitted\n")?;
    git(
        dir.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qam",
            "work",
        ],
    );
    fs::write(&file, "base\ncommitted\nediting\n")?;
    let branch = read_changes(dir.path(), ChangeView::Branch)?;
    assert!(branch.text.contains("+committed") && branch.text.contains("+editing"));
    assert!(!branch.text.contains("+base"));
    // Only the edit is unstaged.
    let work = read_changes(dir.path(), ChangeView::Unstaged)?;
    assert!(work.text.contains("+editing") && !work.text.contains("+committed"));
    Ok(())
}

#[test]
fn upstream_repo_import_is_atomic_idempotent_and_keeps_remote_paths_off_this_host() -> io::Result<()>
{
    use serde_json::json;
    let home = tempdir()?;
    let project = canonical_path(home.path())?;
    let store = Store::new(project.join("profile"));
    let folder =
        json!({"path": project, "displayName": "프로젝트", "kind":"folder", "connectionId":null});
    let remote =
        json!({"path": "/srv/other", "displayName": "remote", "executionHostId":"runtime:other"});
    let mut export = json!({"id":"1","ok":true,"result":{"repos":[folder,remote]},"_meta":{"runtimeId":"local-test"}});
    let valid = serde_json::to_vec(&export)?;
    export["result"]["repos"]
        .as_array_mut()
        .unwrap()
        .push(json!({"path":project.join("missing"),"displayName":"missing"}));
    assert!(
        store
            .import_repos(serde_json::to_vec(&export)?.as_slice())
            .is_err()
    );
    assert!(store.list()?.is_empty());
    let imported = store.import_repos(valid.as_slice())?;
    assert_eq!((imported.added, imported.remote), (1, 1));
    let again = store.import_repos(valid.as_slice())?;
    assert_eq!((again.added, again.existing), (0, 1));
    assert_eq!(store.list()?[0].name, "프로젝트");
    Ok(())
}

#[test]
fn default_destinations_reserve_distinct_checkouts_for_colliding_names() -> io::Result<()> {
    let temp = tempdir()?;
    let store = Store::new(temp.path().join("profile"));
    let mut projects = Vec::new();
    for parent in ["one", "two"] {
        let repo = temp.path().join(parent).join("app");
        fs::create_dir_all(&repo)?;
        git(&repo, &["init", "-q"]);
        git(&repo, &["commit", "-qm", "initial", "--allow-empty"]);
        projects.push(store.add(&repo)?);
    }
    let (first, second) = thread::scope(|scope| {
        let task = scope.spawn(|| store.create_worktree(&projects[0], "topic/one", None));
        let other = store.create_worktree(&projects[1], "topic/one", None);
        (task.join().unwrap(), other)
    });
    let (first, second) = (first?, second?);
    let third = store.create_worktree(&projects[0], "topic-one", None)?;
    assert_ne!(first.path, second.path);
    assert_ne!(first.path, third.path);
    assert_ne!(second.path, third.path);
    assert!(workspaces(&projects[0])?.contains(&first));
    assert!(workspaces(&projects[0])?.contains(&third));
    assert!(workspaces(&projects[1])?.contains(&second));
    Ok(())
}

#[cfg(unix)]
#[test]
fn unregister_prefers_a_stored_path_that_now_points_at_another_project() -> io::Result<()> {
    let temp = tempdir()?;
    let root = canonical_path(temp.path())?;
    let store = Store::new(root.join("profile"));
    let old = root.join("old");
    let other = root.join("other");
    fs::create_dir(&old)?;
    fs::create_dir(&other)?;
    let old_project = store.add_as(&old, ProjectKind::Folder)?;
    let other_project = store.add_as(&other, ProjectKind::Folder)?;
    fs::rename(&old, root.join("moved"))?;
    std::os::unix::fs::symlink(&other, &old)?;
    let alias = root.join("alias");
    std::os::unix::fs::symlink(&root, &alias)?;
    assert_eq!(store.get(&old)?, old_project);
    assert_eq!(store.remove(&alias.join("old"))?, old_project);
    assert_eq!(store.list()?, [other_project]);
    Ok(())
}

#[cfg(unix)]
#[test]
fn failing_git_hook_reports_and_preserves_the_populated_checkout() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempdir()?;
    let root = canonical_path(temp.path())?;
    let repo = root.join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q"]);
    git(&repo, &["commit", "-qm", "initial", "--allow-empty"]);
    let hook = repo.join(".git/hooks/post-checkout");
    fs::write(&hook, "#!/bin/sh\nexit 1\n")?;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700))?;
    // Resolve hooks from the shared Git dir even when the linked checkout has a .git file.
    git(
        &repo,
        &[
            "config",
            "core.hooksPath",
            hook.parent().unwrap().to_str().unwrap(),
        ],
    );
    let store = Store::new(root.join("profile"));
    let project = store.add(&repo)?;
    let destination = root.join("linked");
    let error = create_worktree(&project, "topic", &destination).unwrap_err();
    assert!(error.to_string().contains(destination.to_str().unwrap()));
    assert!(error.to_string().contains("remains on disk"));
    assert!(
        workspaces(&project)?
            .iter()
            .any(|row| row.path == destination && row.branch.as_deref() == Some("topic"))
    );
    Ok(())
}

/// A project with one commit that holds `file`.
fn project_with_a_file(root: &Path) -> io::Result<(Store, ruca_workspace::Project)> {
    let repo = canonical_path(root)?.join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("file"), "one")?;
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "initial"]);
    let store = Store::new(root.join("profile"));
    let project = store.add(&repo)?;
    Ok((store, project))
}

#[test]
fn edits_git_was_told_not_to_check_stop_the_ordinary_removal() -> io::Result<()> {
    for mark in ["--skip-worktree", "--assume-unchanged"] {
        let temp = tempdir()?;
        let (store, project) = project_with_a_file(temp.path())?;
        let topic = store.create_worktree(&project, "topic", None)?;
        assert!(store.preview_removal(&project, &topic.path)?.removable);
        git(&topic.path, &["update-index", mark, "file"]);
        fs::write(topic.path.join("file"), "my own settings")?;
        let plan = store.preview_removal(&project, &topic.path)?;
        assert!(plan.dirty_or_ignored && !plan.removable, "{mark}");
        let head = topic.head.as_deref().unwrap();
        assert!(
            store
                .remove_linked_worktree(&project, &topic.path, head, 0)
                .is_err()
        );
        assert_eq!(
            fs::read_to_string(topic.path.join("file"))?,
            "my own settings"
        );
    }
    Ok(())
}

#[test]
fn a_workspace_at_a_path_used_before_does_not_take_over_what_was_said_of_the_old_one()
-> io::Result<()> {
    let temp = tempdir()?;
    let (store, project) = project_with_a_file(temp.path())?;
    let old = store.create_worktree(&project, "topic", None)?;
    let patch = ruca_workspace::workspace_meta::Patch {
        name: Some("Old work".into()),
        comment: Some("Old note".into()),
        pinned: Some(true),
        ..Default::default()
    };
    store.workspace_metadata(&project, &old, patch)?;
    store.set_archived(&project, &old.path, true)?;
    // Removed by a terminal or an agent, so Ruca was not told.
    git(
        &project.path,
        &["worktree", "remove", old.path.to_str().unwrap()],
    );
    let new = store.create_worktree_on_branch(&project, "topic", None, None)?;
    assert_eq!(new.path, old.path);
    assert!(store.workspaces(&project, false)?.contains(&new));
    assert!(!store.project_metadata(&project)?.contains_key(&new.path));
    Ok(())
}

#[test]
fn a_checkout_git_could_not_fill_leaves_no_branch_in_the_way_of_the_next_try() -> io::Result<()> {
    let temp = tempdir()?;
    let (store, project) = project_with_a_file(temp.path())?;
    let repo = &project.path;
    fs::write(repo.join(".gitattributes"), "file filter=broken\n")?;
    git(repo, &["add", "."]);
    git(repo, &["commit", "-qm", "filter"]);
    git(repo, &["config", "filter.broken.smudge", "false"]);
    git(repo, &["config", "filter.broken.required", "true"]);
    let path = temp.path().join("topic");
    assert!(
        store
            .create_worktree(&project, "topic", Some(&path))
            .is_err()
    );
    assert!(!path.exists());
    // A branch that was there before is never touched.
    git(repo, &["branch", "mine"]);
    assert!(
        store
            .create_worktree(&project, "mine", Some(&path))
            .is_err()
    );
    git(repo, &["rev-parse", "--verify", "refs/heads/mine"]);
    git(repo, &["config", "filter.broken.smudge", "cat"]);
    store.create_worktree(&project, "topic", Some(&path))?;
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_failed_sparse_checkout_takes_back_only_what_this_creation_made() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempdir()?;
    let (store, project) = project_with_a_file(temp.path())?;
    let repo = &project.path;
    git(repo, &["branch", "mine"]);
    store.sparse_preset(repo, "code", Some(&["src".to_owned()]))?;
    // The lock it leaves lets Git finish the checkout and then refuse the sparse one.
    let hook = repo.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap())?;
    fs::write(
        &hook,
        "#!/bin/sh\n: > untracked\n: > \"$(git rev-parse --absolute-git-dir)/index.lock\"\n\
         case $(git symbolic-ref HEAD) in\n\
         *used) git --git-dir=\"$(git rev-parse --git-common-dir)\" symbolic-ref HEAD refs/heads/used;;\n\
         *moved) git update-ref refs/heads/moved \"$(git -c user.name=Test \
         -c user.email=test@example.invalid commit-tree -m more HEAD^{tree})\";;\n\
         esac\n",
    )?;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700))?;
    let path = temp.path().join("topic");
    let branches = || {
        let out = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["for-each-ref", "--format=%(refname:short)", "refs/heads"])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let before = branches();
    for failed in [
        store.create_worktree_with(&project, "topic", Some(&path), None, Some("code")),
        store.create_worktree_on_branch(&project, "mine", Some(&path), Some("code")),
    ] {
        let error = failed.unwrap_err().to_string();
        assert!(error.contains("the new worktree was removed"), "{error}");
        assert!(!path.exists());
        assert_eq!(workspaces(&project)?.len(), 1);
        assert_eq!(branches(), before);
    }
    // One that a hook committed on or that another checkout took stays, and that is said.
    for branch in ["moved", "used"] {
        let error = store
            .create_worktree_with(&project, branch, Some(&path), None, Some("code"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!("its branch {branch} stays")),
            "{error}"
        );
        assert!(!path.exists());
        git(
            repo,
            &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
        );
    }
    fs::remove_file(&hook)?;
    store.create_worktree_with(&project, "topic", Some(&path), None, Some("code"))?;
    Ok(())
}

#[cfg(unix)]
#[test]
fn one_clone_is_cancelled_without_the_others() -> io::Result<()> {
    use std::{
        sync::atomic::{AtomicBool, Ordering},
        time::{Duration, Instant},
    };
    let temp = tempdir()?;
    let (store, project) = project_with_a_file(temp.path())?;
    let clones = temp.path().join("clones");
    fs::create_dir(&clones)?;
    // It takes the connection and never answers.
    let server = std::net::TcpListener::bind("127.0.0.1:0")?;
    let url = format!("https://{}/demo.git", server.local_addr()?);
    let cancel = AtomicBool::new(false);
    thread::scope(|scope| {
        let clone = scope.spawn(|| {
            store.provision_until(&clones.join("demo"), ProjectKind::Git, Some(&url), &cancel)
        });
        let limit = Instant::now() + Duration::from_secs(60);
        while fs::read_dir(&clones).unwrap().next().is_none() {
            assert!(Instant::now() < limit, "the clone never started");
            thread::sleep(Duration::from_millis(10));
        }
        cancel.store(true, Ordering::Relaxed);
        let error = clone.join().unwrap().unwrap_err().to_string();
        assert!(error.contains("No project was created"), "{error}");
    });
    assert!(fs::read_dir(&clones)?.next().is_none());
    let source = project.path.to_str().unwrap();
    store.provision(&clones.join("copy"), ProjectKind::Git, Some(source))?;
    assert!(clones.join("copy/file").exists());
    Ok(())
}

#[test]
fn a_bare_repository_is_refused_plainly() -> io::Result<()> {
    let temp = tempdir()?;
    git(temp.path(), &["init", "-q", "--bare", "store.git"]);
    let store = Store::new(temp.path().join("profile"));
    let error = store.add(&temp.path().join("store.git")).unwrap_err();
    assert!(
        error.to_string().contains("is a bare repository"),
        "{error}"
    );
    assert!(store.list()?.is_empty());
    Ok(())
}

#[test]
fn a_worktree_that_is_not_there_keeps_its_place_and_what_git_has_of_it() -> io::Result<()> {
    let temp = tempdir()?;
    let (store, project) = project_with_a_file(temp.path())?;
    let root = canonical_path(temp.path())?;
    // The folder of the project's own, and the usual one.
    let disk = root.join("disk");
    store.set_worktree_folder(&project.path, Some(&disk))?;
    for _ in 0..2 {
        let tree = store.create_worktree(&project, "fix", None)?.path;
        let place = tree.parent().unwrap().to_owned();
        let mount = place.parent().unwrap();
        // What only the registration leads back to: a commit without a branch, and a staged file.
        git(&tree, &["switch", "-q", "--detach"]);
        git(&tree, &["commit", "-q", "--allow-empty", "-m", "detached"]);
        fs::write(tree.join("staged"), "work")?;
        git(&tree, &["add", "staged"]);
        let state = || {
            let mut status = Command::new("git");
            status.arg("-C").arg(&tree);
            status.args(["status", "--porcelain=v2", "--branch"]);
            String::from_utf8(status.output().unwrap().stdout).unwrap()
        };
        let before = state();
        assert!(before.contains("branch.head (detached)") && before.contains(" staged"));

        // The disk is away, and its mount point stays as an empty folder.
        fs::rename(mount, root.join("away"))?;
        fs::create_dir(mount)?;
        git(&project.path, &["branch", "-D", "fix"]);
        let next = store.create_worktree(&project, "fix", None)?;
        assert_eq!(next.path, place.join("fix-2"));
        for refused in [
            store.create_worktree(&project, "other", Some(&tree)),
            store.create_worktree_on_branch(&project, "main", Some(&tree), None),
        ] {
            let refused = refused.unwrap_err().to_string();
            let named = format!("Git still has a worktree at {}", tree.display());
            assert!(refused.starts_with(&named), "{refused}");
            assert!(refused.contains("git worktree remove"), "{refused}");
        }
        assert!(!tree.exists());

        fs::remove_dir_all(mount)?;
        fs::rename(root.join("away"), mount)?;
        assert_eq!(state(), before);
        git(&project.path, &["worktree", "prune"]);
        git(&project.path, &["branch", "-D", "fix"]);
        store.set_worktree_folder(&project.path, None)?;
    }
    Ok(())
}

#[test]
fn an_automatic_name_is_not_that_of_a_worktree_that_is_not_there() -> io::Result<()> {
    let temp = tempdir()?;
    let (store, project) = project_with_a_file(temp.path())?;
    let pool = include_str!("../src/retired_names/pool.txt");
    let mut names: std::collections::BTreeSet<_> = pool.lines().map(str::to_owned).collect();
    let name = names.pop_first().unwrap();
    let away = store.create_worktree(&project, &name, None)?.path;
    // As when a workspace is named after its first prompt: the folder keeps the first name.
    git(&away, &["branch", "-m", "after-the-prompt"]);
    fs::remove_dir_all(&away)?;
    // That name is the only one left of the first round.
    let next = store.create_named_automatically(&project, None, None, &names)?;
    assert_ne!(next.path, away);
    Ok(())
}

#[test]
fn a_branch_of_a_worktree_that_is_not_there_is_refused_by_name() -> io::Result<()> {
    let temp = tempdir()?;
    let (store, project) = project_with_a_file(temp.path())?;
    let root = canonical_path(temp.path())?;
    let make = |branch: &str| store.create_worktree(&project, branch, Some(&root.join(branch)));
    for branch in ["gone", "locked", "taken", "interrupted"] {
        let folder = make(branch)?.path;
        if branch == "locked" {
            git(&folder, &["worktree", "lock", "."]);
        }
        fs::remove_dir_all(folder)?;
    }
    // As when a program that still ran wrote there once more.
    fs::create_dir_all(root.join("taken/target"))?;
    let record = temp.path().join("profile/worktree-removals/one");
    fs::create_dir_all(&record)?;
    let working = serde_json::json!({"working": root.join("interrupted")});
    fs::write(record.join("record.json"), working.to_string())?;
    let again = |branch: &str| store.create_worktree_on_branch(&project, branch, None, None);
    // Ruca still needs that one itself.
    let refused = again("interrupted").unwrap_err().to_string();
    assert!(refused.contains("can still come back"), "{refused}");
    assert!(!refused.contains("git worktree remove"), "{refused}");
    for branch in ["gone", "locked", "taken"] {
        let refused = again(branch).unwrap_err().to_string();
        assert!(refused.contains("connect the disk"), "{refused}");
        // What the text says to do is all there is to do.
        let steps = refused.split_once("gone for good, ").unwrap().1;
        let moved = steps.strip_prefix("move away what is there now, then ");
        if moved.is_some() {
            fs::rename(root.join(branch), root.join("moved"))?;
        }
        let steps = moved
            .unwrap_or(steps)
            .split_once(" in the project")
            .unwrap()
            .0;
        for step in steps.strip_prefix("run ").unwrap().split(" and then ") {
            let (step, path) = step.split_once(" \"").unwrap();
            let step = step.strip_prefix("git worktree ").unwrap();
            git(
                &project.path,
                &["worktree", step, path.strip_suffix('"').unwrap()],
            );
        }
        assert_eq!(again(branch)?.branch.as_deref(), Some(branch));
    }
    assert!(root.join("moved/target").exists());
    Ok(())
}

#[test]
fn a_base_git_does_not_know_and_a_repository_without_a_commit_are_said_plainly() -> io::Result<()> {
    let temp = tempdir()?;
    let (store, project) = project_with_a_file(temp.path())?;
    let refused = |project, base| {
        store
            .create_worktree_with(project, "topic", None, base, None)
            .unwrap_err()
            .to_string()
    };
    assert_eq!(
        refused(&project, Some("mian")),
        "No branch, tag or commit is named mian"
    );
    let empty = temp.path().join("empty");
    fs::create_dir(&empty)?;
    git(&empty, &["init", "-q"]);
    let empty = store.add(&empty)?;
    assert!(refused(&empty, None).contains("no commit yet"));
    Ok(())
}

#[test]
fn theme_install_is_confined_atomic_and_survives_restart() -> io::Result<()> {
    let temp = tempdir()?;
    let dir = temp.path().join("pack");
    fs::create_dir(&dir)?;
    let store = Store::new(temp.path().join("profile"));
    let artifact =
        serde_json::json!({"schemaVersion":1,"base":"dark","tokens":{"--foreground":"#1aEF43"}});
    fs::write(dir.join("theme.json"), artifact.to_string())?;
    let manifest = |path: &str| serde_json::json!({"manifestVersion":2,"id":"pack","publisher":"vendor","name":"Pack","version":"1.0.0","execution":"data","contributes":{"themes":[{"id":"dark","title":"Dark","path":path}]}});
    let write = |path| fs::write(dir.join("orca-plugin.json"), manifest(path).to_string());
    write("theme.json")?;
    assert_eq!(store.install_theme_pack(&dir)?, "vendor.pack");
    store.select_theme(Some("vendor.pack/dark"))?;
    assert!(store.select_theme(Some("foo/unknown")).is_err());
    write("../outside.json")?;
    fs::write(temp.path().join("outside.json"), artifact.to_string())?;
    assert!(store.install_theme_pack(&dir).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(temp.path().join("outside.json"), dir.join("link.json"))?;
        write("link.json")?;
        assert!(store.install_theme_pack(&dir).is_err());
    }
    let reopened = Store::new(temp.path().join("profile"));
    assert_eq!(
        reopened.appearance()?.selected_theme().unwrap().colors["--foreground"],
        [0x1a, 0xef, 0x43]
    );
    reopened.remove_theme_pack("vendor.pack")?;
    assert!(store.appearance()?.selected.is_none());
    Ok(())
}

#[test]
fn original_profile_import_preserves_local_data_and_omits_private_fields() -> io::Result<()> {
    let root = tempdir()?;
    let dir = canonical_path(root.path())?;
    let repo = dir.join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q"]);
    git(&repo, &["commit", "-qm", "initial", "--allow-empty"]);
    let folder = dir.join("folder");
    fs::create_dir(&folder)?;
    let checkout = dir.join("linked");
    let store = Store::new(dir.join("profile"));
    let registered = store.add(&repo)?;
    create_worktree(&registered, "test", &checkout)?;
    let export = serde_json::json!({
        "schemaVersion":1,
        "repos":[{"id":"one","displayName":"Repo","path":repo,"kind":"git"},
            {"id":"two","displayName":"Elsewhere","path":folder,"kind":"git","connectionId":"remote"}],
        "folderWorkspaces":[{"name":"Folder name","folderPath":folder},{"name":"Missing","folderPath":dir.join("missing")}],
        "worktreeMeta":{format!("local|one::{}",checkout.display()):{"isArchived":true}},
        "settings":{"credential":"fake-private-test-value"}
    });
    let report = store.import_profile(export.to_string().as_bytes())?;
    assert_eq!(
        (
            report.projects.added,
            report.projects.existing,
            report.projects.remote,
            report.missing_paths,
            report.archived_worktrees
        ),
        (1, 1, 1, 1, 1)
    );
    assert_eq!(store.get(&folder)?.name, "Folder name");
    assert_eq!(store.workspaces(&registered, true)?[0].path, checkout);
    assert_eq!(
        store
            .import_profile(export.to_string().as_bytes())?
            .projects
            .added,
        0
    );
    assert!(
        !fs::read_to_string(dir.join("profile/projects.json"))?.contains("fake-private-test-value")
    );
    Ok(())
}

#[test]
fn scoped_stage_imports_new_project_shared_links_without_overwriting_owner_changes()
-> io::Result<()> {
    use serde_json::json;
    let tmp = tempdir()?;
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"]);
    let entry = json!({"id":"upstream","path":repo,"displayName":"project","kind":"git","symlinkPaths":["./cache/","../outside","cache"]});
    let export = json!({"ok":true,"result":{"repos":[entry]}});
    let store = Store::new(tmp.path().join("profile"));
    store.import_repos(export.to_string().as_bytes())?;
    assert_eq!(store.repo_settings(&repo)?.symlink_paths, ["cache"]);
    store.set_shared_links(&repo, &["replacement".into()])?;
    store.import_repos(export.to_string().as_bytes())?;
    assert_eq!(store.repo_settings(&repo)?.symlink_paths, ["replacement"]);
    Ok(())
}

#[test]
fn retired_names_survive_concurrent_allocation_branch_deletion_and_reregistration() -> io::Result<()>
{
    let d = tempdir()?;
    let repo = d.path().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["commit", "--allow-empty", "-m", "fixture"]);
    let store = Store::new(d.path().join("profile"));
    let p = store.add_as(&repo, ProjectKind::Git)?;
    let seen = std::collections::BTreeSet::from(["seahorse".into()]);
    let rows = thread::scope(|s| {
        let handles = (0..4)
            .map(|_| s.spawn(|| store.create_named_automatically(&p, None, None, &seen)))
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect::<io::Result<Vec<_>>>()
    })?;
    let mut unique = std::collections::BTreeSet::new();
    for w in &rows {
        let n = w.branch.as_deref().unwrap();
        assert_ne!(n, "seahorse");
        assert!(unique.insert(n));
        assert_eq!(w.path.file_name().unwrap(), n);
        git(&repo, &["worktree", "remove", w.path.to_str().unwrap()]);
        git(&repo, &["branch", "-D", n]);
    }
    let id = p.runtime_id();
    let names = store.retired_names(&p, &Default::default())?;
    assert_eq!(
        names["retiredNamesByRepo"][&id].as_array().unwrap().len(),
        5
    );
    store.remove(&repo)?;
    let p = store.add_as(&repo, ProjectKind::Git)?;
    assert_eq!(store.retired_names(&p, &Default::default())?, names);
    assert!(
        store
            .create_named_automatically(&p, Some("missing-base"), None, &seen)
            .is_err()
    );
    assert_eq!(store.retired_names(&p, &Default::default())?, names);
    let forced = store.create_worktree(&p, rows[0].branch.as_deref().unwrap(), None)?;
    assert_eq!(forced.path, rows[0].path);
    assert_eq!(store.retired_names(&p, &Default::default())?, names);
    Ok(())
}

#[cfg(unix)]
#[test]
fn retired_names_refuse_linked_managed_parent_without_creating_outside_checkout() -> io::Result<()>
{
    let d = tempdir()?;
    let repo = d.path().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["commit", "--allow-empty", "-m", "fixture"]);
    let store = Store::new(d.path().join("profile"));
    let p = store.add_as(&repo, ProjectKind::Git)?;
    let external = d.path().join("external");
    fs::create_dir(&external)?;
    std::os::unix::fs::symlink(&external, store.profile_dir().join("worktrees"))?;
    assert!(
        store
            .create_named_automatically(&p, None, None, &Default::default())
            .is_err()
    );
    assert_eq!(external.read_dir()?.count(), 0);
    assert!(
        store.retired_names(&p, &Default::default())?["retiredNamesByRepo"][p.runtime_id()]
            .as_array()
            .unwrap()
            .is_empty()
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn retired_names_distinguish_physical_namespaces_that_differ_only_by_case() -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let d = tempdir()?;
    let store = Store::new(d.path().join("profile"));
    let mut rows = vec![];
    for suffix in ["one/Harbor", "two/harbor"] {
        let repo = d.path().join(suffix);
        fs::create_dir_all(&repo)?;
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["commit", "--allow-empty", "-m", "fixture"]);
        let project = store.add_as(&repo, ProjectKind::Git)?;
        let w = store.create_named_automatically(&project, None, None, &Default::default())?;
        rows.push((project, w));
    }
    let first = rows[0].1.path.parent().unwrap().metadata()?;
    let second = rows[1].1.path.parent().unwrap().metadata()?;
    let same = (first.dev(), first.ino()) == (second.dev(), second.ino());
    for (project, w) in rows {
        let names = store.retired_names(&project, &Default::default())?;
        let reserved = names["retiredNamesByRepo"][project.runtime_id()]
            .as_array()
            .unwrap();
        assert_eq!(reserved.len(), if same { 2 } else { 1 });
        assert!(reserved.contains(&serde_json::json!(w.branch.unwrap())));
    }
    Ok(())
}

#[test]
fn lineage_records_bind_checkout_instances_and_keep_legacy_paths_until_reconfirmed()
-> io::Result<()> {
    use std::collections::{BTreeMap, BTreeSet};
    let tmp = tempdir()?;
    let root = canonical_path(tmp.path())?;
    let repo = root.join("repo");
    let child = root.join("child");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["commit", "--allow-empty", "-m", "fixture"]);
    git(
        &repo,
        &["worktree", "add", "-b", "child", child.to_str().unwrap()],
    );
    let profile = root.join("profile");
    let store = Store::new(profile.clone());
    let p = store.add(&repo)?;
    let selected = BTreeMap::from([(repo.clone(), BTreeSet::from([repo.clone(), child.clone()]))]);
    store.set_parent(&p, &child, Some(&repo))?;
    let initial = store.lineage_list(&selected)?;
    let cid = format!("{}::{}", p.runtime_id(), child.display());
    let ckey = format!("worktree:{cid}");
    let row = &initial["lineage"][&cid];
    let core = &initial["workspaceLineage"][&ckey];
    assert_eq!(core["childInstanceId"], row["worktreeInstanceId"]);
    assert_eq!(core["parentInstanceId"], row["parentWorktreeInstanceId"]);
    assert_eq!(core["createdAt"], row["createdAt"]);
    assert!(row["createdAt"].as_u64().unwrap() > 0);
    assert_eq!(
        row["capture"],
        serde_json::json!({"source":"explicit-cli-flag","confidence":"explicit"})
    );
    store.set_parent(&p, &child, Some(&repo))?;
    assert_eq!(
        initial,
        Store::new(profile.clone()).lineage_list(&selected)?
    );
    store.set_archived(&p, &child, true)?;
    assert!(
        store.lineage_list(&selected)?["lineage"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    store.set_archived(&p, &child, false)?;
    assert_eq!(store.lineage_list(&selected)?, initial);

    // Simulate the old catalog: only the child's selected parent path was recorded.
    let path = profile.join("projects.json");
    let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    old.as_object_mut().unwrap().remove("worktree_lineage");
    fs::write(&path, serde_json::to_vec(&old)?)?;
    assert_eq!(store.lineage(&p)?.get(&child), Some(&repo));
    assert!(
        store.lineage_list(&selected)?["lineage"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    store.set_parent(&p, &child, Some(&repo))?;
    let confirmed = store.lineage_list(&selected)?;
    let old_parent = confirmed["lineage"][&cid]["parentWorktreeInstanceId"].clone();
    let old_child = confirmed["lineage"][&cid]["worktreeInstanceId"].clone();
    assert_ne!(old_child, row["worktreeInstanceId"]);
    git(&repo, &["worktree", "remove", child.to_str().unwrap()]);
    git(
        &repo,
        &["worktree", "add", child.to_str().unwrap(), "child"],
    );
    assert!(
        store.lineage_list(&selected)?["lineage"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    assert!(store.lineage(&p)?.is_empty());
    store.set_parent(&p, &child, Some(&repo))?;
    let new = store.lineage_list(&selected)?;
    assert_ne!(new["lineage"][&cid]["worktreeInstanceId"], old_child);
    assert_eq!(new["lineage"][&cid]["parentWorktreeInstanceId"], old_parent);
    store.set_parent(&p, &child, None)?;
    assert!(
        store.lineage_list(&selected)?["lineage"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    assert_ne!(
        Store::new(root.join("other-profile")).lineage_store_id()?,
        store.lineage_store_id()?
    );
    store.remove(&repo)?;
    store.add(&repo)?;
    let last = store.lineage_list(&selected)?;
    assert!(last["lineage"].as_object().unwrap().is_empty());
    assert_eq!(initial["installationId"], last["installationId"]);
    Ok(())
}

#[cfg(unix)]
#[test]
fn create_parent_attaches_only_to_the_new_checkout_and_preserves_a_partial_git_success()
-> io::Result<()> {
    use ruca_workspace::lineage::{Checkout, CreateParent, ParentSource};
    use std::{
        collections::{BTreeMap, BTreeSet},
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    let temp = tempdir()?;
    let repo = temp.path().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["commit", "--allow-empty", "-m", "fixture"]);
    let profile = temp.path().join("profile");
    let store = Store::new(profile);
    let p = store.add(&repo)?;
    let reference = store.publish_caller_parent(&p, &p.path, &Checkout::read(&p.path, &p.path)?)?;
    let plan = CreateParent::prepare(&store, &p, &p.path, reference, ParentSource::CwdContext)?;
    let child = store.create_worktree_parented(&p, "topic", None, None, None, Some(&plan))?;
    let selected = |path: &Path| {
        BTreeMap::from([(
            p.path.clone(),
            BTreeSet::from([p.path.clone(), path.to_owned()]),
        )])
    };
    let id = format!("{}::{}", p.runtime_id(), child.path.display());
    let original = store.lineage_list(&selected(&child.path))?;
    assert_eq!(
        original["lineage"][&id]["capture"],
        serde_json::json!({"source":"cwd-context","confidence":"inferred"})
    );
    assert!(
        store
            .create_worktree_parented(&p, "topic", None, None, None, Some(&plan))
            .is_err()
    );
    assert_eq!(original, store.lineage_list(&selected(&child.path))?);

    let parent_ref = store.published_caller_parent(&child.path)?.unwrap();
    let plan = CreateParent::prepare(
        &store,
        &p,
        &child.path,
        parent_ref,
        ParentSource::CwdContext,
    )?;
    let hook = p.path.join(".git/hooks/post-checkout");
    fs::write(
        &hook,
        r#"#!/bin/sh
touch "$PWD/creation-started"
i=0
while test ! -e "$PWD/creation-resume" && test "$i" -lt 180; do i=$((i+1)); sleep .1; done
test -e "$PWD/creation-resume"
"#,
    )?;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700))?;
    let dest = canonical_path(temp.path())?.join("partial");
    thread::scope(|threads| -> io::Result<()> {
        let job = threads.spawn(|| {
            store.create_worktree_parented(&p, "partial", Some(&dest), None, None, Some(&plan))
        });
        let end = Instant::now() + Duration::from_secs(15);
        while !dest.join("creation-started").is_file() {
            assert!(
                Instant::now() < end,
                "Git did not reach the post-checkout barrier"
            );
            thread::sleep(Duration::from_millis(10));
        }
        store.set_archived(&p, &child.path, true)?;
        fs::write(dest.join("creation-resume"), b"preserved")?;
        let err = job.join().unwrap().unwrap_err();
        assert!(
            err.to_string().contains(dest.to_str().unwrap())
                && err.to_string().contains("parent was not recorded")
        );
        Ok(())
    })?;
    store.set_archived(&p, &child.path, false)?;
    assert!(
        store.lineage_list(&selected(&dest))?["lineage"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .create_worktree_parented(&p, "partial", Some(&dest), None, None, Some(&plan))
            .is_err()
    );
    assert_eq!(fs::read(dest.join("creation-resume"))?, b"preserved");
    store.set_parent(&p, &dest, Some(&p.path))?;
    let id = format!("{}::{}", p.runtime_id(), dest.display());
    assert_eq!(
        store.lineage_list(&selected(&dest))?["lineage"][id]["capture"]["source"],
        "explicit-cli-flag"
    );
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn managed_removal_keeps_both_sides_of_a_replacement_and_restores_only_the_bound_instance()
-> io::Result<()> {
    use ruca_workspace::lineage::{Checkout, recovery::Recovery};
    use std::cell::Cell;
    let temp = tempdir()?;
    let root = canonical_path(temp.path())?;
    let repo = root.join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["commit", "--allow-empty", "-m", "fixture"]);
    let store = Store::new(root.join("profile"));
    let p = store.add(&repo)?;
    let child = store.create_worktree(&p, "recoverable", None)?;
    let pin = Checkout::read(&p.path, &child.path)?;
    let reference = store.publish_caller_parent(&p, &child.path, &pin)?;
    let instance = reference.instance_id.parse().unwrap();
    let plan = Recovery::new(
        &p,
        &child.path,
        "recoverable",
        instance,
        store.grant_repo_settings(&p)?,
        &child,
        pin,
    )?;
    let count = Cell::new(0);
    let interruption = plan
        .detach(&store, None, || {
            count.set(count.get() + 1);
            if count.get() == 2 {
                let status = plan.describe(&store)?;
                let saved = Path::new(status["retainedCheckout"].as_str().unwrap());
                fs::write(saved.join("original-change"), b"concurrent owner bytes")?;
                fs::create_dir(&child.path)?;
                fs::write(child.path.join("replacement"), b"other writer")?;
                return Err(io::Error::other("fixture intervened"));
            }
            Ok(())
        })
        .unwrap_err();
    assert_eq!(count.get(), 2, "{interruption}");
    let retained = Recovery::read(&store, instance)?;
    let status = retained.describe(&store)?;
    assert_eq!(status["catalogStillOwnsInstance"], true);
    assert_eq!(status["retainedCheckoutPresent"], true);
    assert_eq!(fs::read(child.path.join("replacement"))?, b"other writer");
    assert!(retained.restore_interrupted(&store).is_err());
    fs::rename(&child.path, root.join("fixture-replacement"))?;
    retained.restore_interrupted(&store)?;
    assert_eq!(
        fs::read(child.path.join("original-change"))?,
        b"concurrent owner bytes"
    );
    assert_eq!(store.published_caller_parent(&child.path)?, Some(reference));
    fs::remove_file(child.path.join("original-change"))?;
    plan.detach(&store, None, || Ok(()))?;
    let status = retained.describe(&store)?;
    assert_eq!(status["catalogStillOwnsInstance"], false);
    assert_eq!(status["retainedGitDirectoryPresent"], true);
    assert!(!child.path.try_exists()? && retained.restore_interrupted(&store).is_err());
    git(&repo, &["show-ref", "--verify", "refs/heads/recoverable"]);
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn removal_lock_recovery_distinguishes_new_git_writers_and_retries_a_changed_head() -> io::Result<()>
{
    use cap_std::{ambient_authority, fs::Dir};
    use ruca_workspace::lineage::{Checkout, recovery::Recovery};
    let temp = tempdir()?;
    let root = canonical_path(temp.path())?;
    let repo = root.join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["commit", "--allow-empty", "-m", "fixture"]);
    let store = Store::new(root.join("profile"));
    let project = store.add(&repo)?;
    let child = store.create_worktree(&project, "candidate", None)?;
    let pin = Checkout::read(&project.path, &child.path)?;
    let instance = store
        .publish_caller_parent(&project, &child.path, &pin)?
        .instance_id
        .parse()
        .unwrap();
    let plan = |w: &ruca_workspace::Workspace| {
        Recovery::new(
            &project,
            &child.path,
            "candidate",
            instance,
            store.grant_repo_settings(&project)?,
            w,
            pin.clone(),
        )
    };
    let first = plan(&child)?;
    let common = repo.join(".git");
    let admin = common.join("worktrees/candidate");
    let refs = Dir::open_ambient_dir(common.join("refs/heads"), ambient_authority())?;
    let administration = Dir::open_ambient_dir(&admin, ambient_authority())?;
    let held = first.acquire_git_locks(&store, &refs, &administration)?;
    assert!(held.owns_names()? && first.restore_interrupted(&store).is_err());
    let private = common
        .join("ruca-removed-worktrees")
        .join(format!(".locks-{instance}"));
    // Process death may leave a verified lock between its exclusive move and private unlink.
    fs::rename(admin.join("HEAD.lock"), private.join("released-HEAD"))?;
    let index = admin.join("index.lock");
    fs::remove_file(&index)?;
    fs::write(&index, b"new writer")?;
    drop(held);
    first.restore_interrupted(&store)?;
    assert!(!admin.join("HEAD.lock").try_exists()? && !private.join("released-HEAD").try_exists()?);
    assert!(!common.join("refs/heads/candidate.lock").try_exists()?);
    assert_eq!(fs::read(&index)?, b"new writer");
    assert_eq!(first.describe(&store)?["gitLocks"]["index"], "otherWriter");
    fs::remove_file(index)?;
    git(
        &child.path,
        &[
            "commit",
            "--allow-empty",
            "-m",
            "owner advances after failed attempt",
        ],
    );
    let current = store
        .workspaces(&project, false)?
        .into_iter()
        .find(|w| w.path == child.path)
        .unwrap();
    assert_ne!(current.head, child.head);
    let second = plan(&current)?;
    let held = second.acquire_git_locks(&store, &refs, &administration)?;
    assert!(held.owns_names()?);
    assert_eq!(
        Recovery::read(&store, instance)?.describe(&store)?["head"],
        current.head.unwrap()
    );
    drop(held);
    Ok(())
}
