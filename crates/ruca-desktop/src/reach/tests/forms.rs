//! Forms and pages that name a folder whose disk does not answer.
use super::*;
use crate::{AddStep, Form};

const CHECKING: &str = "Checking folder…";

/// A repository that no project is, with a commit on `main`.
fn repository(at: &Path) -> io::Result<()> {
    let git = |args: &[&str]| -> io::Result<()> {
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        let done = Command::new("git").args(who).args(args).status()?;
        assert!(done.success(), "{args:?}");
        Ok(())
    };
    let at = at.to_str().unwrap();
    git(&["init", "-q", "-b", "main", at])?;
    git(&["-C", at, "commit", "-q", "--allow-empty", "-m", "first"])
}

/// A window with alpha open, and the folder of the test.
fn started(root: &Path) -> io::Result<(Window, PathBuf)> {
    let store = profile(root, &["alpha"], "alpha")?;
    let mut h = window(store)?;
    until(&mut h, "alpha is listed", |h| {
        open(h, "alpha") && listed(h, "alpha")
    });
    Ok((h, root.canonicalize()?))
}

fn step(h: &Window) -> Option<AddStep> {
    match &h.state().form {
        Some(Form::Project { step, .. }) => Some(*step),
        _ => None,
    }
}

fn type_path(h: &mut Window, text: &Path) {
    let Some(Form::Project { path, .. }) = &mut h.state_mut().form else {
        panic!("the dialog is open");
    };
    *path = text.display().to_string();
    h.run_steps(2);
}

fn submit(h: &mut Window) {
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.run_steps(3);
}

fn has(h: &Window, name: &str) -> bool {
    h.state().projects.iter().any(|p| p.name == name)
}

#[test]
fn a_typed_folder_is_added_once_its_disk_answers_and_only_while_it_is_asked_for() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, root) = started(root.path())?;
    let (gamma, plain) = (root.join("gamma"), root.join("plain"));
    repository(&gamma)?;
    fs::create_dir(&plain)?;
    let away = Away::new(&gamma)?;
    h.state_mut().open_project_step(AddStep::Start);
    type_path(&mut h, &gamma);
    submit(&mut h);
    h.get_by_label(CHECKING);
    assert!(h.state().error.is_none() && step(&h) == Some(AddStep::Start));
    submit(&mut h);

    // Another folder is typed meanwhile, and the answer about the first one is nobody's.
    type_path(&mut h, &plain);
    assert!(h.query_by_label(CHECKING).is_none());
    submit(&mut h);
    until(&mut h, "a folder without Git is asked about", |h| {
        step(h) == Some(AddStep::Folder)
    });
    h.state_mut().open_project_step(AddStep::Start);
    type_path(&mut h, &gamma);
    submit(&mut h);
    h.get_by_label(CHECKING);
    // Closing the dialog gives it up too.
    h.state_mut().form = None;
    h.run_steps(2);
    away.end()?;
    crate::job::calm::settle(&mut h);
    assert!(!has(&h, "gamma") && !has(&h, "plain") && step(&h).is_none());

    let away = Away::new(&gamma)?;
    h.state_mut().open_project_step(AddStep::Start);
    type_path(&mut h, &gamma);
    submit(&mut h);
    h.get_by_label(CHECKING);
    away.end()?;
    // The answer is there by now, and Escape comes with the frame that would take it.
    std::thread::sleep(Duration::from_millis(500));
    h.key_press(egui::Key::Escape);
    h.step();
    crate::job::calm::settle(&mut h);
    assert!(!has(&h, "gamma") && step(&h).is_none());

    let away = Away::new(&gamma)?;
    h.state_mut().open_project_step(AddStep::Start);
    type_path(&mut h, &gamma);
    submit(&mut h);
    h.get_by_label(CHECKING);
    away.end()?;
    until(&mut h, "gamma is added", |h| has(h, "gamma"));
    assert!(h.state().form.is_none());
    Ok(())
}

#[test]
fn a_silent_folder_holds_up_neither_the_next_one_nor_another_new_repository() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, root) = started(root.path())?;
    let [gamma, delta, note] = ["gamma", "delta", "note"].map(|name| root.join(name));
    repository(&gamma)?;
    repository(&delta)?;
    fs::write(&note, "a file")?;
    let away = Away::new(&gamma)?;
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.add_project(&ctx, gamma.clone());
    app.add_project(&ctx, delta);
    let parent = gamma.display().to_string();
    app.start_provision(&ctx, parent, "new".into(), String::new());
    app.provision.as_ref().unwrap().cancel();
    // Of what is dropped, a file is left alone and a silent folder waited for.
    app.add_dropped(&ctx, vec![note]);
    app.add_dropped(&ctx, vec![gamma.clone()]);
    assert!(!app.adding.dropped.is_empty() && app.next.is_none());
    until(&mut h, "all end", |h| {
        let app = h.state();
        app.provision.is_none() && app.adding.jobs.is_empty() && app.adding.dropped.is_empty()
    });
    assert!(has(&h, "delta") && !has(&h, "gamma"));
    let error = h.state_mut().error.take().unwrap();
    assert!(error.contains("does not answer"), "{error}");
    away.end()?;
    assert!(!gamma.join("new").exists());
    Ok(())
}

#[test]
fn what_was_dropped_opens_nothing_once_the_user_went_elsewhere() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = profile(root.path(), &["alpha", "beta"], "alpha")?;
    let mut h = window(store)?;
    until(&mut h, "both are listed", |h| {
        open(h, "alpha") && listed(h, "alpha") && listed(h, "beta")
    });
    let gamma = root.path().canonicalize()?.join("gamma");
    repository(&gamma)?;
    let away = Away::new(&gamma)?;
    let ctx = h.ctx.clone();
    h.state_mut().add_dropped(&ctx, vec![gamma]);
    go(&mut h, "beta");
    until(&mut h, "beta is open", |h| open(h, "beta"));
    away.end()?;
    until(&mut h, "gamma is added", |h| has(h, "gamma"));
    crate::job::calm::settle(&mut h);
    assert!(open(&h, "beta"));
    Ok(())
}

#[test]
fn a_base_that_is_being_saved_when_its_page_is_left_is_kept_and_shown_again() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = profile(root.path(), &["alpha"], "alpha")?;
    let root = root.path().canonicalize()?;
    repository(&root.join("beta"))?;
    let beta = store.add(&root.join("beta"))?;
    reach::be_quick(LIMIT);
    let mut h = window(store)?;
    h.set_size(egui::vec2(1280., 3000.));
    until(&mut h, "both are listed", |h| {
        open(h, "alpha") && listed(h, "alpha") && listed(h, "beta")
    });
    let visit = |h: &mut Window| {
        let ctx = h.ctx.clone();
        h.state_mut().open_project_page(&ctx, beta.clone());
        h.state_mut().page = Page::Settings;
        h.run_steps(3);
    };
    let settings = |h: &Window| h.state().store.repo_settings(&beta.path).unwrap();
    visit(&mut h);
    let away = Away::new(&beta.path)?;
    let page = h.state_mut().settings_project.as_mut().unwrap();
    page.base_picker.query = "main".into();
    h.run_steps(2);
    h.get_by_label("Use exact ref or commit").click();
    h.run_steps(3);
    h.get_by_label("Saving the base branch…");
    h.state_mut().page = Page::Workbench;
    h.run_steps(3);
    assert!(h.state().settings_project.is_none());
    visit(&mut h);
    h.get_by_label("Saving the base branch…");
    assert!(settings(&h).base_ref.is_none());
    away.end()?;
    until(&mut h, "the page shows it", |h| {
        h.query_by_label("Pinned for this repo").is_some()
    });
    assert_eq!(settings(&h).base_ref.as_deref(), Some("main"));

    // What else is changed on the page does not write the base that it was opened with.
    h.state().store.set_base(&beta.path, None)?;
    let page = h.state_mut().settings_project.as_mut().unwrap();
    page.name = "Renamed".into();
    h.state_mut().page = Page::Workbench;
    until(&mut h, "the name is saved", |h| has(h, "Renamed"));
    assert!(settings(&h).base_ref.is_none());
    Ok(())
}

#[test]
fn the_page_of_a_project_says_it_is_bare_or_not_once_that_is_known() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = profile(root.path(), &["alpha"], "alpha")?;
    let root = root.path().canonicalize()?;
    repository(&root.join("beta"))?;
    let beta = store.add(&root.join("beta"))?;
    let away = Away::new(&beta.path)?;
    reach::be_quick(LIMIT);
    let mut h = window(store)?;
    h.set_size(egui::vec2(1280., 3000.));
    until(&mut h, "alpha is open", |h| open(h, "alpha"));
    let page = h.state().project_page(beta.clone());
    assert_eq!(page.bare, None);
    h.state_mut().settings_project = Some(page);
    h.state_mut().page = Page::Settings;
    h.run_steps(3);
    let there = |h: &Window, label: &str| h.query_by_label(label).is_some();
    assert!(there(&h, "Type: Git repository"));
    assert!(!there(&h, "Worktree shared paths") && !there(&h, "MCP configs"));

    // The branch that is chosen meanwhile is saved for this project, and its page says that.
    let page = h.state_mut().settings_project.as_mut().unwrap();
    page.base_picker.query = "main".into();
    h.run_steps(2);
    h.get_by_label("Use exact ref or commit").click();
    h.run_steps(3);
    h.get_by_label("Saving the base branch…");
    let settings = |h: &Window| h.state().store.repo_settings(&beta.path).unwrap();
    assert!(settings(&h).base_ref.is_none());

    away.end()?;
    until(&mut h, "it is known", |h| there(h, "Worktree shared paths"));
    until(&mut h, "the branch is saved", |h| {
        there(h, "Pinned for this repo")
    });
    assert!(there(&h, "MCP configs"));
    assert_eq!(settings(&h).base_ref.as_deref(), Some("main"));
    Ok(())
}

#[test]
fn an_import_waits_for_its_disk_and_says_so() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, root) = started(root.path())?;
    let team = root.join("team");
    repository(&team.join("one"))?;
    let ctx = h.ctx.clone();
    h.state_mut().import_nested(&ctx, &team);
    until(&mut h, "it is scanned", |h| {
        h.query_by_label("Import separately").is_some()
    });
    fs::create_dir(team.join(".git"))?;
    fs::write(team.join(".git/HEAD"), "")?;
    let away = Away::new(&team)?;
    let row = h.get_by_label("Import separately").rect().center();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerMoved(row));
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: row,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    h.run_steps(2);
    h.get_by_label("Importing…");
    assert!(h.query_by_label("Import separately").is_none());
    // Now the folder is a repository itself, and that is no answer about what is in it.
    away.end()?;
    until(&mut h, "it ends", |h| h.state().nested.is_none());
    assert!(h.state().error.is_some() && !has(&h, "one"));
    Ok(())
}

#[test]
fn the_tools_of_a_folder_stay_while_its_disk_is_silent() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, root) = started(root.path())?;
    let (alpha, store) = (root.join("alpha"), h.state().store.clone());
    let tools = &mut h.state_mut().folder_tools;
    tools.revisit(&store, &alpha);
    assert!(tools.revisit(&store, &alpha));
    let away = Away::new(&alpha)?;
    let kept = std::thread::scope(|scope| {
        let quick = scope.spawn(|| {
            reach::be_quick(LIMIT);
            let _ = reach::answers(&alpha);
            tools.revisit(&store, &alpha)
        });
        quick.join().unwrap()
    });
    assert!(kept);
    away.end()
}
