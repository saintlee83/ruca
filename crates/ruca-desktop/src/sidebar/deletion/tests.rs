//! Over a real temporary repository. No terminal or agent is started.
use super::super::force_delete::tests::{Window, press, record_run, says, until, window};
use super::*;
use std::fs;

fn ask(h: &mut Window, path: &Path) -> io::Result<()> {
    let app = h.state_mut();
    let project = app.project.clone().unwrap();
    let plan = app.store.preview_removal(&project, path)?;
    app.prompt = Some(Prompt::Delete(plan, None));
    h.run_steps(3);
    Ok(())
}

#[test]
fn an_agent_outside_the_tabs_stops_an_ordinary_deletion() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    record_run(&root.path().join("state"), &topic.path)?;
    ask(&mut h, &topic.path)?;
    press(&mut h, "Delete worktree");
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
    app.delete_worktree(&ctx, plan, None)?;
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
        Ok(plan)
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
    let Some(Prompt::Delete(plan, _)) = &h.state().prompt else {
        panic!("{:?}", h.state().error)
    };
    assert_eq!(plan.workspace.path, project.path);
    Ok(())
}
