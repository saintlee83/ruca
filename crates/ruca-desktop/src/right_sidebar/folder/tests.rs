use super::*;

mod shared_commit;

use crate::{Form, configure_style, state::Settings};
use egui::accesskit::Role;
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
    let deadline = Instant::now() + Duration::from_secs(60);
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
    // Checks shows one repository at a time.
    app.activity = Activity::Checks;
    let mut h = pane(app);
    let web = rows[1].workspace.path.clone();
    let select_web = |h: &mut Window| {
        // Past the frame drawn before the project changed.
        h.run_steps(3);
        wait(h, "Attached repository");
        h.get_by_label("Attached repository").click();
        h.run_steps(4);
        h.get_by_label("web · main").click();
        h.run_steps(4);
        assert_eq!(h.state().folder_tools.selected.as_ref(), Some(&web));
    };
    select_web(&mut h);
    h.state_mut().refresh(None);
    assert_eq!(
        h.state().folder_tools.selected.as_deref(),
        Some(rows[1].workspace.path.as_path())
    );
    h.run_steps(3);
    wait(&mut h, "Attached repository");
    assert_eq!(h.state().folder_tools.selected.as_ref(), Some(&web));
    h.state_mut()
        .select_project(Some(rows[0].project.clone()), None);
    assert!(h.state().folder_tools.selected.is_none());
    h.state_mut()
        .select_project(Some(owner), Some(folder.clone()));
    select_web(&mut h);
    // Release the Explorer's directory lock before replacing the folder on
    // Windows. Keep the panel's identity handle and selection for the refresh.
    h.state_mut().explorer = None;
    rename(&folder, &tmp.path().join("previous"))?;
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
    let deadline = Instant::now() + Duration::from_secs(60);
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
    assert!(
        h.state_mut()
            .folder_tools
            .watches(Some(&folder))
            .next()
            .is_some()
    );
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
    // Out of sight the tree is only told to read the folder again.
    h.state_mut().explorer.as_mut().unwrap().settle()?;
    fs::write(folder.join("outer.txt"), "workspace\n")?;
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let tree = h.state_mut().explorer.as_mut().unwrap();
        if !tree.settled() {
            tree.settle()?;
            if tree.rows().iter().any(|r| r.path == Path::new("outer.txt")) {
                break;
            }
        }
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
    assert!(h.state().folder_tools.watching.is_empty());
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

/// Both repositories attached, with `both.txt` changed in each, and the window on it.
fn attached_pair(temp: &Path) -> io::Result<(Window, PathBuf)> {
    let (app, folder) = attached_app(temp)?;
    Ok((tall(app), folder))
}

fn attached_app(temp: &Path) -> io::Result<(Desktop, PathBuf)> {
    let (mut app, folder) = fixture(temp)?;
    let reg = app.store.folder_registration(&folder)?;
    let mut rows = app.store.folder_worktrees(&reg)?.available;
    rows.sort_by_key(|row| row.project.name.clone());
    for row in &rows {
        app.store.set_folder_attachment(&reg, row, true)?;
        let repo = &row.workspace.path;
        for (key, value) in [
            ("user.name", "t"),
            ("user.email", "t@example.invalid"),
            ("commit.gpgsign", "false"),
        ] {
            git(repo, &["config", key, value])?;
        }
        fs::write(repo.join("both.txt"), &row.project.name)?;
    }
    app.activity = Activity::SourceControl;
    Ok((app, folder))
}

/// Two unfolded sections are taller than a usual window.
fn tall(app: Desktop) -> Window {
    let mut h = pane(app);
    h.set_size(vec2(1280., 1800.));
    h
}

/// Windows moves a folder once the panel's Git reads in it end.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(60);
    while let Err(error) = fs::rename(from, to) {
        if error.kind() != io::ErrorKind::PermissionDenied || Instant::now() > deadline {
            return Err(error);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

fn until(h: &mut Window, what: &str, ready: impl Fn(&Window) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !ready(h) {
        h.run_steps(3);
        assert!(Instant::now() < deadline, "waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
    h.run_steps(2);
}

/// The control of this label in the section from the top.
fn click_nth(h: &mut Window, label: &str, section: usize) {
    // A section that reads its changes again has none for a moment.
    until(h, label, |h| {
        h.query_all_by_label(label).nth(section).is_some()
    });
    let at = h
        .query_all_by_label(label)
        .nth(section)
        .unwrap()
        .rect()
        .center();
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.run_steps(2);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    h.run_steps(3);
}

fn type_message(h: &mut Window, text: &str, section: usize) {
    let mut fields = h.query_all_by_role(Role::MultilineTextInput);
    let field = fields.nth(section).expect("a message for each repository");
    let pos = field.rect().center();
    drop(fields);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    h.input_mut().events.push(egui::Event::Text(text.into()));
    h.run_steps(2);
}

fn has(h: &Window, label: &str) -> bool {
    h.query_all_by_label_contains(label).next().is_some()
}

fn read(repo: &Path, args: &[&str]) -> io::Result<String> {
    let out = Command::new("git").current_dir(repo).args(args).output()?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[test]
fn every_attached_repository_shows_its_changes_and_acts_on_itself() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, folder) = attached_pair(tmp.path())?;
    wait(&mut h, "api · main, 2 changes");
    wait(&mut h, "web · main, 2 changes");
    assert!(has(&h, "api-only.txt") && has(&h, "web-only.txt"));
    let (api, web) = (folder.join("api"), folder.join("web"));
    // The same path is in both. Each row and header reaches its own repository.
    click_nth(&mut h, "Stage all", 1);
    wait(&mut h, "Staged changes, 2 files");
    assert_eq!(read(&api, &["diff", "--cached", "--name-only"])?, "");
    assert_eq!(
        read(&web, &["diff", "--cached", "--name-only"])?,
        "both.txt\nweb-only.txt\n"
    );
    // The message is written for one repository, and Commit commits that one.
    type_message(&mut h, "Web alone", 1);
    click_nth(&mut h, "Commit", 1);
    wait(&mut h, "web · main, No changes");
    assert_eq!(read(&web, &["log", "-1", "--format=%s"])?, "Web alone\n");
    assert_eq!(read(&api, &["log", "-1", "--format=%s"])?, "initial\n");
    assert!(has(&h, "api · main, 2 changes"));
    assert_eq!(h.state().workspace.as_ref(), Some(&folder));
    Ok(())
}

#[test]
fn a_discard_names_its_repository_and_leaves_the_same_path_elsewhere() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, folder) = attached_pair(tmp.path())?;
    wait(&mut h, "api · main, 2 changes");
    wait(&mut h, "web · main, 2 changes");
    click_nth(&mut h, "Discard all", 1);
    h.get_by_label("Discard changes?");
    h.get_by_label("web · main");
    assert!(h.query_by_label("api · main").is_none());
    crate::review::wait_for_discard(&mut h);
    click_nth(&mut h, "Discard", 0);
    wait(&mut h, "web · main, No changes");
    assert!(!folder.join("web/both.txt").exists());
    assert_eq!(fs::read_to_string(folder.join("api/both.txt"))?, "api");
    assert!(folder.join("api/api-only.txt").exists());
    Ok(())
}

#[test]
fn a_section_folds_keeps_its_draft_and_opens_its_own_workspace_and_diff() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, folder) = attached_pair(tmp.path())?;
    wait(&mut h, "api · main, 2 changes");
    wait(&mut h, "web · main, 2 changes");
    h.get_by_label("api · main, 2 changes").click();
    h.run_steps(3);
    assert!(!has(&h, "api-only.txt") && has(&h, "web-only.txt"));
    // A change in a folded repository still reaches its header, and does not unfold it.
    fs::write(folder.join("api/third.txt"), "new")?;
    h.state_mut().review.invalidate();
    wait(&mut h, "api · main, 3 changes");
    assert!(!has(&h, "third.txt"));
    type_message(&mut h, "Still a draft", 0);
    // View all opens the diff in the workspace of the section it was pressed in.
    h.get_by_label("View all").click();
    h.run_steps(4);
    let web = folder.join("web");
    assert_eq!(h.state().workspace.as_ref(), Some(&web));
    assert!(matches!(
        h.state().benches[&web].front(),
        Some(Tab::Changes)
    ));
    wait(&mut h, "web-only.txt");
    assert!(!has(&h, "api-only.txt"));
    let message = h.get_by_role(Role::MultilineTextInput);
    assert_eq!(message.value().as_deref(), Some("Still a draft"));
    Ok(())
}

#[test]
fn a_change_in_an_attached_repository_is_shown_in_the_explorer_of_its_own_workspace()
-> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, folder) = attached_pair(tmp.path())?;
    wait(&mut h, "api · main, 2 changes");
    wait(&mut h, "web · main, 2 changes");
    let mut rows = h.query_all_by_label("both.txt");
    rows.nth(1).unwrap().click_secondary();
    drop(rows);
    h.run_steps(3);
    h.get_by_label("Open in File Explorer").click();
    h.run_steps(4);
    let app = h.state();
    assert_eq!(app.workspace, Some(folder.join("web")));
    assert!(app.activity == Activity::Explorer);
    assert_eq!(app.tree_selection, [PathBuf::from("both.txt")]);
    Ok(())
}

#[test]
fn a_missing_or_merging_repository_says_so_in_its_own_section() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (app, folder) = attached_app(tmp.path())?;
    let (api, web) = (folder.join("api"), folder.join("web"));
    git(&web, &["add", "both.txt"])?;
    git(&web, &["commit", "-q", "-m", "ours"])?;
    git(&web, &["switch", "-q", "-c", "other", "HEAD~1"])?;
    fs::write(web.join("both.txt"), "theirs")?;
    git(&web, &["add", "both.txt"])?;
    git(&web, &["commit", "-q", "-m", "theirs"])?;
    git(&web, &["switch", "-q", "main"])?;
    let merged = Command::new("git")
        .current_dir(&web)
        .args(["merge", "-q", "other"])
        .output()?;
    assert!(!merged.status.success(), "the merge conflicts");
    let mut h = tall(app);
    wait(&mut h, "api · main, 2 changes");
    // Git no longer finds a repository where the listed checkout was.
    rename(&api.join(".git"), &api.join("git-away"))?;
    h.state_mut().review.invalidate();
    wait(&mut h, "web · main, Merge in progress");
    wait(&mut h, "Abort merge…");
    wait(&mut h, "api · main, Unavailable");
    // A new list cannot name its branch, and keeps the attachment in view.
    h.get_by_label("Refresh attached worktrees").click();
    h.run_steps(3);
    wait(&mut h, "api, Unavailable");
    wait(&mut h, "2 attached worktrees");
    wait(&mut h, "web · main, Merge in progress");
    rename(&api.join("git-away"), &api.join(".git"))?;
    h.get_by_label("Refresh attached worktrees").click();
    h.run_steps(3);
    wait(&mut h, "api · main, 2 changes");
    Ok(())
}

#[test]
fn another_checkout_at_the_same_path_does_not_inherit_the_section() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, folder) = attached_pair(tmp.path())?;
    wait(&mut h, "web · main, 2 changes");
    click_nth(&mut h, "Discard all", 1);
    h.get_by_label("Discard changes?");
    let store = h.state().store.clone();
    let reg = store.folder_registration(&folder)?;
    let web = |items: Vec<AttachedWorktree>| {
        let mut items = items.into_iter();
        items.find(|item| item.project.name == "web").unwrap()
    };
    let old = web(store.folder_worktrees(&reg)?.attached);
    store.set_folder_attachment(&reg, &old, false)?;
    // Attachments are told apart by their time too.
    std::thread::sleep(Duration::from_millis(1100));
    let again = web(store.folder_worktrees(&reg)?.available);
    store.set_folder_attachment(&reg, &again, true)?;
    h.state_mut().refresh(Some(&folder));
    until(&mut h, "the new section", |h| {
        h.query_by_label("Discard changes?").is_none() && has(h, "web · main, 2 changes")
    });
    assert!(folder.join("web/both.txt").exists());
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

/// Each repository of a folder can be another project, with rules of its own.
#[test]
fn an_attached_repository_s_changes_are_written_with_its_own_project_s_rules() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, folder) = fixture(tmp.path())?;
    let reg = app.store.folder_registration(&folder)?;
    let rows = app.store.folder_worktrees(&reg)?.available;
    let item = rows.iter().find(|item| item.project.name == "api").unwrap();
    app.settings.source_control_agent = crate::review::custom_command::CHOICE.into();
    app.settings.source_control_command = "general".into();
    let own = serde_json::from_str(r#"{"command": "of api", "draft": true}"#)?;
    let key = item.project.path.to_string_lossy().into_owned();
    app.settings.project_rules.insert(key, own);
    let ctx = egui::Context::default();
    configure_style(&ctx);
    let used = |app: &Desktop| {
        let agent = app.review.commit_agent.clone();
        (
            agent.unwrap().command.unwrap(),
            crate::pulls::Writing::drafts(&ctx),
        )
    };
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            app.attached_changes(ui, &reg, item, false);
            assert_eq!(used(&app), ("of api".to_owned(), true));
            let web = rows.iter().find(|item| item.project.name == "web");
            app.attached_changes(ui, &reg, web.unwrap(), false);
            assert_eq!(used(&app), ("general".to_owned(), false));
        });
    });
    Ok(())
}
