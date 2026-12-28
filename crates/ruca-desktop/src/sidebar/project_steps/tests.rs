use super::*;
use egui_kittest::kittest::{NodeT, Queryable};
use std::fs;

type Window = egui_kittest::Harness<'static, Desktop>;

/// The window with four projects that are folded, by their folders.
fn window(root: &Path) -> io::Result<(Window, Vec<PathBuf>)> {
    let mut h = crate::tests::window(root)?;
    let app = h.state_mut();
    let mut paths = vec![app.projects[0].path.clone()];
    for name in ["birch", "cedar", "daisy"] {
        let path = root.join(name);
        fs::create_dir(&path)?;
        paths.push(app.store.add(&path)?.path);
    }
    app.projects = app.store.reorder_projects(&paths)?;
    app.collapsed.extend(paths.iter().cloned());
    crate::job::calm::settle(&mut h);
    Ok((h, paths))
}

fn order(h: &Window) -> Vec<PathBuf> {
    h.state().projects.iter().map(|p| p.path.clone()).collect()
}

/// Opens the menu of the row with the focus by its key and chooses `item`.
fn choose(h: &mut Window, row: &str, item: &str) {
    h.get_by_label(row).focus();
    h.run_steps(3);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F10);
    h.run_steps(4);
    h.get_by_label(item).focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
}

#[test]
fn a_project_moves_past_its_neighbours_by_its_menu() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, paths) = window(root.path())?;
    let [a, b, c, d] = [0, 1, 2, 3].map(|at| paths[at].clone());
    choose(&mut h, "daisy", "Move up");
    assert_eq!(order(&h), [&a, &b, &d, &c].map(Clone::clone));
    let kept = h.state().store.list()?;
    let kept: Vec<_> = kept.iter().map(|p| &p.path).collect();
    assert_eq!(kept, [&a, &b, &d, &c]);
    // The row keeps the keyboard, so that the next step needs no search for it.
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F10);
    h.run_steps(4);
    h.get_by_label("Move up").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert_eq!(order(&h), [&a, &d, &b, &c].map(Clone::clone));
    // It goes past the one that is seen, and not to a place behind a hidden one.
    let hidden = d.to_string_lossy().into_owned();
    h.state_mut().settings.hidden_projects.push(hidden);
    choose(&mut h, "birch", "Move up");
    assert_eq!(order(&h), [b, a, d, c]);
    // The first one goes no higher, and another order than the user's is not changed.
    h.get_by_label("birch").click_secondary();
    h.run_steps(4);
    let disabled = |h: &Window, item| h.get_by_label(item).accesskit_node().is_disabled();
    assert!(disabled(&h, "Move up") && !disabled(&h, "Move down"));
    h.state_mut().settings.project_order_recent = true;
    h.run_steps(3);
    assert!(h.query_by_label("Move down").is_none());
    h.get_by_label("Hide from Sidebar");
    // In a low window the last item is still within reach.
    h.key_press(egui::Key::Escape);
    h.set_size(egui::vec2(640.0, 260.0));
    h.run_steps(4);
    h.get_by_label("birch").focus();
    h.run_steps(3);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F10);
    h.run_steps(4);
    h.get_by_label("Remove Project").focus();
    h.run_steps(6);
    let last = h.get_by_label("Remove Project").rect();
    assert!(h.ctx.screen_rect().contains_rect(last), "{last:?}");
    Ok(())
}

#[test]
fn a_project_reaches_the_last_of_many_groups_by_its_menu() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = window(root.path())?;
    let app = h.state_mut();
    for at in 0..30 {
        app.store
            .create_group(&format!("Group {at:02}"), None, None)?;
    }
    app.groups = app.store.groups()?;
    app.collapsed.clear();
    h.get_by_label("birch").focus();
    h.run_steps(3);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F10);
    h.run_steps(4);
    h.get_by_label_contains("Move to group").focus();
    h.run_steps(4);
    for key in [egui::Key::ArrowRight, egui::Key::End] {
        h.key_press(key);
        h.run_steps(8);
    }
    let focused = h.root().children_recursive().find(|n| n.is_focused());
    let last = focused.expect("an entry with the focus");
    assert_eq!(last.accesskit_node().label().as_deref(), Some("Group 29"));
    let (rect, screen) = (last.rect(), h.ctx.screen_rect());
    assert!(screen.contains_rect(rect), "{rect:?}");
    // By the arrow it goes round to the first one, and Escape closes it.
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(8);
    let focused = h.root().children_recursive().find(|n| n.is_focused());
    assert!(screen.contains_rect(focused.unwrap().rect()));
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(h.query_by_label("Remove Project").is_none());
    Ok(())
}

#[test]
fn a_project_of_a_group_moves_within_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, paths) = window(root.path())?;
    let app = h.state_mut();
    let group = app.store.create_group("Work", None, None)?;
    for path in [&paths[1], &paths[3]] {
        app.store.move_group_project(path, Some(&group.id), None)?;
    }
    app.groups = app.store.groups()?;
    h.run_steps(3);
    choose(&mut h, "daisy", "Move up");
    let of_group = |h: &Window| h.state().groups[0].projects.clone();
    assert_eq!(of_group(&h), [paths[3].clone(), paths[1].clone()]);
    assert_eq!(order(&h), paths);
    // Out of the group, the neighbour is the next one in no group.
    choose(&mut h, "cedar", "Move up");
    assert_eq!(order(&h), [2, 0, 1, 3].map(|at| paths[at].clone()));
    assert_eq!(of_group(&h), [paths[3].clone(), paths[1].clone()]);
    Ok(())
}
