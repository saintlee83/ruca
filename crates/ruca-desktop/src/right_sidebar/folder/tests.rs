use super::*;
use crate::{Form, configure_style, state::Settings};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::folders::Create;
use std::{
    fs,
    process::Command,
    time::{Duration, Instant},
};

type Window = Harness<'static, Desktop>;

fn git(root: &Path, args: &[&str]) -> io::Result<()> {
    let output = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("missing-fixture-config"))
        .env("GIT_ALLOW_PROTOCOL", "")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()?;
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

fn fixture(temp: &Path) -> io::Result<(Desktop, PathBuf)> {
    let root = ruca_workspace::canonical_path(temp)?;
    let store = Store::new(root.join("state"));
    let group = root.join("project group");
    fs::create_dir(&group)?;
    let group_record = store.create_group("Team", None, Some(&group))?;
    let folder = store.create_folder(Create::local(
        group_record.id.clone(),
        None,
        Some("Feature".into()),
    ))?;
    for name in ["api", "web"] {
        let repo = group.join(name);
        fs::create_dir(&repo)?;
        git(&repo, &["init", "-q", "-b", "main", "--template="])?;
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "initial"])?;
        let p = store.add(&repo)?;
        store.move_group_project(&p.path, Some(&group_record.id), None)?;
        fs::write(repo.join(format!("{name}-only.txt")), name)?;
    }
    let mut app = Desktop::new(store)?;
    app.right_sidebar_open = true;
    app.activity = Activity::Attached;
    app.listings_stale = false;
    app.settings.activity_hidden.clear();
    app.settings.activity_order.clear();
    app.settings.activity_bar_side = false;
    app.agents.clear();
    assert_eq!(app.workspace, Some(folder.folder_path.clone()));
    Ok((app, folder.folder_path))
}

fn pane(app: Desktop) -> Window {
    let mut h = Harness::builder().with_size(vec2(1280., 870.)).build_state(
        |ctx, app: &mut Desktop| {
            app.follow_disk(ctx);
            app.right_sidebar(ctx);
            app.dialog(ctx);
            app.finish_navigation(ctx);
        },
        app,
    );
    configure_style(&h.ctx);
    h.run_steps(4);
    h
}

fn wait(h: &mut Window, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while h.query_all_by_label_contains(label).next().is_none() {
        h.run_steps(3);
        assert!(
            Instant::now() < deadline,
            "Missing {label} {:?} {:?}",
            h.state().error,
            h.state().folder_tools.error
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    h.run_steps(2);
}

#[test]
fn refreshing_a_folder_preserves_its_second_selection_until_navigation_or_replacement()
-> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, folder) = fixture(tmp.path())?;
    let owner = app.store.get(&folder)?;
    let reg = app.store.folder_registration(&folder)?;
    let mut rows = app.store.folder_worktrees(&reg)?.available;
    rows.sort_by_key(|item| item.project.name.clone());
    for row in &rows {
        app.store.set_folder_attachment(&reg, row, true)?;
    }
    app.activity = Activity::SourceControl;
    let mut h = pane(app);
    let select_web = |h: &mut Window| {
        wait(h, "api-only.txt");
        h.get_by_label("Attached repository").click();
        h.run_steps(4);
        h.get_by_label("web · main").click();
        h.run_steps(4);
        wait(h, "web-only.txt");
    };
    select_web(&mut h);
    h.state_mut().refresh(None);
    assert_eq!(
        h.state().folder_tools.selected.as_deref(),
        Some(rows[1].workspace.path.as_path())
    );
    h.run_steps(3);
    wait(&mut h, "web-only.txt");
    assert!(h.query_by_label_contains("api-only.txt").is_none());
    h.state_mut()
        .select_project(Some(rows[0].project.clone()), None);
    assert!(h.state().folder_tools.selected.is_none());
    h.state_mut()
        .select_project(Some(owner), Some(folder.clone()));
    select_web(&mut h);
    // Release the Explorer's directory lock before replacing the folder on
    // Windows. Keep the panel's identity handle and selection for the refresh.
    h.state_mut().explorer = None;
    // The panel's Git reads run inside the folder. Windows moves it once they end.
    let deadline = Instant::now() + Duration::from_secs(20);
    while let Err(error) = fs::rename(&folder, tmp.path().join("previous")) {
        if error.kind() != io::ErrorKind::PermissionDenied || Instant::now() > deadline {
            return Err(error);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    fs::create_dir(&folder)?;
    h.state_mut().refresh(Some(&folder));
    assert!(h.state().folder_tools.selected.is_none());
    assert!(h.state().folder_tools.snapshot.is_none());
    Ok(())
}

fn outside(temp: &Path) -> io::Result<(Desktop, PathBuf, PathBuf)> {
    let root = ruca_workspace::canonical_path(temp)?;
    let store = Store::new(root.join("profile"));
    let folder = root.join("folder");
    let primary = root.join("sibling");
    let checkout = root.join("linked");
    fs::create_dir(&folder)?;
    fs::create_dir(&primary)?;
    git(&primary, &["init", "-q", "-b", "main", "--template="])?;
    git(
        &primary,
        &["commit", "-q", "--allow-empty", "-m", "initial"],
    )?;
    let group = store.create_group("Team", None, None)?;
    let owner = store.add_as(&folder, ruca_workspace::ProjectKind::Folder)?;
    let project = store.add(&primary)?;
    store.move_group_project(&folder, Some(&group.id), None)?;
    store.move_group_project(&primary, Some(&group.id), None)?;
    store.create_worktree(&project, "topic", Some(&checkout))?;
    let reg = store.folder_registration(&folder)?;
    let chosen = store
        .folder_worktrees(&reg)?
        .available
        .into_iter()
        .find(|row| row.workspace.path == checkout)
        .unwrap();
    store.set_folder_attachment(&reg, &chosen, true)?;
    store.delete_group(&group.id)?;
    assert!(store.folder_has_attachments(&reg)?);
    let mut app = Desktop::new(store)?;
    app.select_project(Some(owner), Some(folder.clone()));
    assert!(app.groups.is_empty() && app.has_folder_tools());
    app.right_sidebar_open = true;
    app.listings_stale = false;
    app.settings.activity_hidden.clear();
    app.settings.activity_order.clear();
    app.settings.activity_bar_side = false;
    app.agents.clear();
    Ok((app, folder, checkout))
}

#[test]
fn an_ungrouped_folder_keeps_its_external_checkout_until_detached() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, folder, checkout) = outside(tmp.path())?;
    app.activity = Activity::Attached;
    let mut h = pane(app);
    wait(&mut h, "1 attached worktree");
    h.get_by_label("Detach worktree").click();
    let deadline = Instant::now() + Duration::from_secs(15);
    while h.state().has_folder_tools() {
        h.run_steps(3);
        assert!(
            Instant::now() < deadline,
            "{:?}",
            h.state().folder_tools.error
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    h.run_steps(3);
    assert!(h.state().activity == Activity::Explorer);
    assert!(checkout.is_dir());
    let store = &h.state().store;
    assert!(!store.folder_has_attachments(&store.folder_registration(&folder)?)?);
    Ok(())
}

#[test]
fn an_external_attachment_follows_working_files_index_and_commits_alongside_the_folder()
-> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, folder, checkout) = outside(tmp.path())?;
    app.activity = Activity::SourceControl;
    app.follows_disk = true;
    let mut h = pane(app);
    wait(&mut h, "No uncommitted changes.");
    assert!(h.state().watch.is_some());
    assert!(h.state().folder_tools.watch(Some(&folder)).is_some());
    fs::write(checkout.join("outside-only.txt"), "edit\n")?;
    wait(&mut h, "outside-only.txt");
    assert!(
        h.query_by_label_contains("Staged changes, 1 files")
            .is_none()
    );
    git(&checkout, &["add", "outside-only.txt"])?;
    wait(&mut h, "Staged changes, 1 files");
    git(&checkout, &["commit", "-q", "-m", "Saved outside"])?;
    wait(&mut h, "No uncommitted changes.");
    fs::write(folder.join("outer.txt"), "workspace\n")?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while !h
        .state()
        .explorer
        .as_ref()
        .unwrap()
        .rows()
        .iter()
        .any(|r| r.path == Path::new("outer.txt"))
    {
        h.run_steps(2);
        assert!(Instant::now() < deadline, "outer folder stopped refreshing");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(h.state().workspace.as_ref(), Some(&folder));
    assert_eq!(h.state().folder_tools.selected.as_ref(), Some(&checkout));
    // Another window detaches the last sibling. The closed panel must not
    // leave a watcher on it, and the outer folder stays open.
    let store = h.state().store.clone();
    let reg = store.folder_registration(&folder)?;
    let item = store.folder_worktrees(&reg)?.attached.remove(0);
    store.set_folder_attachment(&reg, &item, false)?;
    h.state_mut().refresh(Some(&folder));
    assert!(h.state().folder_tools.watching.is_none());
    assert!(h.state().folder_tools.selected.is_none());
    assert!(h.state().watch.is_some());
    assert!(!h.state().has_folder_tools());
    Ok(())
}

#[test]
fn a_group_folder_can_attach_open_and_detach_an_existing_checkout_without_changing_files()
-> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (app, folder) = fixture(tmp.path())?;
    let mut h = pane(app);
    wait(&mut h, "No attached worktrees yet");
    h.get_by_label("Attach worktree").click();
    h.run_steps(4);
    h.get_by_label("api · main").click();
    h.run_steps(3);
    wait(&mut h, "1 attached worktree");
    assert_eq!(h.state().workspace.as_ref(), Some(&folder));
    h.get_by_label("Detach worktree").click();
    h.run_steps(3);
    wait(&mut h, "No attached worktrees yet");
    assert_eq!(fs::read_to_string(folder.join("api/api-only.txt"))?, "api");
    h.get_by_label("Attach worktree").click();
    h.run_steps(4);
    h.get_by_label("web · main").click();
    h.run_steps(3);
    wait(&mut h, "1 attached worktree");
    h.get_by_label("web · main").click();
    h.run_steps(4);
    assert_eq!(h.state().workspace, Some(folder.join("web")));
    assert!(h.state().activity == Activity::Explorer);
    assert!(h.state().sessions.list()?.is_empty());
    Ok(())
}

#[test]
fn folder_source_control_shows_the_selected_repositories_own_files_and_opens_on_the_right_owner()
-> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, folder) = fixture(tmp.path())?;
    let reg = app.store.folder_registration(&folder)?;
    let mut rows = app.store.folder_worktrees(&reg)?.available;
    rows.sort_by_key(|row| row.project.name.clone());
    for row in &rows {
        app.store.set_folder_attachment(&reg, row, true)?;
    }
    app.activity = Activity::SourceControl;
    let mut h = pane(app);
    wait(&mut h, "2 attached worktrees");
    wait(&mut h, "api-only.txt");
    assert!(h.query_by_label_contains("web-only.txt").is_none());
    assert_eq!(h.state().workspace.as_ref(), Some(&folder));
    h.get_by_label("Attached repository").click();
    h.run_steps(4);
    h.get_by_label("web · main").click();
    h.run_steps(4);
    wait(&mut h, "web-only.txt");
    assert!(h.query_by_label_contains("api-only.txt").is_none());
    assert_eq!(h.state().workspace.as_ref(), Some(&folder));
    h.get_by_label("Open attached workspace").click();
    h.run_steps(4);
    assert_eq!(h.state().workspace, Some(folder.join("web")));
    assert!(h.state().activity == Activity::SourceControl);
    Ok(())
}

#[test]
fn new_attached_worktree_has_the_selected_repository_and_an_explicit_folder_target()
-> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (app, folder) = fixture(tmp.path())?;
    let mut h = pane(app);
    wait(&mut h, "No attached worktrees yet");
    h.get_by_label("New worktree").click();
    h.run_steps(4);
    h.get_by_label("api").click();
    h.run_steps(4);
    let Some(Form::Worktree {
        project, source, ..
    }) = &h.state().form
    else {
        panic!("Expected checkout form")
    };
    assert_eq!(project.path, folder.join("api"));
    let (owner, _) = source.folder.as_ref().expect("folder assignment");
    assert_eq!(
        owner.folder_workspace_id,
        h.state()
            .store
            .folder_registration(&folder)?
            .folder_workspace_id
    );
    assert!(!source.skip_attach);
    let web = h.state().store.get(&folder.join("web"))?;
    h.state_mut().switch_worktree_project(web.clone());
    h.run_steps(3);
    let Some(Form::Worktree {
        project, source, ..
    }) = &h.state().form
    else {
        panic!("missing switched worktree form");
    };
    assert_eq!(project, &web);
    assert!(source.folder.is_some() && !source.skip_attach);
    h.get_by_label("Attach to Feature");
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().form.is_none());
    assert_eq!(h.state().workspace, Some(folder));
    Ok(())
}

#[test]
fn folder_tabs_fit_the_overflow_menu_and_keep_the_standard_git_tabs() {
    let settings: Settings = serde_json::from_str("{}").unwrap();
    assert!(
        workspace_items(false, true)
            .iter()
            .any(|item| item.0 == Activity::Attached)
    );
    assert!(
        workspace_items(false, true)
            .iter()
            .any(|item| item.0 == Activity::SourceControl)
    );
    assert!(
        workspace_items(false, true)
            .iter()
            .any(|item| item.0 == Activity::Checks)
    );
    assert_eq!(workspace_items(false, false).len(), 3);
    assert_eq!(workspace_items(true, false).len(), 5);
    assert!(settings.activity_hidden.is_empty());
}

#[test]
fn stage_all_rechecks_the_attachment_even_if_the_sidebar_is_still_open() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, folder) = fixture(tmp.path())?;
    let reg = app.store.folder_registration(&folder)?;
    let api = app
        .store
        .folder_worktrees(&reg)?
        .available
        .into_iter()
        .find(|w| w.project.name == "api")
        .unwrap();
    app.store.set_folder_attachment(&reg, &api, true)?;
    app.activity = Activity::SourceControl;
    let mut h = pane(app);
    wait(&mut h, "api-only.txt");
    let store = h.state().store.clone();
    let current = store.folder_worktrees(&reg)?.attached.remove(0);
    store.set_folder_attachment(&reg, &current, false)?;
    h.get_by_label("Stage all").click();
    h.run_steps(4);
    wait(&mut h, "The attached worktree changed");
    let index = Command::new("git")
        .current_dir(&api.workspace.path)
        .args(["diff", "--cached", "--name-only"])
        .output()?;
    assert!(index.status.success() && index.stdout.is_empty());
    assert_eq!(
        fs::read_to_string(api.workspace.path.join("api-only.txt"))?,
        "api"
    );
    Ok(())
}
