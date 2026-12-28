use super::{Desktop, Path, Split, Tab, Tabs, egui, io, terminal, window};
use crate::terminal::Terminal;
use egui_kittest::kittest::{NodeT, Queryable};
use ruca_sessions::Uuid;

type Harness = egui_kittest::Harness<'static, Desktop>;

/// Two panes side by side in the workspace's only tab.
fn panes(root: &Path) -> io::Result<(Harness, std::path::PathBuf, [Uuid; 2])> {
    let (mut app, path) = window(root)?;
    let (left, right) = (terminal(&app, &path)?, terminal(&app, &path)?);
    let ids = [left.id(), right.id()];
    let (split, _) = Split::Leaf(left).insert(&|_| true, false, right);
    app.benches
        .insert(path.clone(), Tabs::new(vec![Tab::Terminal(split)], 0));
    let mut h = egui_kittest::Harness::builder()
        .with_size(egui::vec2(1200.0, 700.0))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    Ok((h, path, ids))
}

/// Opens **Move Pane** in the menu of a pane's header by its keys.
fn open(h: &mut Harness, pane: usize) {
    let headers: Vec<_> = h.get_all_by_label_contains("Rename pane").collect();
    headers[pane].focus();
    h.run_steps(3);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F10);
    h.run_steps(4);
    h.get_by_label_contains("Move Pane").focus();
    h.run_steps(3);
    h.key_press(egui::Key::ArrowRight);
    h.run_steps(5);
}

fn tabs(h: &Harness, path: &Path) -> Vec<(Vec<Uuid>, bool)> {
    let tabs = h.state().benches[path].terminals();
    tabs.map(|split| {
        let down = matches!(split, Split::Branch { down: true, .. });
        let ids = split.leaves().into_iter().map(Terminal::id).collect();
        (ids, down)
    })
    .collect()
}

#[test]
fn a_pane_moves_by_its_menu_and_keeps_the_keyboard() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, [a, b]) = panes(root.path())?;
    let focused = |h: &Harness, pane: Uuid| {
        let tabs = h.state().benches[&path].terminals();
        let mut panes = tabs.flat_map(|split| split.leaves());
        let input = panes.find(|t| t.id() == pane).unwrap().input_id();
        h.ctx.memory(|m| m.focused()) == Some(input)
    };
    open(&mut h, 0);
    let disabled = |h: &Harness, item| h.get_by_label(item).accesskit_node().is_disabled();
    assert!(disabled(&h, "Left") && !disabled(&h, "Right"));
    h.get_by_label("Right").click();
    h.run_steps(4);
    assert_eq!(tabs(&h, &path), [(vec![b, a], false)]);
    assert!(focused(&h, a));
    // Where no pane is in this direction, it takes the edge of the tab.
    open(&mut h, 1);
    h.get_by_label("Up").click();
    h.run_steps(4);
    assert_eq!(tabs(&h, &path), [(vec![a, b], true)]);
    assert!(focused(&h, a));
    open(&mut h, 0);
    h.get_by_label("To New Tab").click();
    h.run_steps(4);
    assert_eq!(tabs(&h, &path), [(vec![b], false), (vec![a], false)]);
    assert!(focused(&h, a));
    assert_eq!(h.state().benches[&path].front, 1);
    Ok(())
}
