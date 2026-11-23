use std::{fs, io, path::Path, process::Command, thread};

use orca_workspace::{ProjectKind, Store, canonical_path, create_worktree, workspaces};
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
    assert_eq!(fs::read(sentinel)?, b"keep");
    assert_eq!(workspaces(&project)?, rows);
    Ok(())
}

#[test]
fn change_views_distinguish_index_and_working_tree_and_bound_large_patches() -> io::Result<()> {
    use orca_workspace::{ChangeView, read_changes};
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
