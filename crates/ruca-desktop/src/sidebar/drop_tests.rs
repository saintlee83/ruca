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

pub(super) type Window = Harness<'static, Desktop>;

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
        pulls_at: Some(Instant::now()),
        ..Default::default()
    })
}
pub(super) fn fixture(dir: &Path) -> io::Result<Desktop> {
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
    app.settings.view.group = Group::Status;
    app.settings.view.sort = Sort::Name;
    app.settings.hide_sleeping_workspaces = false;
    app.readings = Default::default();
    app.listings_stale = false;
    app.scroll_to_current = false;
    Ok(app)
}

/// The list of projects and workspaces, alone in the window.
pub(crate) fn cards(ctx: &egui::Context, app: &mut Desktop) {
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
}

pub(super) fn paint(app: Desktop) -> Window {
    let mut h = Harness::builder()
        .with_size(vec2(322., 980.))
        .build_state(cards, app);
    configure_style(&h.ctx);
    h.run_steps(4);
    h
}
pub(super) fn path(h: &Window, branch: &str) -> PathBuf {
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
/// The cards or headers of this name, which a screen reader is told more of.
pub(super) fn cards_named<'h>(
    h: &'h Window,
    name: &'h str,
) -> impl Iterator<Item = egui_kittest::Node<'h>> {
    h.query_all_by(move |node| {
        let label = node.label().unwrap_or_default();
        let more = label.strip_prefix(name);
        node.role() == egui::accesskit::Role::Button
            && more.is_some_and(|more| more.is_empty() || more.starts_with(", "))
    })
}
pub(super) fn card<'h>(h: &'h Window, name: &'h str) -> Option<egui_kittest::Node<'h>> {
    let mut found = cards_named(h, name);
    let first = found.next();
    assert!(found.next().is_none(), "several are named {name}");
    first
}
pub(super) fn point(h: &Window, label: &str) -> Pos2 {
    cards_named(h, label)
        .next()
        .unwrap_or_else(|| panic!("missing card or header {label}"))
        .rect()
        .center()
}
pub(super) fn pointer(h: &mut Window, pos: Pos2, pressed: Option<bool>) {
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
    let deadline = Instant::now() + Duration::from_secs(60);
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
    assert!(h.state().settings.view.sort == Sort::Manual);
    assert_eq!(h.state().manual_switch, Some(Sort::Name));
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
    assert!(h.state().settings.view.sort == Sort::Name);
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
    assert!(card(&h, "pinned").is_none());
    drag(&mut h, "side", "Pinned");
    assert!(meta(&h, "side").pinned);
    assert!(!meta(&h, "child").pinned);
    assert_eq!(meta(&h, "side").status.as_deref(), Some("todo"));
    assert!(point(&h, "child").y < point(&h, "Todo").y);
    assert!(h.state().settings.view.sort == Sort::Name && h.state().manual_switch.is_none());
    drag(&mut h, "side", "In review");
    assert!(meta(&h, "side").pinned);
    assert_eq!(meta(&h, "side").status.as_deref(), Some("in-review"));
    assert_eq!(meta(&h, "side").runtime_sort_order, None);
    assert!(h.state().settings.view.sort == Sort::Name && h.state().manual_switch.is_none());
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
    assert!(h.state().settings.view.sort == Sort::Name && h.state().manual_switch.is_none());
    assert!(card(&h, "side").is_none());
    h.state_mut().settings.view.group = Group::Project;
    h.run_steps(3);
    h.get_by_label("Show 1 child workspace");
    assert!(card(&h, "child").is_none());
    h.state_mut().settings.view.group = Group::Status;
    h.run_steps(3);
    assert!(card(&h, "side").is_none());
    h.get_by_label("In review").click();
    h.run_steps(2);
    h.get_by_label("Show 1 child workspace");
    assert!(card(&h, "child").is_none());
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
    assert!(h.state().manual_switch.is_none() && h.state().settings.view.sort == Sort::Name);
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
    assert!(h.state().settings.view.sort == Sort::Name);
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
    assert!(app.settings.view.sort == Sort::Name && app.manual_switch.is_none());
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
    card(&h, "side").unwrap();
    assert!(card(&h, "Another card").is_none());
    h.state_mut().settings.hidden_projects.clear();
    h.state_mut()
        .settings
        .project_filter
        .push(project.path.to_string_lossy().into_owned());
    h.run_steps(2);
    assert!(card(&h, "Another card").is_none());
    h.state_mut().filter = "repo".into();
    h.run_steps(2);
    drag(&mut h, "side", "In review");
    assert_eq!(meta(&h, "side").status.as_deref(), Some("in-review"));
    assert!(meta(&h, "side").runtime_sort_order.is_none());
    assert!(h.state().settings.view.sort == Sort::Name);
    let untouched = h.state().store.project_metadata(&other)?;
    assert_eq!(untouched[&other.path].runtime_sort_order, None);
    h.state_mut().filter.clear();
    h.state_mut().settings.project_filter.clear();
    h.run_steps(3);
    drag(&mut h, "Another card", "Pinned");
    assert!(h.state().listings[&other.path].metadata[&other.path].pinned);
    assert!(h.state().store.project_metadata(&other)?[&other.path].pinned);
    assert_eq!(h.state().project.as_ref(), Some(&project));
    h.state_mut().settings.view.group = Group::Project;
    h.run_steps(3);
    h.get_by_label("Saved group");
    assert!(card(&h, "side").is_none());
    assert!(h.state().collapsed.contains(&group_key("group")));
    Ok(())
}

#[test]
fn workspace_options_switches_to_status_and_restores_the_disclosure() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    assert!(h.state().settings.view.group == Group::Project);
    h.get_by_label("Workspace options").click();
    h.run_steps(4);
    h.get_by_label("Workspace status").click();
    h.run_steps(3);
    assert!(h.state().settings.view.group == Group::Status);
    h.key_press(Key::Escape);
    h.run_steps(2);
    h.get_by_label("No status").click();
    h.run_steps(3);
    let fold = Lane::Status(None).fold_key(h.state());
    assert!(h.state().collapsed.contains(&fold));
    let profile = h.state().store.profile_dir().to_path_buf();
    h.state().snapshot(&h.ctx).store(&profile)?;
    let mut app = Desktop::new(Store::new(profile))?;
    assert!(app.settings.view.group == Group::Status);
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
    assert!(h.state().settings.view.sort == Sort::Name);
    Ok(())
}

#[test]
fn both_copies_of_a_pinned_card_follow_the_muted_paths() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = fixture(root.path())?;
    app.settings.cards.repeat_pinned = true;
    let pinned = app
        .workspaces
        .iter()
        .find(|w| w.branch.as_deref() == Some("pinned"))
        .unwrap()
        .path
        .clone();
    let muted = |app: &Desktop| {
        let (rows, excluded) = app.list_rows();
        let mut paths = Vec::new();
        for section in app.card_sections(rows, &excluded) {
            if let Section::Cards(_, cards) = section {
                for ((_, w), card) in cards {
                    if card.muted {
                        paths.push(w.path.clone());
                    }
                }
            }
        }
        paths
    };
    app.settings
        .muted_workspaces
        .push(pinned.join(".").display().to_string());
    assert_eq!(muted(&app), [pinned.clone(), pinned]);
    app.settings.muted_workspaces.clear();
    assert!(muted(&app).is_empty());
    Ok(())
}

#[test]
fn ungrouped_cards_follow_pins_and_recent_activity_across_projects() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = fixture(root.path())?;
    let a = app.project.clone().unwrap();
    let folder = root.path().join("another");
    fs::create_dir(&folder)?;
    let b = app.store.add(&folder)?;
    app.projects.push(b.clone());
    app.listings.insert(b.path.clone(), listing(&app, &b)?);
    app.settings.view.group = Group::None;
    app.settings.view.sort = Sort::Recent;
    let mut h = paint(app);
    let main = path(&h, "main");
    let review = path(&h, "review");
    let side = path(&h, "side");
    let child = path(&h, "child");
    let pin = path(&h, "pinned");
    let app = h.state_mut();
    for (p, when) in [
        (&main, 5),
        (&review, 90),
        (&b.path, 80),
        (&side, 70),
        (&child, 100),
    ] {
        app.benches.entry(p.clone()).or_default().last_activity_at = Some(when);
    }
    h.run_steps(3);
    let order = |h: &Window| {
        h.state()
            .card_order
            .iter()
            .map(|(_, w)| w.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        order(&h),
        [
            pin.clone(),
            review.clone(),
            b.path.clone(),
            side.clone(),
            child.clone(),
            main.clone()
        ]
    );
    h.get_by_label("Pinned");
    assert!(h.query_by_label("No status").is_none());
    assert!(card(&h, "repo").is_none());
    let saved = h.state().snapshot(&h.ctx);
    assert_eq!(
        saved.workspace_tabs(&review).unwrap().last_activity_at,
        Some(90)
    );
    h.state_mut().saved = saved;
    h.state_mut().benches.remove(&review);
    h.run_steps(3);
    assert_eq!(order(&h)[1], review);
    h.state_mut().settings.view.sort = Sort::Project;
    h.run_steps(3);
    assert_eq!(order(&h), [pin, b.path.clone(), main, review, side, child]);
    assert_eq!(h.state().project.as_ref(), Some(&a));
    Ok(())
}

#[test]
fn pr_sections_match_the_exact_checkout_and_cannot_rewrite_review_state() -> io::Result<()> {
    use ruca_workspace::github::sidebar::{Finished, Reviews};
    let root = tempfile::tempdir()?;
    let mut app = fixture(root.path())?;
    let project = app.project.clone().unwrap();
    let mut row = listing(&app, &project)?;
    let pull = |name: &str, number, is_draft| PullRequest {
        number,
        title: name.into(),
        head_ref_name: name.into(),
        base_ref_name: "trunk".into(),
        is_draft,
    };
    let sha = app.workspaces[0].head.clone().unwrap();
    row.pulls = Reviews {
        open: vec![pull("review", 1, false), pull("side", 2, true)],
        finished: vec![
            // Closed once, and merged when it was offered again.
            Finished {
                pull: pull("main", 6, false),
                commit: sha.clone(),
                merged: false,
            },
            Finished {
                pull: pull("main", 3, false),
                commit: sha.clone(),
                merged: true,
            },
            Finished {
                pull: pull("child", 4, false),
                commit: sha,
                merged: false,
            },
            Finished {
                pull: pull("side", 5, false),
                commit: "0".repeat(40),
                merged: true,
            },
        ],
        ..Default::default()
    }
    .into();
    row.with_history = true;
    app.listings.insert(project.path.clone(), row);
    app.settings.view.group = Group::PullRequest;
    let mut h = paint(app);
    for (header, name) in [
        ("Done", "main"),
        ("In review", "review"),
        ("In progress", "side"),
        ("Closed", "child"),
    ] {
        assert!(point(&h, header).y < point(&h, name).y);
    }
    drag(&mut h, "review", "Done");
    assert_eq!(meta(&h, "review").status.as_deref(), Some("in-review"));
    assert!(h.state().ordering.is_none());
    h.get_by_label("In review").click();
    h.run_steps(3);
    assert!(card(&h, "review").is_none());
    let review = path(&h, "review");
    h.state_mut().workspace = Some(review);
    h.state_mut().scroll_to_current = true;
    h.run_steps(3);
    card(&h, "review").unwrap();
    let changed = h
        .state_mut()
        .workspaces
        .iter_mut()
        .find(|w| w.is_main)
        .unwrap();
    changed.head = Some("b".repeat(40));
    h.run_steps(3);
    assert!(h.query_by_label("Done").is_none());
    assert!(point(&h, "main").y > point(&h, "In progress").y);
    Ok(())
}

#[test]
fn manual_drag_restores_recent_and_filtered_views_never_reorder_hidden_cards() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = fixture(root.path())?;
    app.settings.view.group = Group::None;
    app.settings.view.sort = Sort::Recent;
    let mut h = paint(app);
    let first = h.state().card_order[1].1.clone();
    let name = h
        .state()
        .workspaces
        .iter()
        .find(|w| w.path == first)
        .unwrap()
        .branch
        .clone()
        .unwrap();
    let other = if name == "side" { "review" } else { "side" };
    let from = point(&h, other);
    let to = h.get_by_label(&name).rect().center_top() + vec2(0., 2.);
    pointer(&mut h, from, Some(true));
    pointer(&mut h, to, None);
    pointer(&mut h, to, Some(false));
    for _ in 0..200 {
        h.run_steps(2);
        if h.state().ordering.is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(h.state().manual_switch, Some(Sort::Recent));
    h.ctx
        .data_mut(|data| data.insert_temp(egui::Id::new(BACK_TO_SORT), true));
    h.run_steps(3);
    assert_eq!(h.state().settings.view.sort, Sort::Recent);
    h.state_mut().settings.hide_primary_workspaces = true;
    h.run_steps(3);
    assert!(card(&h, "main").is_none());
    drag(&mut h, "side", "review");
    assert_eq!(h.state().settings.view.sort, Sort::Recent);
    assert_eq!(h.state().active_filters(), 1);
    h.state_mut().clear_workspace_filters();
    h.run_steps(3);
    point(&h, "main");
    assert_eq!(h.state().settings.view.sort, Sort::Recent);
    Ok(())
}

#[test]
fn worktrees_made_by_automations_have_their_own_source_filter() -> io::Result<()> {
    use ruca_workspace::lineage::{Checkout, CreationSource};
    let root = tempfile::tempdir()?;
    let mut app = fixture(root.path())?;
    let project = app.project.clone().unwrap();
    let mut row = listing(&app, &project)?;
    let find = |name: &str| {
        let mut rows = row.workspaces.iter();
        rows.find(|w| w.branch.as_deref() == Some(name))
            .unwrap()
            .clone()
    };
    let (side, review) = (find("side"), find("review"));
    let pin = Checkout::read(&project.path, &side.path)?;
    app.store
        .record_workspace_creation(&project, &side, &pin, CreationSource::Automation)?;
    row.details = app.store.workspace_details(&project, &row.workspaces)?;
    app.listings.insert(project.path.clone(), row);
    assert!(!app.hidden_by_source(&project, &side));
    app.settings.hide_automation_workspaces = true;
    assert!(app.hidden_by_source(&project, &side));
    assert!(!app.hidden_by_source(&project, &review));
    assert_eq!(app.active_filters(), 1);
    app.clear_workspace_filters();
    assert!(!app.hidden_by_source(&project, &side));
    Ok(())
}

#[test]
fn source_filters_and_the_visibility_dialog_keep_choices_scoped_to_each_project() -> io::Result<()>
{
    use ruca_workspace::lineage::{Checkout, CreationSource};
    let root = tempfile::tempdir()?;
    let mut app = fixture(root.path())?;
    let project = app.project.clone().unwrap();
    let mut row = listing(&app, &project)?;
    for (name, source) in [
        ("side", CreationSource::Cli),
        ("review", CreationSource::Paired),
    ] {
        let ws = row
            .workspaces
            .iter()
            .find(|w| w.branch.as_deref() == Some(name))
            .unwrap();
        let check = Checkout::read(&project.path, &ws.path)?;
        app.store
            .record_workspace_creation(&project, ws, &check, source)?;
    }
    row.details = app.store.workspace_details(&project, &row.workspaces)?;
    app.listings.insert(project.path.clone(), row);
    app.settings.hide_cli_workspaces = true;
    app.settings.hide_paired_workspaces = true;
    let mut h = Harness::builder().with_size(vec2(1100., 800.)).build_state(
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
                )
            });
            app.prompt_dialog(ctx);
        },
        app,
    );
    configure_style(&h.ctx);
    h.run_steps(3);
    assert!(card(&h, "side").is_none());
    assert!(card(&h, "review").is_none());
    point(&h, "child");
    point(&h, "main");
    assert_eq!(h.state().active_filters(), 2);
    h.state_mut().clear_workspace_filters();
    h.state_mut().worktree_visibility(project.clone());
    h.run_steps(3);
    h.get_by_label("Keep hidden").click();
    h.run_steps(3);
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    point(&h, "pinned");
    assert!(h.state().settings.external_worktrees.is_empty());
    h.state_mut().worktree_visibility(project.clone());
    h.run_steps(3);
    h.get_by_label("Keep hidden").click();
    h.run_steps(3);
    h.query_all_by_label("pinned")
        .find(|node| node.accesskit_node().role() == egui::accesskit::Role::CheckBox)
        .unwrap()
        .click();
    h.run_steps(3);
    h.get_by_label("Save").click();
    h.run_steps(3);
    for label in ["main", "pinned", "side", "review"] {
        point(&h, label);
    }
    assert!(card(&h, "child").is_none());
    assert_eq!(h.state().store.workspaces(&project, false)?.len(), 5);
    let profile = h.state().store.profile_dir();
    h.state().snapshot(&h.ctx).store(profile)?;
    assert_eq!(
        crate::state::Saved::load(profile)
            .0
            .settings
            .external_worktrees,
        h.state().settings.external_worktrees
    );
    h.get_by_label("Show…").click();
    h.run_steps(3);
    h.get_by_label("Show all").click();
    h.run_steps(3);
    h.get_by_label("Save").click();
    h.run_steps(3);
    point(&h, "child");
    assert!(h.state().settings.external_worktrees.is_empty());
    Ok(())
}

#[test]
fn pinned_copies_share_a_workspace_but_have_independent_hit_targets_and_no_keyboard_duplicates()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = fixture(root.path())?;
    app.settings.cards.repeat_pinned = true;
    app.settings.view.group = Group::Project;
    let mut h = paint(app);
    let pinned = path(&h, "pinned");
    let copies = |h: &Window| {
        cards_named(h, "pinned")
            .map(|n| (n.accesskit_node().id(), n.rect()))
            .collect::<Vec<_>>()
    };
    let buttons = copies(&h);
    assert_eq!(buttons.len(), 2);
    assert_ne!(buttons[0].0, buttons[1].0);
    assert!(buttons[0].1.bottom() < buttons[1].1.top());
    assert_eq!(
        h.state()
            .card_order
            .iter()
            .filter(|(_, w)| *w == pinned)
            .count(),
        1
    );
    assert_eq!(h.state().card_order.len(), 5);
    pointer(&mut h, buttons[1].1.center(), Some(true));
    pointer(&mut h, buttons[1].1.center(), Some(false));
    assert!(matches!(h.state_mut().next.take(),Some(Navigation::Workspace(path)) if path==pinned));
    h.get_by_label("Pinned").click();
    h.run_steps(3);
    assert_eq!(copies(&h).len(), 1);
    assert_eq!(h.state().card_order.len(), 5);
    h.state_mut().settings.cards.repeat_pinned = false;
    h.run_steps(3);
    assert!(copies(&h).is_empty());
    Ok(())
}

#[test]
fn detailed_cards_render_only_enabled_project_names_links_and_pr_titles() -> io::Result<()> {
    use ruca_workspace::{lineage::WorkspaceDetails, references::Reference};
    let root = tempfile::tempdir()?;
    let mut app = fixture(root.path())?;
    let project = app.project.clone().unwrap();
    let folder = root.path().join("another");
    fs::create_dir(&folder)?;
    let second = app.store.add(&folder)?;
    app.projects.push(second.clone());
    app.listings
        .insert(second.path.clone(), listing(&app, &second)?);
    let mut rows = listing(&app, &project)?;
    let path = rows
        .workspaces
        .iter()
        .find(|w| w.branch.as_deref() == Some("review"))
        .unwrap()
        .path
        .clone();
    rows.details.insert(
        path.clone(),
        WorkspaceDetails {
            creation: None,
            identity: None,
            unnamed: None,
            links: vec![
                Reference::parse("https://github.com/acme/app/issues/42")?,
                Reference::parse("https://linear.app/acme/issue/APP-12")?,
            ],
        },
    );
    std::sync::Arc::get_mut(&mut rows.pulls)
        .unwrap()
        .open
        .push(PullRequest {
            number: 7,
            title: "Review change".into(),
            head_ref_name: "review".into(),
            base_ref_name: "main".into(),
            is_draft: false,
        });
    app.listings.insert(project.path.clone(), rows);
    app.settings.cards.style = display::Style::Review;
    let mut h = paint(app);
    let row = card(&h, "review").unwrap();
    let height = row.rect().height();
    assert!(
        row.accesskit_node()
            .description()
            .unwrap()
            .contains("Review change")
    );
    for label in ["GitHub #42", "APP-12"] {
        let chip = h.get_by_label(label).rect();
        assert!(row.rect().contains_rect(chip));
    }
    assert!(h.query_all_by_label("Project name · repo").count() >= 2);
    h.state_mut().settings.cards.issues = false;
    h.state_mut().settings.card_project_name = false;
    h.state_mut().settings.cards.style = display::Style::Minimal;
    h.run_steps(3);
    assert!(h.query_by_label("GitHub #42").is_none());
    assert!(h.query_by_label("Project name · repo").is_none());
    assert!(card(&h, "review").unwrap().rect().height() < height);
    h.state_mut().settings.cards.issues = true;
    h.state_mut().settings.compact_cards = true;
    h.run_steps(3);
    assert_eq!(card(&h, "review").unwrap().rect().height(), 32.);
    assert!(h.query_by_label("APP-12").is_none());
    Ok(())
}

#[test]
fn a_linked_pull_request_decides_the_section_and_an_unlinked_one_does_not() -> io::Result<()> {
    use ruca_workspace::github::{pull_details::lifecycle::Standing, sidebar::Linked};
    use sections::ReviewGroup;
    let root = tempfile::tempdir()?;
    let app = fixture(root.path())?;
    let mut row = listing(&app, app.project.as_ref().unwrap())?;
    let pull = |number, head: &str| PullRequest {
        number,
        title: head.into(),
        head_ref_name: head.into(),
        base_ref_name: "trunk".into(),
        is_draft: false,
    };
    let linked = |number, standing| Linked {
        pull: pull(number, "elsewhere"),
        commit: None,
        standing,
    };
    row.pulls = ruca_workspace::github::sidebar::Reviews {
        open: vec![pull(1, "review")],
        linked: vec![linked(9, Standing::Merged), linked(10, Standing::Closed)],
        ..Default::default()
    }
    .into();
    let review = app
        .workspaces
        .iter()
        .find(|w| w.branch.as_deref() == Some("review"));
    let group = |number, hidden| {
        let link = PullLink {
            repo: "team/app".into(),
            number,
            hidden,
            ..Default::default()
        };
        let review = review.unwrap();
        let at = (review.branch.as_deref(), review.head.as_deref());
        ReviewGroup::of(at, Some(&row), Some(&link))
    };
    assert_eq!(group(9, false), ReviewGroup::Done);
    assert_eq!(group(10, false), ReviewGroup::Closed);
    assert_eq!(group(1, false), ReviewGroup::InReview);
    assert_eq!(group(11, false), ReviewGroup::InProgress);
    assert_eq!(group(1, true), ReviewGroup::InProgress);
    assert_eq!(group(9, true), ReviewGroup::InReview);
    Ok(())
}
