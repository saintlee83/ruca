//! The dialog over a real temporary repository. No terminal or agent is started.
use super::*;
use crate::{Store, configure_style};
use egui::{Event, Key, Modifiers, PointerButton};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use std::{
    fs,
    time::{Duration, Instant},
};

pub(in crate::sidebar) type Window = Harness<'static, Desktop>;

pub(in crate::sidebar) fn git(path: &Path, args: &[&str]) -> io::Result<()> {
    let out = std::process::Command::new("git")
        .current_dir(path)
        .args([
            "-c",
            "user.name=Demo",
            "-c",
            "user.email=demo@example.invalid",
        ])
        .args(args)
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

/// A window whose project has one linked worktree, `topic`.
pub(in crate::sidebar) fn window(root: &Path) -> io::Result<(Window, Workspace)> {
    let repo = root.join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    fs::write(repo.join("readme"), "hi")?;
    git(&repo, &["add", "."])?;
    git(&repo, &["commit", "-qm", "initial"])?;
    let store = Store::new(root.join("state"));
    let project = store.add(&repo)?;
    let topic = store.create_worktree(&project, "topic", Some(&root.join("topic")))?;
    let mut h = Harness::builder()
        .with_size(vec2(1280., 800.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
    configure_style(&h.ctx);
    h.run_steps(2);
    Ok((h, topic))
}

/// Gives the worktree at `path` a submodule `lib`, all of which is on its remote.
pub(in crate::sidebar) fn submodule(root: &Path, path: &Path) -> io::Result<PathBuf> {
    let lib = root.join("lib");
    if !lib.exists() {
        fs::create_dir(&lib)?;
        git(&lib, &["init", "-q", "-b", "main"])?;
        fs::write(lib.join("code"), "one")?;
        git(&lib, &["add", "."])?;
        git(&lib, &["commit", "-qm", "initial"])?;
    }
    let from = lib.to_str().unwrap();
    let add = ["submodule", "--quiet", "add", "--force", from, "lib"];
    git(
        path,
        &[&["-c", "protocol.file.allow=always"][..], &add].concat(),
    )?;
    git(path, &["commit", "-qm", "lib"])?;
    Ok(path.join("lib"))
}

fn ask(h: &mut Window, workspace: &Workspace) -> io::Result<()> {
    let app = h.state_mut();
    let project = app.project.clone().unwrap();
    let plan = app.store.preview_removal(&project, &workspace.path)?;
    app.prompt = Some(Prompt::Delete(plan, None, Default::default()));
    h.run_steps(2);
    Ok(())
}

pub(in crate::sidebar) fn until(h: &mut Window, done: impl Fn(&Window) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(90);
    while !done(h) {
        assert!(Instant::now() < deadline, "the dialog never got there");
        std::thread::sleep(Duration::from_millis(5));
        h.step();
    }
    h.run_steps(2);
}

pub(in crate::sidebar) fn press(h: &mut Window, label: &str) {
    let pos = h.get_by_label(label).rect().center();
    press_at(h, pos);
}

pub(in crate::sidebar) fn press_at(h: &mut Window, pos: egui::Pos2) {
    h.input_mut().events.push(Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.step();
    }
}

fn offered(h: &Window) -> bool {
    h.query_by_label("Force delete")
        .is_some_and(|button| !NodeT::accesskit_node(&button).is_disabled())
}

pub(in crate::sidebar) fn says(h: &Window, text: &str) -> bool {
    h.query_by_label_contains(text).is_some()
}

#[test]
fn force_delete_names_what_goes_and_asks_again_when_that_changed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    for name in ["a", "b", "c", "d", "e"] {
        fs::write(topic.path.join(name), "x")?;
    }
    ask(&mut h, &topic)?;
    // The button is not there yet for a click, but nothing else has its place either.
    let place = h.get_by_label("Force delete").rect().left();
    assert!(h.get_by_label("Close").rect().right() < place);
    // The ordinary deletion still only explains.
    assert!(h.query_by_label("Delete").is_none());
    until(&mut h, offered);
    assert!(says(&h, "5 untracked files: a, b, c and 2 more"));
    assert!(says(&h, "The branch topic stays"));

    fs::write(topic.path.join("late"), "x")?;
    press(&mut h, "Force delete");
    until(&mut h, |h| says(h, "Nothing was deleted") && offered(h));
    assert!(topic.path.join("late").is_file() && topic.path.join("a").is_file());
    assert!(says(&h, "6 untracked files"));

    press(&mut h, "Force delete");
    until(&mut h, |h| h.state().prompt.is_none());
    assert!(!topic.path.exists());
    assert_eq!(h.state().error, None);
    until(&mut h, |h| h.state().workspaces.len() == 1);
    Ok(())
}

#[test]
fn neither_enter_nor_escape_confirms_a_forced_deletion() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    fs::write(topic.path.join("work"), "x")?;
    ask(&mut h, &topic)?;
    until(&mut h, offered);
    h.key_press(Key::Enter);
    h.run_steps(2);
    h.get_by_label("Force delete").focus();
    h.run_steps(2);
    for modifiers in [Modifiers::NONE, Modifiers::COMMAND] {
        h.key_press_modifiers(modifiers, Key::Enter);
        h.run_steps(2);
        assert!(offered(&h));
    }
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert!(h.state().prompt.is_none());
    assert!(topic.path.join("work").is_file());
    Ok(())
}

#[test]
fn unsaved_edits_and_detached_commits_are_named_before_they_go() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    h.state_mut().settings.autosave = false;
    h.state_mut().next = Some(Navigation::Workspace(topic.path.clone()));
    h.run_steps(4);
    h.state_mut().next = Some(Navigation::File("readme".into()));
    h.run_steps(4);
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    let open = explorer.active;
    explorer.documents[open].text.push_str(" unsaved");
    // Clean for Git: only the edits hold it.
    ask(&mut h, &topic)?;
    assert!(h.query_by_label("Delete").is_none());
    until(&mut h, offered);
    assert!(says(&h, "1 file with unsaved edits in open tabs: readme"));
    press(&mut h, "Close");
    h.run_steps(2);

    git(&topic.path, &["checkout", "-q", "--detach"])?;
    git(
        &topic.path,
        &["commit", "-q", "--allow-empty", "-m", "loose"],
    )?;
    let project = h.state().project.clone().unwrap();
    let head = h
        .state()
        .store
        .preview_removal(&project, &topic.path)?
        .workspace
        .head
        .unwrap();
    ask(&mut h, &topic)?;
    until(&mut h, offered);
    assert!(says(&h, "1 commit is on no branch"));
    let command = format!("git branch rescued {head}");
    assert!(says(&h, &command));
    press(&mut h, "Force delete");
    until(&mut h, |h| h.state().prompt.is_none());
    // Windows may keep the empty folder while something has it open.
    assert!(
        fs::read_dir(&topic.path).map_or(true, |mut rows| cfg!(windows) && rows.next().is_none())
    );
    assert!(!h.state().has_edits());
    // The way back outlives the dialog.
    assert!(crate::toast::showing(&h.ctx, TOAST) && says(&h, &command));
    Ok(())
}

#[test]
fn a_locked_worktree_and_the_main_checkout_are_never_offered() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let main = h.state().workspaces[0].clone();
    fs::write(topic.path.join("work"), "x")?;
    git(
        &main.path,
        &["worktree", "lock", topic.path.to_str().unwrap()],
    )?;
    for (workspace, why) in [(&topic, "it is locked"), (&main, "main checkout")] {
        ask(&mut h, workspace)?;
        until(&mut h, |h| says(h, "Force delete is not available"));
        assert!(says(&h, why) && !offered(&h));
        press(&mut h, "Close");
        h.run_steps(2);
        assert!(h.state().prompt.is_none() && workspace.path.exists());
    }
    Ok(())
}

/// Records a session that runs in `path`, without starting a program.
pub(in crate::sidebar) fn record_run(profile: &Path, path: &Path) -> io::Result<Uuid> {
    let sessions = ruca_sessions::Store::at(profile)?;
    // A directory cannot be run.
    assert!(sessions.start(path, &[], path).is_err());
    let id = sessions.list()?[0].id;
    let file = profile.join(format!("sessions/{id}/session.sqlite3"));
    let db = rusqlite::Connection::open(file).unwrap();
    db.execute("UPDATE session SET state='running'", [])
        .unwrap();
    Ok(id)
}

#[test]
fn a_run_outside_the_worktree_s_own_tabs_stops_a_forced_deletion() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = ruca_sessions::Store::at(&root.path().join("state"))?;
    let path = root.path().join("topic");
    fs::create_dir(&path)?;
    let path = ruca_workspace::canonical_path(&path)?;
    check_runs(&sessions, &path, &[])?;
    let id = record_run(&root.path().join("state"), &path)?;
    assert!(check_runs(&sessions, &path, &[]).is_err());
    // One its own terminal tabs show is stopped with the worktree, as today.
    check_runs(&sessions, &path, &[id])?;
    check_runs(&sessions, &path.join("elsewhere"), &[])
}

#[test]
fn the_setup_script_of_an_automation_stops_a_deletion() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = ruca_sessions::Store::at(&root.path().join("state"))?;
    let path = root.path().join("topic");
    fs::create_dir(&path)?;
    let path = ruca_workspace::canonical_path(&path)?;
    let chat = sessions
        .chats()?
        .create(&path, ruca_sessions::chat::Provider::Codex)?;
    let db = rusqlite::Connection::open(root.path().join("state/sessions/chats.sqlite3")).unwrap();
    db.execute(
        "INSERT INTO schedule_run_setups(chat,schedule,project,script,state,since)
         VALUES(?,'s','','npm ci','waiting',?)",
        rusqlite::params![chat.to_string(), crate::sidebar::now_ms()],
    )
    .unwrap();
    let error = check_runs(&sessions, &path, &[]).unwrap_err().to_string();
    assert!(error.contains("setup script"), "{error}");
    db.execute("UPDATE schedule_run_setups SET state='failed'", [])
        .unwrap();
    check_runs(&sessions, &path, &[])
}

#[test]
fn a_session_that_runs_nobody_knows_where_keeps_every_worktree() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().canonicalize()?;
    let sessions = ruca_sessions::Store::at(&path.join("profile"))?;
    assert!(sessions.start(&path, &[], &path).is_err());
    let id = sessions.list()?[0].id;
    let folder = path.join("profile/sessions").join(id.to_string());
    fs::write(
        folder.join("session.sqlite3"),
        "not a database, and long enough to say so",
    )?;
    let topic = path.join("topic");
    check_runs(&sessions, &topic, &[])?;
    let owner = fs::File::open(folder.join("owner.lock"))?;
    // Not `try_lock`: a program another test starts right now holds a copy of the worker's for a moment.
    owner.lock()?;
    let error = check_runs(&sessions, &topic, &[]).unwrap_err();
    assert!(error.to_string().contains(&id.to_string()), "{error}");
    Ok(())
}

#[test]
fn a_workspace_made_where_a_deleted_one_was_starts_empty() -> io::Result<()> {
    use crate::state::{Saved, SavedTab, SavedTabs};
    let temp = tempfile::tempdir()?;
    let (mut h, topic) = window(temp.path())?;
    let ctx = h.ctx.clone();
    let project = h.state().project.clone().unwrap();
    let key = topic.path.to_str().unwrap().to_owned();
    // The strip of an earlier run, not opened in this one.
    let strip = SavedTabs {
        tabs: vec![SavedTab::File("readme".into())],
        ..Default::default()
    };
    let app = h.state_mut();
    app.saved.workspaces.insert(key.clone(), strip);
    app.settings.muted_workspaces.push(key.clone());
    app.save_now(&ctx).unwrap();
    let load = |app: &Desktop| Saved::load(app.store.profile_dir()).0;
    assert!(load(app).workspaces.contains_key(&key));
    let plan = app.store.preview_removal(&project, &topic.path)?;
    app.delete_worktree(&ctx, plan, None, Default::default())?;
    until(&mut h, |h| h.state().deletion.is_none());
    let app = h.state_mut();
    app.save_state(&ctx);
    let saved = load(app);
    assert!(!saved.workspaces.contains_key(&key));
    assert!(saved.settings.muted_workspaces.is_empty());
    app.store
        .create_worktree(&project, "topic-2", Some(&topic.path))?;
    app.next = None;
    app.refresh(None);
    app.select_workspace(topic.path.clone());
    assert_eq!(app.workspace.as_ref(), Some(&topic.path));
    assert!(app.benches[&topic.path].list.is_empty());
    Ok(())
}

#[test]
fn unsaved_text_goes_with_a_worktree_whose_deletion_ends_as_the_window_closes() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let app = h.state_mut();
    app.select_workspace(topic.path.clone());
    let explorer = app.explorer.as_mut().unwrap();
    explorer.preview("readme".into())?;
    explorer.documents[0].text = "typed".into();
    h.run_steps(2);
    ask(&mut h, &topic)?;
    until(&mut h, offered);
    press(&mut h, "Force delete");
    let app = h.state_mut();
    assert!(app.deleting_worktree() || app.prompt.is_none());
    app.finish_deletion();
    app.finish_unsaved_files();
    let kept = fs::read_dir(root.path().join("state/unsaved-files"));
    assert_eq!(kept.map_or(0, |entries| entries.count()), 0);
    Ok(())
}

#[test]
fn text_kept_of_a_worktree_that_is_not_open_is_named_and_goes_with_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let main = h.state().workspace.clone().unwrap();
    let app = h.state_mut();
    app.select_workspace(topic.path.clone());
    let explorer = app.explorer.as_mut().unwrap();
    explorer.preview("readme".into())?;
    explorer.documents[0].text = "typed".into();
    // Without the question, as when the window ended there.
    app.select_workspace(main);
    let kept = || {
        let entries = fs::read_dir(root.path().join("state/unsaved-files"));
        entries.map_or(0, |entries| entries.count())
    };
    until(&mut h, |_| kept() == 1);
    ask(&mut h, &topic)?;
    until(&mut h, offered);
    assert!(h.query_by_label("Delete").is_none());
    assert!(says(&h, "1 file with unsaved edits in open tabs: readme"));
    // Nor does the ordinary deletion take it.
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let project = app.project.clone().unwrap();
    let plan = app.store.preview_removal(&project, &topic.path)?;
    assert!(
        app.delete_worktree(&ctx, plan, None, Default::default())
            .is_err()
    );
    h.run_steps(2);
    until(&mut h, offered);
    press(&mut h, "Force delete");
    until(&mut h, |h| h.state().prompt.is_none());
    assert!(!topic.path.exists());
    until(&mut h, |_| kept() == 0);
    Ok(())
}

#[test]
fn force_delete_names_the_work_in_a_submodule() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let lib = submodule(root.path(), &topic.path)?;
    fs::write(lib.join("note"), "mine")?;
    git(&lib, &["checkout", "-q", "--detach"])?;
    git(
        &lib,
        &["commit", "-q", "--allow-empty", "-m", "a late idea"],
    )?;
    git(&lib, &["checkout", "-q", "main"])?;
    ask(&mut h, &topic)?;
    assert!(says(&h, "Its submodule lib holds work that is only here."));
    assert!(h.query_by_label("Delete").is_none());
    until(&mut h, offered);
    assert!(says(&h, "Submodule lib: 1 untracked file: note"));
    assert!(says(&h, "1 commit is on none of its remotes") && says(&h, "a late idea"));
    assert!(says(
        &h,
        "1 submodule goes with it, Git data included: lib."
    ));
    press(&mut h, "Force delete");
    until(&mut h, |h| h.state().prompt.is_none());
    assert!(!topic.path.exists() && root.path().join("lib/code").exists());
    Ok(())
}
