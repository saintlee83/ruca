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
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["commit", "-q", "--allow-empty", "-m", "initial"],
        ] {
            let output = Command::new("git")
                .current_dir(&repo)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .output()?;
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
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
