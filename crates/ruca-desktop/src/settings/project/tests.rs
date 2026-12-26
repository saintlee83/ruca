use super::*;
use crate::{
    settings::Pane,
    tests::{project_saved, window},
};
use egui_kittest::{Harness, kittest::Queryable};

fn open(h: &mut Harness<'_, Desktop>, project: &Project) {
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, None);
    h.state_mut().open_project_page(&ctx, project.clone());
    h.run_steps(3);
}

fn page<'a>(h: &'a mut Harness<'_, Desktop>) -> &'a mut ProjectPage {
    h.state_mut().settings_project.as_mut().unwrap()
}

/// Until the formatter's program was compared with the one that was chosen, and what the page
/// says of it could be read.
#[cfg(unix)]
fn checked(h: &mut Harness<'_, Desktop>) {
    let until = Instant::now() + Duration::from_secs(60);
    while page(h).check.pending() {
        assert!(Instant::now() < until, "the program was never read");
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(2);
    }
    h.run_steps(6);
}

fn repository(h: &mut Harness<'_, Desktop>, root: &Path) -> io::Result<Project> {
    let folder = root.join("repo");
    std::fs::create_dir(&folder)?;
    let made = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&folder)
        .status()?;
    assert!(made.success());
    let project = h.state().store.add(&folder)?;
    h.state_mut().projects.push(project.clone());
    Ok(project)
}

/// A save waits while this is locked, as it would for a slow Git.
fn projects_lock(store: &Store) -> io::Result<std::fs::File> {
    std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(store.profile_dir().join("projects.lock"))
}

#[test]
fn leaving_a_project_page_by_any_way_saves_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = h.state().projects[0].clone();
    let name = |h: &Harness<'_, Desktop>| h.state().store.get(&project.path).unwrap().name;
    open(&mut h, &project);
    page(&mut h).name = "First".into();
    h.get_by_label(Pane::Appearance.title()).click();
    h.run_steps(3);
    assert!(h.state().settings_project.is_none());
    project_saved(&mut h);
    assert_eq!(name(&h), "First");
    assert_eq!(h.state().projects[0].name, "First");

    open(&mut h, &project);
    page(&mut h).name = "Second".into();
    h.state_mut().page = Page::Tasks;
    project_saved(&mut h);
    assert_eq!(name(&h), "Second");

    // A page left as it was writes nothing, whatever changed since.
    let now = h.state().projects[0].clone();
    open(&mut h, &now);
    h.state().store.rename_project(&project.path, "Elsewhere")?;
    h.get_by_label("Close settings").click();
    project_saved(&mut h);
    assert_eq!(name(&h), "Elsewhere");
    assert_eq!(h.state().error, None);
    Ok(())
}

#[test]
fn what_is_refused_on_leaving_comes_back_with_the_page() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = h.state().projects[0].clone();
    open(&mut h, &project);
    let missing = root.path().join("no-such-program").display().to_string();
    page(&mut h).formatter.program.clone_from(&missing);
    h.get_by_label("Close settings").click();
    project_saved(&mut h);
    assert!(h.state().page != Page::Settings);
    let said = h.state_mut().error.take().unwrap_or_default();
    assert!(said.contains("correct this: Name the files"), "{said}");
    open(&mut h, &project);
    assert_eq!(page(&mut h).formatter.program, missing);
    // Put right, it goes without a word.
    page(&mut h).formatter.program.clear();
    h.get_by_label("Close settings").click();
    project_saved(&mut h);
    assert_eq!(h.state().error, None);
    assert!(h.state().unsaved_projects.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn only_save_trusts_a_formatter_that_changed_on_disk() -> io::Result<()> {
    use ruca_workspace::formatter::Formatter;
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = h.state().projects[0].clone();
    let program = root.path().join("upper");
    std::fs::write(&program, "#!/bin/sh\ntr a-z A-Z\n")?;
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))?;
    let chosen = Formatter::selected(&program, vec![], vec!["*.txt".into()])?;
    let store = h.state().store.clone();
    store.set_formatter(&project.path, Some(chosen.clone()))?;
    std::fs::write(&program, "#!/bin/sh\ncat\n")?;

    open(&mut h, &project);
    checked(&mut h);
    assert!(page(&mut h).formatter.changed);
    page(&mut h).name = "Renamed".into();
    h.get_by_label("Close settings").click();
    project_saved(&mut h);
    assert_eq!(store.get(&project.path)?.name, "Renamed");
    assert!(store.formatter(&project.path)? == Some(chosen.clone()));

    // Nor does another word beside it.
    open(&mut h, &project);
    page(&mut h).formatter.arguments = "--check".into();
    h.get_by_label("Close settings").click();
    project_saved(&mut h);
    let said = h.state_mut().error.take().unwrap_or_default();
    assert!(said.contains("not the one that was chosen"), "{said}");
    assert!(store.formatter(&project.path)? == Some(chosen.clone()));

    open(&mut h, &project);
    assert_eq!(page(&mut h).formatter.arguments, "--check");
    checked(&mut h);
    h.get_by_label("Save").click();
    project_saved(&mut h);
    assert_eq!(h.state().error, None);
    assert!(store.formatter(&project.path)? != Some(chosen));
    assert!(!page(&mut h).formatter.changed);
    Ok(())
}

/// A pipe that nobody writes to stands in for a program that takes long to read.
#[cfg(unix)]
#[test]
fn the_page_opens_while_the_formatter_is_read_and_trusts_nothing_unseen() -> io::Result<()> {
    use ruca_workspace::formatter::Formatter;
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = h.state().projects[0].clone();
    let store = h.state().store.clone();
    let program = root.path().join("slow");
    let made = std::process::Command::new("mkfifo")
        .arg(&program)
        .status()?;
    assert!(made.success());
    let chosen = Formatter {
        program: program.clone(),
        args: vec![],
        include: vec!["*.txt".into()],
        sha256: "chosen".into(),
    };
    store.set_formatter(&project.path, Some(chosen.clone()))?;
    open(&mut h, &project);
    assert!(page(&mut h).check.pending());
    h.get_by_label("Checking that the program is still the one that was chosen…");
    // Saved for another reason before the page can say that the program changed.
    page(&mut h).name = "Renamed".into();
    h.get_by_label("Save").click();
    project_saved(&mut h);
    assert_eq!(h.state().error, None);
    assert_eq!(store.get(&project.path)?.name, "Renamed");
    assert!(store.formatter(&project.path)? == Some(chosen));
    std::fs::write(&program, "another program")?;
    checked(&mut h);
    assert!(page(&mut h).formatter.changed);
    h.get_by_label("The program is not the one that was chosen. Saving chooses it as it is now.");
    Ok(())
}

/// Replaced while the page was open, so that the page did not say so yet.
#[cfg(unix)]
#[test]
fn save_does_not_trust_a_program_replaced_since_the_page_was_read() -> io::Result<()> {
    use ruca_workspace::formatter::Formatter;
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = h.state().projects[0].clone();
    let store = h.state().store.clone();
    let program = root.path().join("upper");
    std::fs::write(&program, "#!/bin/sh\ntr a-z A-Z\n")?;
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))?;
    let chosen = Formatter::selected(&program, vec![], vec!["*.txt".into()])?;
    store.set_formatter(&project.path, Some(chosen.clone()))?;
    open(&mut h, &project);
    checked(&mut h);
    assert!(!page(&mut h).formatter.changed);
    std::fs::write(&program, "#!/bin/sh\ncat\n")?;
    page(&mut h).formatter.arguments = "--check".into();
    h.get_by_label("Save").click();
    project_saved(&mut h);
    let said = h.state_mut().error.take().unwrap_or_default();
    assert!(said.contains("not the one that was chosen"), "{said}");
    assert!(store.formatter(&project.path)? == Some(chosen.clone()));
    // Now the page says so, and Save means the program as it is.
    checked(&mut h);
    assert!(page(&mut h).formatter.changed);
    h.get_by_label("Save").click();
    project_saved(&mut h);
    assert_eq!(h.state().error, None);
    let now = store.formatter(&project.path)?.unwrap();
    assert!(now.sha256 != chosen.sha256 && now.args == ["--check"]);
    Ok(())
}

/// Save is on its way when the page finds out and says so.
#[cfg(unix)]
#[test]
fn save_trusts_a_program_only_once_what_the_page_says_could_be_read() -> io::Result<()> {
    use ruca_workspace::formatter::Formatter;
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = h.state().projects[0].clone();
    let store = h.state().store.clone();
    let program = root.path().join("upper");
    std::fs::write(&program, "#!/bin/sh\ntr a-z A-Z\n")?;
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))?;
    let chosen = Formatter::selected(&program, vec![], vec!["*.txt".into()])?;
    store.set_formatter(&project.path, Some(chosen.clone()))?;
    open(&mut h, &project);
    checked(&mut h);
    std::fs::write(&program, "#!/bin/sh\ncat\n")?;
    let (answered, answer) = std::sync::mpsc::channel::<()>();
    page(&mut h).check.job = Some(Job::start(&egui::Context::default(), move || {
        drop(answered);
        Ok(true)
    }));
    assert!(answer.recv().is_err());
    std::thread::sleep(Duration::from_millis(100));
    h.get_by_label("Save").click();
    project_saved(&mut h);
    assert_eq!(h.state().error, None);
    assert!(store.formatter(&project.path)? == Some(chosen.clone()));
    assert!(page(&mut h).formatter.changed);
    checked(&mut h);
    h.get_by_label("Save").click();
    project_saved(&mut h);
    assert!(store.formatter(&project.path)?.unwrap().sha256 != chosen.sha256);

    // Another window took the formatter away meanwhile. That is said once, not at every Save.
    store.set_formatter(&project.path, None)?;
    page(&mut h).formatter.arguments = "--check".into();
    h.get_by_label("Save").click();
    project_saved(&mut h);
    let said = h.state_mut().error.take().unwrap_or_default();
    assert!(said.contains("Press Save to choose it"), "{said}");
    assert!(store.formatter(&project.path)?.is_none());
    checked(&mut h);
    h.get_by_label("Save").click();
    project_saved(&mut h);
    assert_eq!(h.state().error, None);
    assert!(store.formatter(&project.path)?.unwrap().args == ["--check"]);
    Ok(())
}

#[test]
fn a_preset_without_a_name_is_not_dropped() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = repository(&mut h, root.path())?;
    open(&mut h, &project);
    let typed = [("app", "src"), ("", "docs")];
    page(&mut h).presets = typed.map(|(n, d)| (n.to_owned(), d.to_owned())).into();
    let ctx = h.ctx.clone();
    h.state_mut().leave_project_page(&ctx);
    project_saved(&mut h);
    let said = h.state().error.clone().unwrap_or_default();
    assert!(said.contains("a name of its own"), "{said}");
    let store = h.state().store.clone();
    assert!(
        store
            .repo_settings(&project.path)?
            .sparse_presets
            .is_empty()
    );
    assert_eq!(h.state().unsaved_projects[0].presets.len(), 2);
    Ok(())
}

#[test]
fn a_page_left_while_it_is_saved_keeps_what_was_typed_last() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = h.state().projects[0].clone();
    let store = h.state().store.clone();
    let ctx = h.ctx.clone();
    let lock = projects_lock(&store)?;
    lock.lock()?;
    open(&mut h, &project);
    page(&mut h).name = "First".into();
    h.state_mut().leave_project_page(&ctx);
    assert_eq!(h.state().saving_projects.len(), 1);
    assert_eq!(store.get(&project.path)?.name, project.name);
    // Opened again before it is saved, the page shows what was typed.
    h.state_mut().open_project_page(&ctx, project.clone());
    assert_eq!(page(&mut h).name, "First");
    page(&mut h).name = "Second".into();
    h.state_mut().leave_project_page(&ctx);
    lock.unlock()?;
    project_saved(&mut h);
    assert_eq!(store.get(&project.path)?.name, "Second");
    assert_eq!(h.state().projects[0].name, "Second");
    assert_eq!(h.state().error, None);
    assert!(h.state().unsaved_projects.is_empty());

    // An icon typed with a space around it is saved once, not again and again.
    let key = project.path.to_string_lossy().into_owned();
    let mark = serde_json::from_value(serde_json::json!({"glyph": " A"}))?;
    h.state_mut().settings.project_marks.insert(key, mark);
    open(&mut h, &project);
    page(&mut h).name = "Spaced".into();
    h.state_mut().leave_project_page(&ctx);
    project_saved(&mut h);

    // Quitting waits for it.
    open(&mut h, &project);
    page(&mut h).name = "Third".into();
    h.state_mut().finish_project_saves();
    assert_eq!(store.get(&project.path)?.name, "Third");
    Ok(())
}

#[test]
fn the_icon_and_the_setup_wait_for_the_save_and_go_with_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = repository(&mut h, root.path())?;
    let store = h.state().store.clone();
    let key = project.path.to_string_lossy().into_owned();
    let before = h.state().settings.clone();
    // As if both had been chosen on the page.
    let choose = |h: &mut Harness<'_, Desktop>, glyph: &str| {
        let mut chosen = before.clone();
        let mark = serde_json::from_value(serde_json::json!({ "glyph": glyph })).unwrap();
        chosen.project_marks.insert(key.clone(), mark);
        chosen.skip_setup.insert(key.clone());
        let page = page(h);
        page.icon = marks::Editor::read(&chosen, &project);
        page.setup = super::super::setup::Editor::read(&store, &chosen, &project);
        page.setup.dirty = true;
        chosen
    };
    let same = |h: &Harness<'_, Desktop>, wanted: &Settings| {
        let now = &h.state().settings;
        now.project_marks == wanted.project_marks && now.skip_setup == wanted.skip_setup
    };
    open(&mut h, &project);
    let chosen = choose(&mut h, "A");
    let missing = root.path().join("no-such-program").display().to_string();
    page(&mut h).formatter.program = missing;
    h.get_by_label("Save").click();
    h.run_steps(2);
    project_saved(&mut h);
    let said = h.state_mut().error.take().unwrap_or_default();
    assert!(said.contains("Name the files"), "{said}");
    assert!(same(&h, &before));

    // Put right, both are saved as they were when Save was pressed.
    page(&mut h).formatter.program.clear();
    page(&mut h).name = "Renamed".into();
    let lock = projects_lock(&store)?;
    lock.lock()?;
    h.get_by_label("Save").click();
    h.run_steps(2);
    assert_eq!(h.state().saving_projects.len(), 1);
    let later = choose(&mut h, "B");
    assert!(same(&h, &before));
    lock.unlock()?;
    project_saved(&mut h);
    assert_eq!(h.state().error, None);
    assert!(same(&h, &chosen));
    // What was chosen since is not lost.
    let ctx = h.ctx.clone();
    h.state_mut().leave_project_page(&ctx);
    project_saved(&mut h);
    assert!(same(&h, &later));
    Ok(())
}
