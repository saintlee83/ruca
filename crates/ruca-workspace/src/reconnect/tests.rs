use super::*;
use std::{fs, process::Command};

#[test]
fn the_same_project_keeps_its_name_selection_and_notes() -> io::Result<()> {
    for kind in [ProjectKind::Git, ProjectKind::Folder] {
        let parent = tempfile::tempdir()?;
        let root = canonical_path(parent.path())?;
        let store = Store::new(root.join("profile"));
        let old = root.join("원본");
        let new = root.join("relocated workspace");
        fs::create_dir(&old)?;
        if kind == ProjectKind::Git {
            assert!(
                Command::new("git")
                    .arg("init")
                    .arg("-q")
                    .arg(&old)
                    .status()?
                    .success()
            );
        }
        let project = store.add(&old)?;
        assert_eq!(project.kind, kind);
        let project = store.rename_project(&old, "Notes")?;
        let workspace = store.workspaces(&project, false)?.remove(0);
        store.save_workspace_notes(&project, &workspace, "", "still here".into())?;
        store.select_workspace(&project, &workspace)?;
        let id = store.catalog()?.folder_id(&project);
        let path = old.canonicalize()?;
        fs::rename(&old, &new)?;
        let review = store.review_reconnect(&project, &new)?;
        let request: Reconnect = serde_json::from_slice(&serde_json::to_vec(&review)?)?;
        assert!(!request.completed(&store)?);
        let error: io::Result<()> = request.commit(&store, |_, _| Err(invalid("busy chat")));
        assert!(error.is_err());
        assert_eq!(store.list()?, std::slice::from_ref(&project));
        request.commit(&store, |paths, repair| {
            repair()?;
            assert_eq!(paths[0].from, path);
            assert_eq!(paths[0].to, new.canonicalize()?);
            Ok(())
        })?;
        assert!(request.completed(&store)?);
        assert!(review.commit(&store, |_, _| Ok(())).is_err());
        let moved = store.get(&new)?;
        assert_eq!(moved.name, "Notes");
        assert_eq!(store.selected_workspace()?.1.path, new);
        assert_eq!(store.project_metadata(&moved)?[&new].comment, "still here");
        if kind == ProjectKind::Folder {
            assert_eq!(store.catalog()?.folder_id(&moved), id);
        }

        fs::rename(&new, &old)?;
        store
            .review_reconnect(&moved, &old)?
            .commit(&store, |_, _| Ok(()))?;
        fs::rename(&old, &new)?;
        assert!(
            review
                .commit::<()>(&store, |_, _| panic!("replayed approval"))
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn a_copy_a_new_registration_or_either_path_changing_cancels_the_move() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = canonical_path(tmp.path())?;
    let store = Store::new(root.join("profile"));
    let old = root.join("old");
    let moved = root.join("new");
    let other = root.join("another");
    fs::create_dir(&old)?;
    fs::create_dir(&other)?;
    let p = store.add_as(&old, ProjectKind::Folder)?;
    fs::rename(&old, &moved)?;
    assert!(store.review_reconnect(&p, &other).is_err());
    let request = store.review_reconnect(&p, &moved)?;
    fs::create_dir(&old)?;
    assert!(
        request
            .commit::<()>(&store, |_, _| panic!("old path returned"))
            .is_err()
    );
    fs::rename(&old, root.join("unrelated"))?;
    fs::rename(&moved, root.join("back"))?;
    fs::rename(&other, &moved)?;
    assert!(
        request
            .commit::<()>(&store, |_, _| panic!("target replaced"))
            .is_err()
    );
    fs::rename(&moved, &other)?;
    fs::rename(root.join("back"), &moved)?;
    store.add_as(&moved, ProjectKind::Folder)?;
    assert!(
        request
            .commit::<()>(&store, |_, _| panic!("already registered"))
            .is_err()
    );
    assert_eq!(store.list()?.len(), 2);
    Ok(())
}

#[test]
fn an_older_registration_must_be_observed_before_it_can_move() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = canonical_path(tmp.path())?;
    let store = Store::new(root.join("profile"));
    let from = root.join("before");
    let to = root.join("after");
    fs::create_dir(&from)?;
    let project = store.add_as(&from, ProjectKind::Folder)?;
    store.change_catalog(|c| {
        c.repo_settings.clear();
        Ok(())
    })?;
    fs::rename(&from, &to)?;
    assert!(store.review_reconnect(&project, &to).is_err());
    fs::rename(&to, &from)?;
    store.remember_project_directory(&project, std::iter::empty())?;
    let snap = fs::read(store.profile_dir().join("projects.json"))?;
    store.remember_project_directory(&project, std::iter::empty())?;
    assert_eq!(fs::read(store.profile_dir().join("projects.json"))?, snap);
    fs::rename(&from, &to)?;
    store.review_reconnect(&project, &to)?;
    Ok(())
}

#[test]
fn a_folder_replaced_during_the_history_write_never_becomes_the_project() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = canonical_path(tmp.path())?;
    let store = Store::new(root.join("profile"));
    let from = root.join("old");
    let to = root.join("new");
    fs::create_dir(&from)?;
    let p = store.add_as(&from, ProjectKind::Folder)?;
    fs::rename(&from, &to)?;
    let plan = store.review_reconnect(&p, &to)?;
    assert!(
        plan.commit(&store, |_, _| {
            fs::rename(&to, root.join("elsewhere"))?;
            fs::create_dir(&to)
        })
        .is_err()
    );
    assert_eq!(store.list()?, std::slice::from_ref(&p));
    fs::rename(&to, &from)?;
    fs::rename(root.join("elsewhere"), &to)?;
    assert!(plan.commit(&store, |_, _| Ok(())).is_err());
    assert_eq!(store.list()?, [p]);
    Ok(())
}

#[test]
fn an_old_git_write_or_a_redirected_worktree_prevents_reconnection() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = canonical_path(tmp.path())?;
    let store = Store::new(root.join("profile"));
    let from = root.join("work");
    let to = root.join("new");
    let other = root.join("different");
    fs::create_dir(&from)?;
    fs::create_dir(&other)?;
    assert!(
        Command::new("git")
            .arg("init")
            .arg("-q")
            .arg(&from)
            .status()?
            .success()
    );
    let project = store.add(&from)?;
    let writing = crate::index::activity::begin_in(store.profile_dir(), &from)?;
    fs::rename(&from, &to)?;
    let plan = store.review_reconnect(&project, &to)?;
    assert!(
        plan.commit::<()>(&store, |_, _| panic!("the old Git writer is still active"))
            .is_err()
    );
    drop(writing);
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&to)
            .args(["config", "core.worktree"])
            .arg(&other)
            .status()?
            .success()
    );
    assert!(store.review_reconnect(&project, &to).is_err());
    assert!(
        plan.commit::<()>(&store, |_, _| panic!("redirected workspace"))
            .is_err()
    );
    assert_eq!(store.list()?, [project]);
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod archives {
    use super::*;
    use crate::Workspace;

    fn fixture(root: &Path) -> io::Result<(Store, Project, Workspace)> {
        let repo = root.join("original");
        fs::create_dir(&repo)?;
        let git = |args: &[&str]| -> io::Result<()> {
            let out = Command::new("git")
                .current_dir(&repo)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_ALLOW_PROTOCOL", "file")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_CONFIG_COUNT")
                .env_remove("GIT_CONFIG_PARAMETERS")
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=test@example.invalid",
                ])
                .args(args)
                .output()?;
            assert!(out.status.success(), "{args:?} {out:?}");
            Ok(())
        };
        git(&["init", "-q", "-b", "main"])?;
        fs::write(repo.join("note"), "tracked text")?;
        git(&["add", "note"])?;
        git(&["commit", "-qm", "base"])?;
        let store = Store::new(root.join("profile"));
        let project = store.add(&repo)?;
        let topic = store.create_worktree(&project, "topic", None)?;
        assert_eq!(topic.path, root.join("profile/worktrees/original/topic"));
        Ok((store, project, topic))
    }

    fn rename(store: &Store, project: &Project, live: &[&Path]) -> io::Result<Project> {
        let new = project.path.with_file_name("renamed");
        fs::rename(&project.path, &new)?;
        let plan = store.review_reconnect(project, &new)?;
        // Only physically present external checkouts need a new forward pointer.
        let linked = plan.linked();
        let files = plan.connection_files();
        assert_eq!(linked.len(), live.len());
        assert_eq!(files.len(), live.len());
        for &path in live {
            assert!(linked.contains(&(path, path)));
            assert!(files.contains(&path.join(".git")));
        }
        plan.commit(store, |paths, repair| {
            assert_eq!(paths.len(), 1);
            repair()
        })?;
        assert!(plan.completed(store)?);
        store.get(&new)
    }

    enum Scan {
        Refreshed,
        Delayed,
        None,
    }

    fn restore_after_rename(scan: Scan) -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let (store, project, topic) = fixture(&canonical_path(temp.path())?)?;
        let (active, hidden, _) = store.checkouts(&project)?;
        assert!(active.contains(&topic));
        if !matches!(scan, Scan::Delayed) {
            store.remember_project_directory(&project, active.iter().chain(&hidden))?;
        }
        store.archive_checkout(&project, &topic.path, topic.head.as_deref().unwrap())?;
        assert!(!topic.path.try_exists()?);

        let live = match scan {
            Scan::Refreshed => {
                // The synthetic archive must not prevent recording a newly discovered checkout.
                let fresh = store.create_worktree(&project, "later", None)?;
                let (active, hidden, left) = store.checkouts(&project)?;
                assert!(active.contains(&fresh));
                assert_eq!(hidden, std::slice::from_ref(&topic));
                assert!(left.missing.is_empty());
                store.remember_project_directory(&project, active.iter().chain(&hidden))?;
                vec![fresh.path]
            }
            Scan::Delayed => {
                // The first listing reached the recorder only after Git removed the checkout.
                store.remember_project_directory(&project, active.iter().chain(&hidden))?;
                vec![]
            }
            Scan::None => vec![], // The user renamed the project before the next scan.
        };

        let links: Vec<_> = live.iter().map(PathBuf::as_path).collect();
        let moved = rename(&store, &project, &links)?;
        let reopened = Store::new(store.profile_dir().to_owned());
        assert_eq!(
            reopened.workspaces(&moved, true)?,
            std::slice::from_ref(&topic)
        );
        assert!(reopened.manages_worktree(&moved, &topic.path)?);
        assert_eq!(
            reopened.checkout_archive_status(&moved, &topic.path)?["phase"],
            "archived"
        );
        assert_eq!(reopened.restore_checkout(&moved, &topic.path)?, topic);
        assert_eq!(fs::read_to_string(topic.path.join("note"))?, "tracked text");
        assert!(reopened.workspaces(&moved, true)?.is_empty());
        assert!(reopened.workspaces(&moved, false)?.contains(&topic));
        Ok(())
    }

    #[test]
    fn a_synthetic_archive_row_survives_a_project_rename() -> io::Result<()> {
        restore_after_rename(Scan::Refreshed)
    }

    #[test]
    fn a_late_sidebar_scan_cannot_resurrect_the_removed_git_link() -> io::Result<()> {
        restore_after_rename(Scan::Delayed)
    }

    #[test]
    fn an_archive_can_move_before_the_next_sidebar_scan() -> io::Result<()> {
        restore_after_rename(Scan::None)
    }

    #[test]
    fn existing_and_new_default_worktree_roots_remain_managed_after_renaming() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = canonical_path(temp.path())?;
        let (store, project, topic) = fixture(&root)?;
        let hidden = store.create_worktree(&project, "hidden", None)?;
        store.set_archived(&project, &hidden.path, true)?;
        let (active, archived, _) = store.checkouts(&project)?;
        assert!(active.contains(&topic));
        assert_eq!(archived, std::slice::from_ref(&hidden));
        store.remember_project_directory(&project, active.iter().chain(&archived))?;

        let moved = rename(&store, &project, &[&topic.path, &hidden.path])?;
        assert_eq!(
            store.workspaces(&moved, true)?,
            std::slice::from_ref(&hidden)
        );
        assert!(hidden.path.join(".git").is_file());
        Checkout::read(&moved.path, &hidden.path)?;
        let fresh = store.create_worktree(&moved, "fresh", None)?;
        assert_eq!(fresh.path, root.join("profile/worktrees/renamed/fresh"));
        assert!(store.manages_worktree(&moved, &hidden.path)?);
        assert!(!store.manages_worktree(&moved, &root.join("profile/worktrees/other/unrelated"))?);
        for row in [&topic, &fresh] {
            assert!(store.manages_worktree(&moved, &row.path)?);
            store.archive_checkout(&moved, &row.path, row.head.as_deref().unwrap())?;
            assert!(!row.path.try_exists()?);
            assert_eq!(&store.restore_checkout(&moved, &row.path)?, row);
        }
        assert_eq!(store.workspaces(&moved, true)?, [hidden]);
        Ok(())
    }

    #[test]
    fn an_archived_slot_cannot_be_reoccupied_or_redirected_after_review() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = canonical_path(temp.path())?;
        let (store, project, _) = fixture(&root)?;
        let from = &project.path;
        let to = root.join("moved");
        store.set_worktree_folder(from, Some(&from.join(".ruca/trees")))?;
        let inner = store.create_worktree(&project, "inner", None)?;
        store.remember_project_directory(&project, store.workspaces(&project, false)?.iter())?;
        store.archive_checkout(&project, &inner.path, inner.head.as_deref().unwrap())?;
        fs::rename(from, &to)?;
        let parent = to.join(".ruca/trees");
        let dest = parent.join("inner");
        let plan = store.review_reconnect(&project, &to)?;
        assert_eq!(
            plan.archived_moves().collect::<Vec<_>>(),
            [(inner.path.as_path(), dest.as_path())]
        );
        let refuse = || {
            assert!(
                plan.commit::<()>(&store, |_, _| panic!("occupied archive"))
                    .is_err()
            );
            assert_eq!(store.get(from).unwrap(), project);
        };
        fs::write(&dest, "keep")?;
        refuse();
        assert_eq!(fs::read_to_string(&dest)?, "keep");
        fs::rename(&dest, root.join("saved"))?;
        std::os::unix::fs::symlink(root.join("absent"), &dest)?;
        refuse();
        fs::rename(&dest, root.join("link"))?;
        fs::rename(&parent, root.join("original parent"))?;
        fs::create_dir(&parent)?;
        refuse();
        fs::rename(&parent, root.join("replacement"))?;
        fs::rename(root.join("original parent"), &parent)?;
        let paths = plan.session_paths(&store)?;
        assert_eq!(paths.len(), 2);
        let result = plan.commit(&store, |_, repair| {
            fs::write(&dest, "appeared while waiting")?;
            repair()
        });
        assert!(result.is_err());
        assert!(paths[1].check_destination().is_err());
        assert_eq!(fs::read_to_string(&dest)?, "appeared while waiting");
        assert_eq!(store.get(from)?, project);
        Ok(())
    }

    #[test]
    fn a_partial_archive_or_changed_reservation_blocks_reconnection() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = canonical_path(temp.path())?;
        let (store, project, topic) = fixture(&root)?;
        store.archive_checkout(&project, &topic.path, topic.head.as_deref().unwrap())?;
        let to = root.join("another");
        fs::rename(&project.path, &to)?;
        let plan = store.review_reconnect(&project, &to)?;
        for phase in ["Archiving", "Restoring", "Archived"] {
            store.change_catalog(|c| {
                let entry = c
                    .checkout_archives
                    .get_mut(&project.path)
                    .unwrap()
                    .get_mut(&topic.path)
                    .unwrap();
                let mut data = serde_json::to_value(&*entry)?;
                data["phase"] = serde_json::json!(phase);
                data["operation"] = serde_json::json!(Uuid::new_v4());
                *entry = serde_json::from_value(data)?;
                Ok(())
            })?;
            assert!(plan.session_paths(&store).is_err());
            assert_eq!(
                store.review_reconnect(&project, &to).is_ok(),
                phase == "Archived"
            );
        }
        Ok(())
    }

    #[test]
    fn a_restored_worktree_is_a_live_checkout_even_before_scanning_again() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = canonical_path(temp.path())?;
        let (store, project, topic) = fixture(&root)?;
        store.remember_project_directory(&project, store.workspaces(&project, false)?.iter())?;
        store.archive_checkout(&project, &topic.path, topic.head.as_deref().unwrap())?;
        store.restore_checkout(&project, &topic.path)?;
        let moved = rename(&store, &project, &[&topic.path])?;
        assert_eq!(
            store.checkout_archive_status(&moved, &topic.path)?["phase"],
            "restored"
        );
        Checkout::read(&moved.path, &topic.path)?;
        Ok(())
    }
}
