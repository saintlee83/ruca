//! The clock is the one of the test, and no test waits for it.
use super::super::drop_tests::{Window, fixture, paint, path, point, pointer};
use super::*;
use egui::Event;
use egui_kittest::{Harness, kittest::Queryable};

fn visit(h: &mut Window, branch: &str, at: u64) {
    let path = path(h, branch);
    let tabs = h.state_mut().benches.entry(path).or_default();
    tabs.last_activity_at = Some(at);
}

/// The list by Recent at second 0: main, side, review.
fn window(root: &Path) -> io::Result<Window> {
    let mut app = fixture(root)?;
    app.settings.view.group = Group::None;
    app.settings.view.sort = Sort::Recent;
    let mut h = paint(app);
    h.input_mut().time = Some(0.0);
    for (branch, at) in [("main", 30), ("side", 20), ("review", 10)] {
        visit(&mut h, branch, at);
    }
    h.run_steps(2);
    assert_eq!(order(&h), ["main", "side", "review"]);
    Ok(h)
}

/// The workspaces as they are drawn, without the pinned one and the child.
fn order(h: &Window) -> Vec<String> {
    let app = h.state();
    let branch = |path: &PathBuf| {
        let row = app.workspaces.iter().find(|w| w.path == *path);
        row.unwrap().branch.clone().unwrap()
    };
    let shown = app.card_order.iter().map(|(_, path)| branch(path));
    shown
        .filter(|name| !["pinned", "child"].contains(&&**name))
        .collect()
}

fn enter(h: &mut Window) {
    let at = point(h, "side");
    pointer(h, at, None);
}

fn leave(h: &mut Window) {
    h.input_mut().events.push(Event::PointerGone);
    h.run_steps(2);
}

fn press(h: &mut Window, key: egui::Key) {
    h.key_press(key);
    h.run_steps(2);
}

#[test]
fn rows_stay_under_the_pointer_and_move_once_it_leaves() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    enter(&mut h);
    let under = point(&h, "side");
    visit(&mut h, "review", 40);
    h.run_steps(3);
    assert_eq!(order(&h), ["main", "side", "review"]);
    assert_eq!(point(&h, "side"), under);
    leave(&mut h);
    assert_eq!(order(&h), ["review", "main", "side"]);
    // Without the pointer it is never held.
    visit(&mut h, "side", 50);
    h.run_steps(2);
    assert_eq!(order(&h), ["side", "review", "main"]);
    Ok(())
}

#[test]
fn a_pointer_that_rests_lets_the_order_go_after_a_minute_until_it_moves() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    enter(&mut h);
    visit(&mut h, "review", 40);
    for (at, moves) in [(59.0, true), (118.0, false)] {
        h.input_mut().time = Some(at);
        if moves {
            enter(&mut h);
        }
        h.run_steps(2);
        assert_eq!(order(&h), ["main", "side", "review"], "{at}");
    }
    h.input_mut().time = Some(119.5);
    h.run_steps(2);
    assert_eq!(order(&h), ["review", "main", "side"]);
    // An hour later it still follows, and the first move holds what is shown then.
    h.input_mut().time = Some(3_600.0);
    visit(&mut h, "side", 50);
    h.run_steps(2);
    assert_eq!(order(&h), ["side", "review", "main"]);
    enter(&mut h);
    visit(&mut h, "main", 60);
    h.run_steps(2);
    assert_eq!(order(&h), ["side", "review", "main"]);
    Ok(())
}

#[test]
fn a_workspace_comes_and_goes_at_once_and_the_others_stay() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    enter(&mut h);
    let app = h.state_mut();
    let (fresh, name) = (root.path().join("fresh"), "fresh".to_owned());
    app.workspaces.push(Workspace {
        path: fresh.clone(),
        branch: Some(name),
        head: None,
        is_main: false,
    });
    app.benches.entry(fresh).or_default().last_activity_at = Some(25);
    visit(&mut h, "review", 40);
    h.run_steps(2);
    assert_eq!(order(&h), ["main", "fresh", "side", "review"]);
    // It is held from then on too.
    visit(&mut h, "fresh", 90);
    h.run_steps(2);
    assert_eq!(order(&h), ["main", "fresh", "side", "review"]);
    let gone = path(&h, "side");
    h.state_mut().workspaces.retain(|w| w.path != gone);
    h.run_steps(2);
    assert_eq!(order(&h), ["main", "fresh", "review"]);
    Ok(())
}

#[test]
fn another_name_filter_or_order_shows_at_once() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    enter(&mut h);
    visit(&mut h, "review", 40);
    let at = path(&h, "side");
    h.state_mut().metadata.entry(at).or_default().name = Some("Renamed".into());
    h.run_steps(2);
    assert_eq!(order(&h), ["main", "side", "review"]);
    point(&h, "Renamed");
    h.state_mut().settings.hide_primary_workspaces = true;
    h.run_steps(2);
    assert_eq!(order(&h), ["side", "review"]);
    h.state_mut().settings.hide_primary_workspaces = false;
    h.state_mut().settings.view.sort = Sort::Name;
    h.run_steps(2);
    assert_eq!(order(&h), ["main", "side", "review"]);
    // Back at the first one, it is by what is recent now.
    h.state_mut().settings.view.sort = Sort::Recent;
    h.run_steps(2);
    assert_eq!(order(&h), ["review", "main", "side"]);
    Ok(())
}

#[test]
fn an_open_menu_and_a_drag_keep_the_order_past_the_list() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    enter(&mut h);
    h.get_all_by_label("side").next().unwrap().click_secondary();
    h.run_steps(3);
    assert!(egui::Popup::is_any_open(&h.ctx));
    h.input_mut().events.push(Event::PointerGone);
    visit(&mut h, "review", 40);
    // Nobody closes it for a long time.
    h.input_mut().time = Some(500.0);
    h.run_steps(2);
    assert_eq!(order(&h), ["main", "side", "review"]);
    press(&mut h, egui::Key::Escape);
    h.run_steps(2);
    assert!(!egui::Popup::is_any_open(&h.ctx));
    assert_eq!(order(&h), ["review", "main", "side"]);

    let at = point(&h, "side");
    pointer(&mut h, at, None);
    pointer(&mut h, at, Some(true));
    h.input_mut().events.push(Event::PointerGone);
    visit(&mut h, "main", 60);
    h.run_steps(2);
    assert_eq!(order(&h), ["review", "main", "side"]);
    // Nobody tells that it ended, as when the system takes over a touch.
    h.input_mut().time = Some(561.0);
    h.run_steps(2);
    assert!(h.ctx.input(|i| i.pointer.any_down()));
    assert_eq!(order(&h), ["main", "review", "side"]);
    Ok(())
}

#[test]
fn the_keys_hold_the_order_until_they_leave_the_list_or_rest() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let list = h.state().card_order.clone();
    h.state_mut().list_cursor = Some(list[0].clone());
    h.run_steps(2);
    visit(&mut h, "review", 40);
    h.run_steps(2);
    assert_eq!(order(&h), ["main", "side", "review"]);
    // The arrow goes to the row that is shown next.
    let next = |h: &Window| h.state().list_cursor.as_ref().map(|(_, path)| path.clone());
    press(&mut h, egui::Key::ArrowDown);
    assert_eq!(next(&h), Some(list[1].1.clone()));
    // The cursor stays on its row when the order goes.
    h.input_mut().time = Some(61.0);
    h.run_steps(2);
    assert_eq!(order(&h), ["review", "main", "side"]);
    assert_eq!(next(&h), Some(list[1].1.clone()));
    h.input_mut().time = Some(62.0);
    press(&mut h, egui::Key::ArrowUp);
    let row = next(&h);
    visit(&mut h, "side", 70);
    h.run_steps(2);
    assert_eq!(order(&h), ["review", "main", "side"]);
    press(&mut h, egui::Key::Escape);
    assert_eq!((next(&h), row.is_some()), (None, true));
    assert_eq!(order(&h), ["side", "review", "main"]);
    Ok(())
}

#[test]
fn agents_that_start_and_end_do_not_move_rows_either() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    h.state_mut().settings.view.sort = Sort::Activity;
    enter(&mut h);
    let at = path(&h, "review");
    h.state_mut().metadata.entry(at).or_default().unread = true;
    h.run_steps(2);
    assert_eq!(order(&h), ["main", "side", "review"]);
    leave(&mut h);
    assert_eq!(order(&h), ["review", "main", "side"]);
    Ok(())
}

#[test]
fn projects_by_recency_stay_too() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut app = fixture(root.path())?;
    let folder = root.path().join("another");
    std::fs::create_dir(&folder)?;
    let second = app.store.add(&folder)?;
    app.projects.push(second.clone());
    app.listings.insert(
        second.path.clone(),
        Listing {
            workspaces: app.store.workspaces(&second, false)?,
            ..Default::default()
        },
    );
    app.settings.view.group = Group::Project;
    app.settings.project_order_recent = true;
    let mut h = paint(app);
    let visited = |h: &mut Window, at| {
        let tabs = h.state_mut().benches.entry(second.path.clone());
        tabs.or_default().last_activity_at = Some(at);
        h.run_steps(2);
    };
    // The pinned one is above them all.
    let first = |h: &Window| h.state().card_order[1].0.path.clone();
    visit(&mut h, "main", 30);
    visited(&mut h, 20);
    let repo = first(&h);
    assert_ne!(repo, second.path);
    enter(&mut h);
    visited(&mut h, 40);
    assert_eq!(first(&h), repo);
    leave(&mut h);
    assert_eq!(first(&h), second.path);
    Ok(())
}

#[test]
fn a_list_that_was_away_does_not_come_back_with_its_old_order() {
    type State = (HeldOrder<Vec<u8>>, bool, bool);
    let mut h = Harness::builder().build_ui_state(
        |ui, (order, shown, held): &mut State| {
            if *shown {
                *held = order.holds(ui, egui::Id::new(1), true);
            }
        },
        (HeldOrder::default(), true, false),
    );
    h.run_steps(2);
    h.state_mut().0.keys = vec![1];
    h.run_steps(2);
    assert_eq!(h.state().0.keys, [1]);
    h.state_mut().1 = false;
    h.run_steps(2);
    h.state_mut().1 = true;
    h.run_steps(1);
    assert!(h.state().2 && h.state().0.keys.is_empty());
}
