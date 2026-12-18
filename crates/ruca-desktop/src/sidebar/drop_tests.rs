//! Real primary pointer events and an isolated, local Git catalog.
use super::*;
use crate::{Store, configure_style, tabs::Tabs};
use egui::{Event, PointerButton, Pos2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use std::{
    fs,
    process::Command as Process,
    time::{Duration, Instant},
};

type Window = Harness<'static, Desktop>;

fn git(path: &Path, args: &[&str]) -> io::Result<()> {
    let out = Process::new("git")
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
fn listing(app: &Desktop, project: &Project) -> io::Result<Listing> {
    Ok(Listing {
        workspaces: app.store.workspaces(project, false)?,
        metadata: app.store.project_metadata(project)?,
        pulls: Default::default(),
        pulls_at: Instant::now(),
        failed: None,
    })
}
fn fixture(dir: &Path) -> io::Result<Desktop> {
    let repo = dir.join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    git(&repo, &["commit", "--allow-empty", "-qm", "initial"])?;
    for branch in ["side", "child", "review", "pinned"] {
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                &format!("../{branch}"),
            ],
        )?;
    }
    let store = Store::new(dir.join("state"));
    store.add(&repo)?;
    let project = store.list()?.remove(0);
    let workspaces = store.workspaces(&project, false)?;
    let branch = |name: &str| {
        workspaces
            .iter()
            .find(|w| w.branch.as_deref() == Some(name))
            .unwrap()
            .path
            .clone()
    };
    for w in &workspaces {
        let status = match w.branch.as_deref().unwrap() {
            "review" => "in-review",
            "pinned" => "completed",
            _ => "todo",
        };
        store.workspace_metadata(
            &project,
            w,
            Patch {
                status: Some(status.into()),
                pinned: Some(w.branch.as_deref() == Some("pinned")),
                ..Default::default()
            },
        )?;
    }
    store.set_parent(&project, &branch("child"), Some(&branch("side")))?;
    let mut app = Desktop::new(store)?;
    let mut tabs = Tabs::new(vec![Tab::new_chat(), Tab::Browser, Tab::new_chat()], 0);
    tabs.move_to_group(2, true, false, false);
    let path = app.workspace.clone().unwrap();
    app.benches.insert(path, tabs);
    app.settings.group_by_workspace_status = true;
    app.settings.sort_by_name = true;
    app.settings.sort_by_activity = false;
    app.settings.hide_sleeping_workspaces = false;
    app.listings_job = None;
    app.listings_stale = false;
    app.scroll_to_current = false;
    Ok(app)
}

fn paint(app: Desktop) -> Window {
    let mut h = Harness::builder().with_size(vec2(322., 980.)).build_state(
        |ctx, app: &mut Desktop| {
            let p = theme::palette(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                app.project_list(
                    ui,
                    &p,
                    RowFill {
                        hover: p.hover(p.sidebar),
                        current: p.sidebar_accent,
                    },
                );
            });
        },
        app,
    );
    configure_style(&h.ctx);
    h.run_steps(4);
    h
}
fn path(h: &Window, branch: &str) -> PathBuf {
    h.state()
        .workspaces
        .iter()
        .find(|w| w.branch.as_deref() == Some(branch))
        .unwrap()
        .path
        .clone()
}
fn meta<'a>(h: &'a Window, branch: &str) -> &'a Metadata {
    &h.state().metadata[&path(h, branch)]
}
fn point(h: &Window, label: &str) -> Pos2 {
    h.get_all_by_label(label)
        .find(|n| n.accesskit_node().role() == egui::accesskit::Role::Button)
        .unwrap_or_else(|| panic!("missing card or header {label}"))
        .rect()
        .center()
}
fn pointer(h: &mut Window, pos: Pos2, pressed: Option<bool>) {
    h.input_mut().events.push(Event::PointerMoved(pos));
    if let Some(pressed) = pressed {
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
    }
    h.run_steps(2);
}
fn start(h: &mut Window, from: &str, to: Pos2) {
    let from = point(h, from);
    pointer(h, from, None);
    pointer(h, from, Some(true));
    pointer(h, to, None);
}
fn wait(h: &mut Window) {
    let deadline = Instant::now() + Duration::from_secs(12);
    while h.state().ordering.is_some() {
        assert!(Instant::now() < deadline, "store did not settle");
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(2);
    }
    h.run_steps(2);
}
fn drag(h: &mut Window, from: &str, to: &str) {
    let target = point(h, to);
    start(h, from, target);
    pointer(h, target, Some(false));
    wait(h);
    assert!(h.state().error.is_none(), "{:?}", h.state().error);
}

#[test]
fn expanded_status_moves_the_subtree_durably_and_back_restores_sort_without_reopening_tabs()
-> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = paint(fixture(dir.path())?);
    let owner = h.state().workspace.clone().unwrap();
    let selected = |app: &Desktop| {
        let tabs = &app.benches[&owner];
        (
            tabs.front,
            tabs.group_fronts().unwrap(),
            tabs.list.iter().map(Tab::key).collect::<Vec<_>>(),
        )
    };
    let before = selected(h.state());
    assert_eq!(
        h.get_by_label("In review")
            .accesskit_node()
            .data()
            .is_expanded(),
        Some(true)
    );
    drag(&mut h, "side", "In review");
    assert_eq!(h.state().workspace.as_ref(), Some(&owner));
    assert_eq!(selected(h.state()), before);
    assert!(h.state().next.is_none());
    assert_eq!(meta(&h, "side").status.as_deref(), Some("in-review"));
    assert_eq!(meta(&h, "child").status.as_deref(), Some("in-review"));
    assert_eq!(
        meta(&h, "child").parent.as_deref(),
        Some(path(&h, "side").as_path())
    );
    assert!(!h.state().settings.sort_by_name);
    assert_eq!(h.state().manual_switch, Some((true, false)));
    assert!(point(&h, "side").y < point(&h, "review").y);
    assert!(point(&h, "child").y < point(&h, "review").y);
    let project = h.state().project.as_ref().unwrap();
    let saved = h.state().store.project_metadata(project)?;
    assert_eq!(
        saved[&path(&h, "side")].status.as_deref(),
        Some("in-review")
    );
    assert!(
        saved[&path(&h, "side")].runtime_sort_order > saved[&path(&h, "review")].runtime_sort_order
    );
    h.ctx
        .data_mut(|d| d.insert_temp(egui::Id::new(BACK_TO_SORT), true));
    h.run_steps(3);
    assert!(h.state().settings.sort_by_name);
    assert!(point(&h, "review").y < point(&h, "side").y);
    assert_eq!(selected(h.state()), before);
    Ok(())
}

#[test]
fn pin_reveals_the_section_keeps_status_and_only_pins_the_requested_card() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = paint(fixture(dir.path())?);
    h.get_by_label("Pinned").click();
    h.run_steps(2);
    assert!(h.query_by_label("pinned").is_none());
    drag(&mut h, "side", "Pinned");
    assert!(meta(&h, "side").pinned);
    assert!(!meta(&h, "child").pinned);
    assert_eq!(meta(&h, "side").status.as_deref(), Some("todo"));
    assert!(point(&h, "child").y < point(&h, "Todo").y);
    assert!(h.state().settings.sort_by_name && h.state().manual_switch.is_none());
    drag(&mut h, "side", "In review");
    assert!(meta(&h, "side").pinned);
    assert_eq!(meta(&h, "side").status.as_deref(), Some("in-review"));
    assert_eq!(meta(&h, "side").runtime_sort_order, None);
    assert!(h.state().settings.sort_by_name && h.state().manual_switch.is_none());
    Ok(())
}

#[test]
fn folded_header_changes_status_without_order_and_folds_survive_switching_views() -> io::Result<()>
{
    let dir = tempfile::tempdir()?;
    let mut h = paint(fixture(dir.path())?);
    h.get_by_label("Hide 1 child workspace").click();
    h.run_steps(2);
    h.get_by_label("In review").click();
    h.run_steps(2);
    assert_eq!(
        h.get_by_label("In review")
            .accesskit_node()
            .data()
            .is_expanded(),
        Some(false)
    );
    drag(&mut h, "side", "In review");
    assert_eq!(meta(&h, "side").status.as_deref(), Some("in-review"));
    assert_eq!(meta(&h, "side").runtime_sort_order, None);
    assert_eq!(
        meta(&h, "child").parent.as_deref(),
        Some(path(&h, "side").as_path())
    );
    assert!(h.state().settings.sort_by_name && h.state().manual_switch.is_none());
    assert!(h.query_by_label("side").is_none());
    h.state_mut().settings.group_by_workspace_status = false;
    h.run_steps(3);
    h.get_by_label("Show 1 child workspace");
    assert!(h.query_by_label("child").is_none());
    h.state_mut().settings.group_by_workspace_status = true;
    h.run_steps(3);
    assert!(h.query_by_label("side").is_none());
    h.get_by_label("In review").click();
    h.run_steps(2);
    h.get_by_label("Show 1 child workspace");
    assert!(h.query_by_label("child").is_none());
    Ok(())
}

#[test]
fn outside_escape_and_stale_metadata_never_commit_or_change_sort() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = paint(fixture(dir.path())?);
    let target = point(&h, "In review");
    start(&mut h, "side", target);
    pointer(&mut h, pos2(900., target.y), Some(false));
    wait(&mut h);
    assert_eq!(meta(&h, "side").status.as_deref(), Some("todo"));
    start(&mut h, "side", target);
    h.key_press(Key::Escape);
    h.run_steps(2);
    pointer(&mut h, target, Some(false));
    wait(&mut h);
    assert_eq!(meta(&h, "side").status.as_deref(), Some("todo"));
    start(&mut h, "side", target);
    let project = h.state().project.clone().unwrap();
    let child = h
        .state()
        .workspaces
        .iter()
        .find(|w| w.branch.as_deref() == Some("child"))
        .unwrap();
    h.state().store.workspace_metadata(
        &project,
        child,
        Patch {
            status: Some("completed".into()),
            ..Default::default()
        },
    )?;
    pointer(&mut h, target, Some(false));
    wait(&mut h);
    assert!(h.state().error.as_deref().unwrap().contains("changed"));
    let saved = h.state().store.project_metadata(&project)?;
    assert_eq!(saved[&path(&h, "side")].status.as_deref(), Some("todo"));
    assert_eq!(
        saved[&path(&h, "child")].status.as_deref(),
        Some("completed")
    );
    assert!(saved.values().all(|m| m.runtime_sort_order.is_none()));
    assert!(h.state().manual_switch.is_none() && h.state().settings.sort_by_name);
    Ok(())
}

fn another(app: &mut Desktop, dir: &Path) -> io::Result<Project> {
    let folder = dir.join("another");
    fs::create_dir(&folder)?;
    let project = app.store.add(&folder)?;
    let w = app.store.workspaces(&project, false)?.remove(0);
    app.store.workspace_metadata(
        &project,
        &w,
        Patch {
            name: Some("Another card".into()),
            status: Some("in-review".into()),
            ..Default::default()
        },
    )?;
    app.projects = app.store.list()?;
    app.listings
        .insert(project.path.clone(), listing(app, &project)?);
    Ok(project)
}

#[test]
fn a_waiting_drop_keeps_its_original_owner_and_ignores_a_second_gesture() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut app = fixture(dir.path())?;
    let other = another(&mut app, dir.path())?;
    let project = app.project.clone().unwrap();
    app.listings
        .insert(project.path.clone(), listing(&app, &project)?);
    let mut h = paint(app);
    let source = path(&h, "side");
    let profile = h.state().store.profile_dir();
    let file = fs::File::options()
        .read(true)
        .write(true)
        .open(profile.join("projects.lock"))?;
    file.lock()?;
    let target = point(&h, "In review");
    start(&mut h, "side", target);
    pointer(&mut h, target, Some(false));
    assert!(h.state().ordering.is_some());
    assert_eq!(meta(&h, "side").status.as_deref(), Some("todo"));
    assert!(h.state().settings.sort_by_name);
    let pin = point(&h, "Pinned");
    start(&mut h, "main", pin);
    pointer(&mut h, pin, Some(false));
    let app = h.state_mut();
    app.project = Some(other.clone());
    app.workspace = Some(other.path.clone());
    app.workspaces = app.listings[&other.path].workspaces.clone();
    app.metadata = app.listings[&other.path].metadata.clone();
    file.unlock()?;
    wait(&mut h);
    let app = h.state();
    assert!(app.error.is_none(), "{:?}", app.error);
    assert_eq!(app.workspace.as_ref(), Some(&other.path));
    assert!(app.settings.sort_by_name && app.manual_switch.is_none());
    assert!(!app.metadata.contains_key(&source));
    assert_eq!(
        app.metadata[&other.path].status.as_deref(),
        Some("in-review")
    );
    assert_eq!(
        app.listings[&project.path].metadata[&source]
            .status
            .as_deref(),
        Some("in-review")
    );
    assert!(!app.store.project_metadata(&project)?[&project.path].pinned);
    assert!(app.next.is_none());
    Ok(())
}

#[test]
fn project_filters_and_search_keep_shared_headers_scoped_and_preserve_hidden_ranks()
-> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut app = fixture(dir.path())?;
    let other = another(&mut app, dir.path())?;
    let project = app.project.clone().unwrap();
    app.groups = vec![serde_json::from_value(serde_json::json!({
        "id":"group","name":"Saved group","isCollapsed":false,"tabOrder":0,"projects":[project.path]
    })).unwrap()];
    app.collapsed.insert(group_key("group"));
    app.settings
        .hidden_projects
        .push(other.path.to_string_lossy().into_owned());
    let mut h = paint(app);
    h.get_by_label("side");
    assert!(h.query_by_label("Another card").is_none());
    h.state_mut().settings.hidden_projects.clear();
    h.state_mut()
        .settings
        .project_filter
        .push(project.path.to_string_lossy().into_owned());
    h.run_steps(2);
    assert!(h.query_by_label("Another card").is_none());
    h.state_mut().filter = "repo".into();
    h.run_steps(2);
    drag(&mut h, "side", "In review");
    assert_eq!(meta(&h, "side").status.as_deref(), Some("in-review"));
    assert!(meta(&h, "side").runtime_sort_order.is_none());
    assert!(h.state().settings.sort_by_name);
    let untouched = h.state().store.project_metadata(&other)?;
    assert_eq!(untouched[&other.path].runtime_sort_order, None);
    h.state_mut().filter.clear();
    h.state_mut().settings.project_filter.clear();
    h.run_steps(3);
    drag(&mut h, "Another card", "Pinned");
    assert!(h.state().listings[&other.path].metadata[&other.path].pinned);
    assert!(h.state().store.project_metadata(&other)?[&other.path].pinned);
    assert_eq!(h.state().project.as_ref(), Some(&project));
    h.state_mut().settings.group_by_workspace_status = false;
    h.run_steps(3);
    h.get_by_label("Saved group");
    assert!(h.query_by_label("side").is_none());
    assert!(h.state().collapsed.contains(&group_key("group")));
    Ok(())
}

#[test]
fn workspace_options_switches_to_status_and_restores_the_disclosure() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    assert!(!h.state().settings.group_by_workspace_status);
    h.get_by_label("Workspace options").click();
    h.run_steps(4);
    h.get_by_label("Workspace status").click();
    h.run_steps(3);
    assert!(h.state().settings.group_by_workspace_status);
    h.key_press(Key::Escape);
    h.run_steps(2);
    h.get_by_label("No status").click();
    h.run_steps(3);
    let fold = Lane::Status(None).fold_key(h.state());
    assert!(h.state().collapsed.contains(&fold));
    let profile = h.state().store.profile_dir().to_path_buf();
    h.state().snapshot(&h.ctx).store(&profile)?;
    let mut app = Desktop::new(Store::new(profile))?;
    assert!(app.settings.group_by_workspace_status);
    assert!(app.collapsed.contains(&fold));
    app.collapse_projects();
    assert!(!app.collapsed.contains(&fold));
    Ok(())
}

#[test]
fn pointer_scroll_exposes_a_distant_custom_status_and_keeps_the_grabbed_card() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut app = fixture(dir.path())?;
    let review = app
        .settings
        .board_statuses
        .iter_mut()
        .find(|status| status.id == "in-review")
        .unwrap();
    review.label = "검토 중".into();
    review.color = Some("#0ea5e9".into());
    let mut h = Harness::builder().with_size(vec2(306., 211.)).build_state(
        |ctx, app: &mut Desktop| {
            let p = theme::palette(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    app.project_list(
                        ui,
                        &p,
                        RowFill {
                            hover: p.hover(p.sidebar),
                            current: p.sidebar_accent,
                        },
                    );
                });
            });
        },
        app,
    );
    configure_style(&h.ctx);
    h.run_steps(3);
    assert!(point(&h, "검토 중").y > 211.);
    start(&mut h, "pinned", pos2(140., 198.));
    h.run_steps(40);
    let target = point(&h, "검토 중");
    assert!((8.0..203.0).contains(&target.y), "{target:?}");
    pointer(&mut h, target, None);
    pointer(&mut h, target, Some(false));
    wait(&mut h);
    assert!(meta(&h, "pinned").pinned);
    assert_eq!(meta(&h, "pinned").status.as_deref(), Some("in-review"));
    assert!(h.state().settings.sort_by_name);
    Ok(())
}
