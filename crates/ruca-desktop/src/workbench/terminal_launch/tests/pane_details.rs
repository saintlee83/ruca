use super::{Desktop, Page, Path, Split, Tab, Tabs, egui, io, terminal, window};
use crate::{controls, split::Divider, theme};
use egui::{Event, Key, Modifiers, Pos2, Rect, Shape, containers::panel::PanelState, vec2};
use egui_kittest::kittest::Queryable;

type Harness = egui_kittest::Harness<'static, Desktop>;

fn harness(app: Desktop) -> Harness {
    let mut harness = egui_kittest::Harness::builder()
        .with_size(vec2(1200.0, 700.0))
        .with_step_dt(0.05)
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&harness.ctx);
    harness.run_steps(4);
    harness
}

fn point(harness: &mut Harness, at: Pos2) {
    harness.input_mut().events.push(Event::PointerMoved(at));
}

fn click(harness: &mut Harness, pos: Pos2) {
    point(harness, pos);
    for pressed in [true, false] {
        harness.input_mut().events.push(Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Modifiers::NONE,
        });
        harness.step();
    }
}

/// The rectangles of the last frame that `keep` holds of.
fn rects(harness: &Harness, keep: impl Fn(&egui::epaint::RectShape) -> bool) -> Vec<Rect> {
    let shapes = harness.output().shapes.iter();
    shapes
        .filter_map(|clipped| match &clipped.shape {
            Shape::Rect(shape) if keep(shape) => Some(shape.rect),
            _ => None,
        })
        .collect()
}

/// Two panes side by side in the workspace's only tab.
fn panes(root: &Path) -> io::Result<(Harness, std::path::PathBuf)> {
    let (mut app, path) = window(root)?;
    let (left, right) = (terminal(&app, &path)?, terminal(&app, &path)?);
    let (split, _) = Split::Leaf(left).insert(&|_| true, false, right);
    app.benches
        .insert(path.clone(), Tabs::new(vec![Tab::Terminal(split)], 0));
    Ok((harness(app), path))
}

fn split<'a>(app: &'a mut Desktop, path: &Path) -> &'a mut Split<crate::terminal::Terminal> {
    match &mut app.benches.get_mut(path).unwrap().list[0] {
        Tab::Terminal(split) => split,
        _ => panic!("a terminal tab"),
    }
}

#[test]
fn the_selected_tab_stays_at_the_edge_of_a_scrolled_strip_and_takes_its_clicks() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let files: Vec<_> = (0..16).map(|i| format!("picture-{i}.png")).collect();
    let list = files.iter().map(|file| Tab::Image(file.into())).collect();
    app.benches.insert(path.clone(), Tabs::new(list, 0));
    let mut harness = harness(app);
    // The page in front carries its file's name too.
    let tab = |harness: &Harness, i: usize| {
        let mut named = harness
            .query_all_by_label(&files[i])
            .map(|node| node.rect());
        named
            .find(|rect| rect.top() < theme::HEADER_HEIGHT)
            .unwrap()
    };
    let first = tab(&harness, 0);
    for _ in 0..6 {
        if let Some(chevron) = harness.query_by_label("Scroll tabs right") {
            chevron.click();
        }
        harness.run_steps(2);
    }
    assert!(harness.query_by_label("Scroll tabs right").is_none());
    // Beside the chevron, whole, though its own place is far to the left.
    let docked = tab(&harness, 0);
    assert_eq!(docked.min.x, first.min.x + 24.0);
    assert_eq!(docked.size(), first.size());
    click(&mut harness, docked.center());
    let front = |harness: &Harness| harness.state().benches[&path].front;
    assert_eq!(front(&harness), 0);
    // Any other tab is where it is drawn, and docks at the other end once it is selected.
    let last = tab(&harness, 15);
    click(&mut harness, last.center());
    harness.run_steps(2);
    assert_eq!(front(&harness), 15);
    for _ in 0..6 {
        if let Some(chevron) = harness.query_by_label("Scroll tabs left") {
            chevron.click();
        }
        harness.run_steps(2);
    }
    assert_eq!(tab(&harness, 0), first);
    let docked = tab(&harness, 15);
    assert_eq!(docked.max.x, last.max.x + theme::PILL_GAP - 24.0);
    click(&mut harness, docked.center());
    assert_eq!(front(&harness), 15);
    Ok(())
}

#[test]
fn a_pane_reached_from_elsewhere_flashes_once_and_the_window_rests_again() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut harness, path) = panes(root.path())?;
    let blue = theme::palette(&harness.ctx).locate();
    let rims = |harness: &Harness| {
        rects(harness, |shape| {
            let ink = shape.stroke.color.to_srgba_unmultiplied();
            shape.stroke.width == 1.5
                && ink[3] > 0
                && ink[..3]
                    .iter()
                    .zip(blue.to_array())
                    .all(|(a, b)| a.abs_diff(b) < 8)
        })
    };
    let delay =
        |harness: &Harness| harness.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    // A background read that ends just then asks for one more frame.
    let rest = |harness: &mut Harness| {
        harness.run_steps(20);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while delay(harness).is_zero() {
            assert!(std::time::Instant::now() < until, "The window never rests.");
            harness.step();
        }
    };
    rest(&mut harness);
    assert!(rims(&harness).is_empty());
    let ids = split(harness.state_mut(), &path)
        .leaves()
        .iter()
        .map(|pane| (pane.id(), pane.input_id()))
        .collect::<Vec<_>>();
    // A click in a pane needs no pointing out.
    let inside = harness.ctx.read_response(ids[0].1).unwrap().rect.center();
    click(&mut harness, inside);
    assert!(rims(&harness).is_empty());

    harness.state_mut().focus_agent_pane(&path, ids[1].0);
    harness.step();
    let rim = rims(&harness);
    let pane = harness.ctx.read_response(ids[1].1).unwrap().rect;
    assert_eq!(rim.len(), 1);
    assert!(rim[0].contains(pane.center()));
    rest(&mut harness);
    assert!(rims(&harness).is_empty());

    split(harness.state_mut(), &path).focus_step(true);
    harness.step();
    let pane = harness.ctx.read_response(ids[0].1).unwrap().rect;
    assert!(rims(&harness)[0].contains(pane.center()));
    Ok(())
}

#[test]
fn the_keys_move_a_focused_divider_and_its_band_shows() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut harness, path) = panes(root.path())?;
    let id = Divider::pane(
        egui::Id::new(("split", split(harness.state_mut(), &path).leaves()[1].id())),
        false,
        0.5,
    )
    .id;
    let seam = |harness: &Harness| {
        let handle = controls::panel_handle(&harness.ctx, id).unwrap();
        handle.rect.center()
    };
    let (band, _) = theme::palette(&harness.ctx).divider_band();
    let shown = |harness: &Harness| rects(harness, |shape| shape.fill == band);
    // A pointer that rests on the gap lights it up, and one that leaves puts it out.
    let at = seam(&harness);
    point(&mut harness, at - vec2(3.0, 0.0));
    harness.run_steps(3);
    assert!(shown(&harness).is_empty());
    harness.run_steps(6);
    assert_eq!(shown(&harness)[0].center().x, at.x - 3.0);
    point(&mut harness, at - vec2(200.0, 0.0));
    harness.run_steps(6);
    assert!(shown(&harness).is_empty());

    harness.get_by_label("Resize split").focus();
    harness.run_steps(5);
    assert!(!shown(&harness).is_empty());
    let width = PanelState::load(&harness.ctx, id).unwrap().rect.width() * 2.0;
    let mut press = |modifiers, key| {
        let before = seam(&harness).x;
        harness.key_press_modifiers(modifiers, key);
        harness.run_steps(3);
        (seam(&harness).x - before) / width
    };
    assert!((press(Modifiers::NONE, Key::ArrowRight) - 0.02).abs() < 0.003);
    assert!((press(Modifiers::SHIFT, Key::ArrowLeft) + 0.1).abs() < 0.003);
    // Modified arrows are the app's, and those across the divider do nothing.
    assert_eq!(press(Modifiers::ALT, Key::ArrowRight), 0.0);
    assert_eq!(press(Modifiers::NONE, Key::ArrowUp), 0.0);
    assert!(press(Modifiers::NONE, Key::Home) < -0.1);
    assert_eq!(press(Modifiers::NONE, Key::ArrowLeft), 0.0);
    assert!(press(Modifiers::NONE, Key::End) > 0.5);
    // A press of the pointer gives the keyboard up.
    assert_eq!(
        harness.ctx.memory(|m| m.focused()),
        Some(id.with("__resize"))
    );
    let at = seam(&harness);
    click(&mut harness, at);
    harness.run_steps(2);
    assert_ne!(
        harness.ctx.memory(|m| m.focused()),
        Some(id.with("__resize"))
    );
    Ok(())
}

#[test]
fn the_keys_resize_the_right_sidebar_from_its_edge() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut harness, _) = panes(root.path())?;
    assert!(harness.state().page == Page::Workbench);
    let width = |harness: &Harness| {
        let panel = PanelState::load(&harness.ctx, egui::Id::new("right-sidebar"));
        panel.unwrap().rect.width()
    };
    let start = width(&harness);
    harness.get_by_label("Resize sidebar").focus();
    harness.run_steps(2);
    for (modifiers, key, wanted) in [
        (Modifiers::NONE, Key::ArrowLeft, start + 16.0),
        (Modifiers::SHIFT, Key::ArrowRight, start - 48.0),
        (Modifiers::NONE, Key::End, 520.0),
        (Modifiers::NONE, Key::Home, 220.0),
    ] {
        harness.key_press_modifiers(modifiers, key);
        harness.run_steps(3);
        assert_eq!(width(&harness), wanted, "{key:?}");
    }
    Ok(())
}

#[test]
fn a_card_keeps_its_round_corners_over_what_fills_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    app.benches
        .insert(path, Tabs::new(vec![Tab::Image("picture.png".into())], 0));
    let harness = harness(app);
    let frame = theme::palette(&harness.ctx).frame();
    let over = rects(&harness, |shape| {
        shape.stroke.color == frame && shape.stroke_kind == egui::StrokeKind::Outside
    });
    // Drawn on the card itself, which ends a gap before the sidebar.
    let side = PanelState::load(&harness.ctx, egui::Id::new("right-sidebar")).unwrap();
    assert_eq!(over.len(), 1);
    assert_eq!(over[0].right(), side.rect.left() - theme::GUTTER);
    Ok(())
}
