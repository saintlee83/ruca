//! Over a real temporary repository. No terminal or agent is started.
use super::super::force_delete::tests::{
    Window, git, press, record_run, says, submodule, until, window,
};
use super::*;
use std::fs;

fn ask(h: &mut Window, path: &Path) -> io::Result<()> {
    let ctx = h.ctx.clone();
    h.state_mut().look_before_deleting(&ctx, path.to_owned());
    comes_back(h);
    Ok(())
}

/// The dialog opens, or opens again.
fn comes_back(h: &mut Window) {
    until(h, |h| h.state().prompt.is_some());
}

/// A worktree of the project, nested under another.
fn nested(h: &Window, name: &str, parent: &Path) -> io::Result<PathBuf> {
    let app = h.state();
    let project = app.project.clone().unwrap();
    let at = parent.with_file_name(name);
    let made = app.store.create_worktree(&project, name, Some(&at))?;
    app.store.set_parent(&project, &made.path, Some(parent))?;
    Ok(made.path)
}

/// Makes a commit on no branch, and goes back to the branch. One with the same message in the
/// same second would be the same commit.
fn wander(path: &Path, message: &str) -> io::Result<()> {
    git(path, &["checkout", "-q", "--detach"])?;
    git(path, &["commit", "-q", "--allow-empty", "-m", message])?;
    git(path, &["checkout", "-q", "-"])
}

#[test]
fn an_agent_outside_the_tabs_stops_an_ordinary_deletion() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    record_run(&root.path().join("state"), &topic.path)?;
    ask(&mut h, &topic.path)?;
    press(&mut h, "Delete");
    until(&mut h, |h| h.state().deletion.is_none());
    assert!(topic.path.join("readme").exists());
    let notice = &h.state().card_notices[&topic.path];
    assert!(notice.contains("still running in it"), "{notice}");
    Ok(())
}

#[test]
fn delete_all_says_how_many_go_and_checks_each_for_a_running_agent() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let app = h.state_mut();
    let project = app.project.clone().unwrap();
    let mut parent = topic.path.clone();
    for name in ["child", "grandchild"] {
        let made = app
            .store
            .create_worktree(&project, name, Some(&root.path().join(name)))?;
        app.store.set_parent(&project, &made.path, Some(&parent))?;
        parent = made.path;
    }
    app.next = Some(Navigation::Refresh);
    until(&mut h, |h| !h.state().busy());
    ask(&mut h, &topic.path)?;
    assert!(says(&h, "2 workspaces are nested under it."));
    assert!(says(
        &h,
        "Delete all also removes 2 child workspaces from disk."
    ));
    record_run(&root.path().join("state"), &parent)?;
    press(&mut h, "Delete all");
    until(&mut h, |h| h.state().deletion.is_none());
    for name in ["topic", "child", "grandchild"] {
        assert!(root.path().join(name).join("readme").exists(), "{name}");
    }
    assert!(h.state().card_notices[&topic.path].contains("still running in it"));
    Ok(())
}

#[test]
fn a_window_asked_to_close_waits_for_the_deletion_and_then_closes() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let ctx = egui::Context::default();
    let app = h.state_mut();
    let project = app.project.clone().unwrap();
    let plan = app.store.preview_removal(&project, &topic.path)?;
    let key = topic.path.to_str().unwrap().to_owned();
    app.saved.workspaces.insert(key.clone(), Default::default());
    app.delete_worktree(&ctx, plan, None, Default::default())?;
    // Nothing goes there meanwhile.
    assert!(app.vanishes(&topic.path));
    app.next = Some(Navigation::Close);
    app.finish_navigation(&ctx);
    assert!(matches!(app.next, Some(Navigation::Close)));
    app.finish_deletion();
    assert!(!topic.path.exists());
    // Nor does the last save keep its tabs.
    assert!(!app.saved.workspaces.contains_key(&key));
    Ok(())
}

#[test]
fn a_late_look_asks_only_in_its_own_project_and_the_last_worktree_chosen_wins() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let project = app.project.clone().unwrap();
    let plan = app.store.preview_removal(&project, &topic.path)?;
    fs::create_dir(root.path().join("notes"))?;
    let notes = app.store.add(&root.path().join("notes"))?;
    let (answer, waits) = std::sync::mpsc::channel::<()>();
    let look = Job::start(&ctx, move || {
        let _ = waits.recv();
        Ok((plan, Default::default()))
    });
    app.removal = Some((project.clone(), look));
    // The window goes on meanwhile, also to another project.
    app.select_project(Some(notes), None);
    h.run_steps(3);
    assert!(h.state().removal.is_some() && h.state().prompt.is_none());
    answer.send(()).unwrap();
    until(&mut h, |h| h.state().removal.is_none());
    assert!(h.state().prompt.is_none());

    let app = h.state_mut();
    app.select_project(Some(project.clone()), None);
    app.look_before_deleting(&ctx, topic.path);
    app.look_before_deleting(&ctx, project.path.clone());
    until(&mut h, |h| h.state().removal.is_none());
    let Some(Prompt::Delete(plan, ..)) = &h.state().prompt else {
        panic!("{:?}", h.state().error)
    };
    assert_eq!(plan.workspace.path, project.path);
    Ok(())
}

#[test]
fn the_open_workspace_stays_as_it_was_when_refused_and_goes_when_not() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let path = &topic.path;
    h.state_mut().next = Some(Navigation::Workspace(path.clone()));
    h.run_steps(4);
    h.state_mut().next = Some(Navigation::File("readme".into()));
    h.run_steps(4);
    ask(&mut h, path)?;
    std::fs::write(path.join("late"), "after the dialog looked")?;
    press(&mut h, "Delete");
    until(&mut h, |h| h.state().deletion.is_none());
    let app = h.state();
    assert!(app.card_notices[path].contains("it changed since it was chosen"));
    assert_eq!(app.workspace.as_ref(), Some(path));
    assert_eq!(app.explorer.as_ref().unwrap().documents[0].text, "hi");
    let file = |tab: &Tab| matches!(tab, Tab::File(name) if name == Path::new("readme"));
    assert!(app.benches[path].list.iter().any(file));
    // The dialog says what is there now.
    comes_back(&mut h);
    assert!(says(&h, "it changed since it was chosen") && says(&h, "It holds uncommitted"));
    h.key_press(Key::Escape);
    h.run_steps(2);

    std::fs::remove_file(path.join("late"))?;
    // Windows moves a folder only when nobody keeps it. A Git that reads it soon ends.
    let aside = root.path().join("aside");
    until(&mut h, |_| {
        let _ = std::fs::rename(path, &aside);
        std::fs::rename(&aside, path).is_ok()
    });
    assert_eq!(h.state().workspace.as_ref(), Some(path));
    ask(&mut h, path)?;
    press(&mut h, "Delete");
    until(&mut h, |h| h.state().deletion.is_none());
    assert_eq!(h.state().card_notices.get(path), None);
    assert!(!path.exists());
    until(&mut h, |h| {
        h.state().workspace.as_ref().is_some_and(|w| w != path)
    });
    Ok(())
}

#[test]
fn the_terminals_of_a_deleted_workspace_stop_first_only_where_they_keep_its_folder()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let path = &topic.path;
    let id = record_run(&root.path().join("state"), path)?;
    let folder = root.path().join(format!("state/sessions/{id}"));
    let owner = std::fs::File::open(folder.join("owner.lock"))?;
    owner.try_lock().map_err(io::Error::other)?;
    let db = rusqlite::Connection::open(folder.join("session.sqlite3")).unwrap();
    db.execute("UPDATE session SET stop=0", []).unwrap();
    h.state_mut().next = Some(Navigation::Workspace(path.clone()));
    h.run_steps(4);
    assert_eq!(h.state().held_in(path).terminals, [id]);
    // Stands in for the program that owns the terminal. Tells whether the files were there.
    let file = path.join("readme");
    let program = std::thread::spawn(move || {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(90);
        while std::time::Instant::now() < until {
            let asked = "SELECT stop FROM session";
            if db.query_row(asked, [], |row| row.get(0)).unwrap() {
                let there = file.exists();
                db.execute("UPDATE session SET state='stopped'", [])
                    .unwrap();
                return Some(there);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        None
    });
    ask(&mut h, path)?;
    assert!(says(&h, "1 open terminal in it will be stopped."));
    press(&mut h, "Delete");
    until(&mut h, |h| h.state().deletion.is_none());
    assert_eq!(h.state().card_notices.get(path), None);
    assert_eq!(program.join().unwrap(), Some(cfg!(windows)));
    Ok(())
}

#[test]
fn delete_all_takes_only_the_workspaces_it_showed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let child = nested(&h, "child", &topic.path)?;
    ask(&mut h, &topic.path)?;
    assert!(says(&h, child.to_str().unwrap()));
    // Made since, two levels down.
    let late = nested(&h, "late", &child)?;
    press(&mut h, "Delete all");
    until(&mut h, |h| h.state().deletion.is_none());
    comes_back(&mut h);
    let all = [&topic.path, &child, &late];
    assert!(all.iter().all(|path| path.join("readme").is_file()));
    assert!(says(&h, "are not the ones you confirmed any more"));
    assert!(says(&h, "2 workspaces are nested under it."));
    assert!(says(&h, late.to_str().unwrap()));

    // Nor does it detach one that was not shown.
    let another = nested(&h, "another", &topic.path)?;
    press(&mut h, "Detach and keep child workspaces");
    until(&mut h, |h| h.state().deletion.is_none());
    comes_back(&mut h);
    let project = h.state().project.clone().unwrap();
    let lineage = h.state().store.lineage(&project)?;
    assert!(topic.path.exists() && lineage.contains_key(&child) && lineage.contains_key(&another));

    press(&mut h, "Delete all");
    until(&mut h, |h| h.state().deletion.is_none());
    assert_eq!(h.state().card_notices.get(&topic.path), None);
    assert!(all.iter().all(|path| !path.join("readme").exists()) && !another.exists());
    Ok(())
}

#[test]
fn commits_that_only_a_workspace_s_own_log_has_are_named_before_they_go() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let path = &topic.path;
    let child = nested(&h, "child", path)?;
    wander(path, "first")?;
    wander(&child, "first")?;
    let one = "1 commit is only in its own log";
    let of_child = |what: &str| format!("{}: {what} only in its own log", child.display());
    ask(&mut h, path)?;
    assert!(says(&h, &of_child("1 commit is")));
    wander(&child, "second")?;
    press(&mut h, "Delete all");
    until(&mut h, |h| h.state().deletion.is_none());
    comes_back(&mut h);
    assert!(path.join("readme").is_file() && child.join("readme").is_file());
    assert!(says(&h, &of_child("2 commits are")));
    h.key_press(Key::Escape);
    h.run_steps(2);

    // Alone, and with work in it.
    let project = h.state().project.clone().unwrap();
    h.state().store.set_parent(&project, &child, None)?;
    ask(&mut h, path)?;
    assert!(says(&h, one));
    wander(path, "second")?;
    press(&mut h, "Delete");
    until(&mut h, |h| h.state().deletion.is_none());
    comes_back(&mut h);
    assert!(path.join("readme").is_file() && says(&h, "2 commits are only in its own log"));
    h.key_press(Key::Escape);
    h.run_steps(2);
    fs::write(path.join("work"), "x")?;
    ask(&mut h, path)?;
    until(&mut h, |h| says(h, "Force delete removes this for good:"));
    assert!(says(&h, "•  2 commits are only in its own log"));
    h.key_press(Key::Escape);
    h.run_steps(2);
    fs::remove_file(path.join("work"))?;
    ask(&mut h, path)?;
    press(&mut h, "Delete");
    until(&mut h, |h| h.state().deletion.is_none());
    assert!(!path.join("readme").exists());
    Ok(())
}

#[test]
fn a_submodule_that_goes_is_named_and_must_still_be_the_one_shown() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let child = nested(&h, "child", &topic.path)?;
    submodule(root.path(), &child)?;
    ask(&mut h, &topic.path)?;
    let named = "1 submodule goes with it, Git data included: lib.";
    let of_child = format!("{}: {named}", child.display());
    assert!(says(&h, &of_child) && says(&h, "Delete all also removes"));
    h.state_mut().prompt = None;

    ask(&mut h, &child)?;
    assert!(says(&h, named));
    // Work that came after the question.
    fs::write(child.join("lib/late"), "mine")?;
    press(&mut h, "Delete");
    until(&mut h, |h| h.state().deletion.is_none());
    assert!(child.join("lib/late").exists());
    comes_back(&mut h);
    assert!(says(&h, "Its submodule lib holds work that is only here."));
    h.state_mut().prompt = None;

    fs::remove_file(child.join("lib/late"))?;
    ask(&mut h, &child)?;
    press(&mut h, "Delete");
    until(&mut h, |h| h.state().deletion.is_none());
    assert!(!child.exists() && topic.path.exists());
    Ok(())
}
