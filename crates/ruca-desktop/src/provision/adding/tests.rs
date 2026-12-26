use super::*;
use crate::{Navigation, provision::tests, tests::window};
use egui_kittest::kittest::Queryable;
use std::fs;

fn repository(at: &Path) -> io::Result<()> {
    let made = std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(at)
        .status()?;
    assert!(made.success());
    Ok(())
}

#[test]
fn several_folders_are_added_on_their_own_and_the_result_names_each() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let [known, plain, gone, new, second] =
        ["known", "plain", "gone", "새 프로젝트", "second"].map(|name| root.path().join(name));
    for folder in [&known, &new, &second] {
        repository(folder)?;
    }
    fs::create_dir(&plain)?;
    h.state().store.add(&known)?;
    let ctx = h.ctx.clone();
    let folders = [&gone, &plain, &known, &new, &second].map(PathBuf::clone);
    // Dropped on the sidebar, a file among them is no folder to add.
    let note = root.path().join("project/notes");
    let at = egui::Event::PointerMoved(egui::pos2(100.0, 400.0));
    h.input_mut().events.push(at);
    for path in folders[1..].iter().chain([&note]) {
        h.input_mut().dropped_files.push(egui::DroppedFile {
            path: Some(path.clone()),
            ..Default::default()
        });
    }
    h.run_steps(2);
    tests::until(&mut h, |app| app.adding.jobs.is_empty());
    h.get_by_label("Added 2 of 4 folders");
    for text in [
        "Not added",
        "Not a Git repository. Add it on its own to open it as a folder.",
        "In the list already",
        "Added",
    ] {
        h.get_by_label(text);
    }
    for path in &folders[1..] {
        // That of the open project can be behind the dialog too.
        let shown = h.query_all_by_label(&path.display().to_string()).count();
        assert!(shown > 0, "{}", path.display());
    }
    // The first new one is open behind the result.
    let app = h.state();
    assert_eq!(app.project.as_ref().unwrap().name, "새 프로젝트");
    assert_eq!((app.projects.len(), &app.error), (4, &None));
    tests::press(&mut h, "Done");
    assert!(h.state().adding.outcome.is_none());
    h.run_steps(1);
    assert!(h.query_by_label("Not added").is_none());

    // The next result waits for the dialog that is open, and Escape closes it.
    h.state_mut().open_project_step(crate::AddStep::Clone);
    h.state_mut().add_projects(&ctx, folders.into());
    tests::until(&mut h, |app| app.adding.jobs.is_empty());
    assert!(h.query_by_label("Added 0 of 5 folders").is_none());
    h.state_mut().form = None;
    h.run_steps(2);
    h.get_by_label("Added 0 of 5 folders");
    h.get_by_label("There is no such folder.");
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(h.state().adding.outcome.is_none());
    assert_eq!(h.state().projects.len(), 4);
    Ok(())
}

#[test]
fn folders_that_were_all_added_need_no_dialog_and_one_alone_says_why_not() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let folders = ["one", "two"].map(|name| root.path().join(name));
    for folder in &folders {
        repository(folder)?;
    }
    let ctx = h.ctx.clone();
    h.state_mut().add_projects(&ctx, folders.into());
    tests::until(&mut h, |app| app.adding.jobs.is_empty());
    assert!(h.state().adding.outcome.is_none());
    assert_eq!(toast::said(&ctx), ["Added one, two"]);
    assert_eq!(h.state().project.as_ref().unwrap().name, "one");

    h.state_mut().next = Some(Navigation::AddProject(root.path().join("gone")));
    h.run_steps(2);
    tests::until(&mut h, |app| app.adding.jobs.is_empty());
    assert!(h.state().error.is_some());
    assert!(h.state().adding.outcome.is_none());
    assert_eq!(h.state().projects.len(), 3);
    Ok(())
}
