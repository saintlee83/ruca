use crate::{
    Desktop,
    tests::{project_saved, window},
};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::Project;
use std::{fs, io, path::Path, process::Command};

fn repository(h: &mut Harness<'_, Desktop>, root: &Path) -> io::Result<Project> {
    let folder = root.join("repo");
    fs::create_dir(&folder)?;
    let git = |args: &[&str]| Command::new("git").current_dir(&folder).args(args).status();
    assert!(git(&["init", "-q", "-b", "main"])?.success());
    let project = h.state().store.add(&folder)?;
    h.state_mut().projects.push(project.clone());
    Ok(project)
}

fn open(h: &mut Harness<'_, Desktop>, project: &Project) {
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, None);
    h.state_mut().open_project_page(&ctx, project.clone());
    h.run_steps(3);
}

fn typed(h: &mut Harness<'_, Desktop>, folder: &str) {
    h.state_mut().settings_project.as_mut().unwrap().location = folder.into();
    h.run_steps(2);
}

#[test]
fn the_page_shows_where_worktrees_will_go_and_saves_what_is_typed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = repository(&mut h, root.path())?;
    let store = h.state().store.clone();
    let chosen = || store.repo_settings(&project.path).unwrap().worktree_folder;
    open(&mut h, &project);
    h.get_by_label("Worktree location");
    assert!(h.query_by_label("Use global").is_none());
    typed(&mut h, "../trees");
    let shown = |place: &Path| {
        let place = place.join("repo").join("<branch>");
        format!("New worktrees go to {}", place.display())
    };
    h.get_by_label(&shown(&project.path.with_file_name("trees")));
    assert_eq!(chosen(), None);
    h.get_by_label("Save").click();
    project_saved(&mut h);
    assert_eq!(h.state().error, None);
    assert_eq!(chosen().as_deref(), Some(Path::new("../trees")));

    // A folder that is refused stays in the field, and the setting as it was.
    typed(&mut h, "..");
    h.get_by_label("Save").click();
    project_saved(&mut h);
    let said = h.state_mut().error.take().unwrap_or_default();
    assert!(said.contains("which is a repository"), "{said}");
    assert_eq!(chosen().as_deref(), Some(Path::new("../trees")));
    let page = h.state().settings_project.as_ref().unwrap();
    assert_eq!(page.location, "..");

    h.get_by_label("Use global").click();
    h.run_steps(2);
    h.get_by_label("Save").click();
    project_saved(&mut h);
    assert_eq!(h.state().error, None);
    assert_eq!(chosen(), None);

    // As a shell reads it.
    typed(&mut h, "~");
    h.get_by_label(&shown(&std::env::home_dir().unwrap()));
    Ok(())
}

#[test]
fn a_page_saved_for_another_reason_keeps_a_folder_chosen_elsewhere() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = repository(&mut h, root.path())?;
    let store = h.state().store.clone();
    open(&mut h, &project);
    // Such as with the CLI, or in another window.
    store.set_worktree_folder(&project.path, Some(Path::new("trees")))?;
    h.state_mut().settings_project.as_mut().unwrap().name = "Renamed".into();
    h.get_by_label("Close settings").click();
    project_saved(&mut h);
    assert_eq!(h.state().error, None);
    assert_eq!(store.get(&project.path)?.name, "Renamed");
    let chosen = store.repo_settings(&project.path)?.worktree_folder;
    assert_eq!(chosen.as_deref(), Some(Path::new("trees")));
    open(&mut h, &project);
    let page = h.state().settings_project.as_ref().unwrap();
    assert_eq!(page.location, "trees");
    Ok(())
}
