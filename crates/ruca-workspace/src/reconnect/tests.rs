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
