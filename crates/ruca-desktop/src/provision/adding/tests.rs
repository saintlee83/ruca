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

/// The bare repository `store.git` with one commit, which has an `orca.yaml`.
pub(crate) fn bare(root: &Path) -> io::Result<PathBuf> {
    let (seed, folder) = (root.join("seed"), root.join("store.git"));
    repository(&seed)?;
    let git = |arguments: &[&str]| -> io::Result<()> {
        let done = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(arguments)
            .current_dir(&seed)
            .output()?;
        assert!(done.status.success(), "{done:?}");
        Ok(())
    };
    fs::write(seed.join("orca.yaml"), "scripts:\n  setup: make ready\n")?;
    git(&["add", "."])?;
    git(&["commit", "-q", "-m", "first"])?;
    git(&["clone", "-q", "--bare", ".", "../store.git"])?;
    Ok(folder)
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
fn what_is_said_of_a_folder_that_was_left_out_is_true() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = ruca_workspace::canonical_path(root.path())?;
    let store = Store::new(root.join("profile"));
    let repo = root.join("repo");
    repository(&repo)?;
    fs::create_dir(repo.join("src"))?;
    let why = |folder: &Path| match add(&store, folder, true) {
        Ok(_) => panic!("{} was added", folder.display()),
        Err(e) => e.to_string(),
    };
    // On its own this would add the repository around it, not the folder.
    let inside = format!("Inside the repository {}.", repo.display());
    assert!(why(&repo.join("src")).starts_with(&inside));
    assert_eq!(why(&root.join("gone")), "There is no such folder.");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let closed = root.join("closed");
        repository(&closed)?;
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000))?;
        // Root reads it all the same.
        if closed.read_dir().is_err() {
            assert!(why(&closed).contains("Permission denied"));
        }
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o700))?;
    }
    assert!(store.list()?.is_empty());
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
    // So many names would cover the window.
    let many = (0..8).map(|n| root.path().join(format!("many-{n}")));
    let many: Vec<_> = many.collect();
    for folder in &many {
        repository(folder)?;
    }
    h.state_mut().add_projects(&ctx, many);
    tests::until(&mut h, |app| app.adding.jobs.is_empty());
    assert_eq!(toast::said(&ctx).last().unwrap(), "Added 8 projects");

    h.state_mut().next = Some(Navigation::AddProject(root.path().join("gone")));
    h.run_steps(2);
    tests::until(&mut h, |app| app.adding.jobs.is_empty());
    assert!(h.state().error.is_some());
    assert!(h.state().adding.outcome.is_none());
    assert_eq!(h.state().projects.len(), 11);
    Ok(())
}

#[test]
fn a_bare_repository_is_opened_to_make_worktrees_of_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let folder = bare(root.path())?;
    let ctx = h.ctx.clone();
    h.state_mut().add_projects(&ctx, vec![folder.clone()]);
    tests::until(&mut h, |app| {
        app.adding.jobs.is_empty() && app.listings.values().any(|l| l.bare)
    });
    let app = h.state();
    let project = app.project.clone().unwrap();
    assert_eq!(project.path, ruca_workspace::canonical_path(&folder)?);
    assert_eq!((project.name.as_str(), &app.error), ("store", &None));
    assert!(app.workspace.is_none() && app.workspaces.is_empty());
    h.get_by_label("Create worktree");

    // Its setup script was read with the listing. The dialog does not ask Git, which would now
    // know of none.
    let head = fs::read(folder.join("HEAD"))?;
    fs::write(folder.join("HEAD"), "ref: refs/heads/gone\n")?;
    let app = h.state_mut();
    app.open_worktree_form_with_shell(Some(project.clone()), true);
    let Some(crate::Form::Worktree { setup, .. }) = app.form.take() else {
        panic!("the dialog is open");
    };
    assert_eq!(setup.unwrap().script, "make ready");
    fs::write(folder.join("HEAD"), head)?;

    // Its page has nothing that would be read from or written into its own folder.
    h.set_size(egui::vec2(1280.0, 4000.0));
    let mcp = "MCP configs";
    for bare in [true, false] {
        let mut page = h.state().project_page(project.clone());
        assert_eq!(page.bare, Some(true));
        page.bare = Some(bare);
        h.state_mut().page = crate::Page::Settings;
        h.state_mut().settings_project = Some(page);
        h.run_steps(3);
        let there = |label: &str| h.query_by_label(label).is_some();
        assert_eq!(
            there("Type: Bare Git repository. It has worktrees only."),
            bare
        );
        assert_eq!(there("Worktree shared paths"), !bare);
        assert_eq!(there(mcp), !bare);
    }

    // With a worktree its configs are those of that.
    let store = h.state().store.clone();
    let made = store.create_worktree(&project, "feature", None)?;
    let page = h.state().project_page(project.clone());
    let app = h.state_mut();
    app.settings_project = Some(page);
    app.select_project(Some(project), None);
    assert_eq!(app.workspace.as_ref(), Some(&made.path));
    h.run_steps(3);
    h.get_by_label(mcp);
    Ok(())
}
