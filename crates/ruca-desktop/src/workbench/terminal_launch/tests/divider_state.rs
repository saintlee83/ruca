use super::{Desktop, Path, Split, Store, Tab, Tabs, egui, io, terminal, window};
use crate::{controls, split::Divider};
use egui::{Context, Event, Id, Pos2, Vec2, vec2};

const SIZE: Vec2 = vec2(1600., 1000.);

fn frame<const N: usize>(
    app: &mut Desktop,
    ctx: &Context,
    size: Vec2,
    events: Vec<Event>,
    ids: [Id; N],
) -> [Vec2; N] {
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size)),
        events,
        ..Default::default()
    };
    // Read this pass's widget geometry before egui swaps its widget maps.
    // A later discard pass must not mask a resize to the wrong PTY size.
    let mut measured = None;
    let _ = ctx.run(raw, |ctx| {
        app.show(ctx);
        measured.get_or_insert_with(|| grids(ctx, ids));
    });
    measured.unwrap()
}

fn render(app: &mut Desktop) -> Context {
    let ctx = Context::default();
    app.prepare_window(&ctx);
    for _ in 0..3 {
        frame(app, &ctx, SIZE, vec![], []);
    }
    ctx
}

fn drag(app: &mut Desktop, ctx: &Context, id: Id, down: bool, by: f32) {
    // Avoid the intersection with a perpendicular nested divider.
    let seam = || {
        let rect = controls::panel_handle(ctx, id).unwrap().rect;
        rect.center()
            - if down {
                vec2(rect.width() * 0.25, 0.)
            } else {
                vec2(0., rect.height() * 0.25)
            }
    };
    let from = seam();
    let to = from + if down { vec2(0., by) } else { vec2(by, 0.) };
    let button = |pos, pressed| Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Default::default(),
    };
    for event in [
        Event::PointerMoved(from),
        button(from, true),
        Event::PointerMoved(to),
        button(to, false),
    ] {
        frame(app, ctx, SIZE, vec![event], []);
    }
    frame(app, ctx, SIZE, vec![], []);
    assert!(
        seam().distance(to) <= 2.,
        "divider {from:?} -> {to:?} was {:?}",
        seam()
    );
}

fn grids<const N: usize>(ctx: &Context, ids: [Id; N]) -> [Vec2; N] {
    ids.map(|id| ctx.read_response(id).unwrap().rect.size())
}

fn reopen<const N: usize>(root: &Path, ids: [Id; N]) -> io::Result<(Desktop, Context, [Vec2; N])> {
    let mut app = Desktop::new(Store::new(root.join("state")))?;
    let ctx = Context::default();
    app.prepare_window(&ctx);
    let measured = frame(&mut app, &ctx, SIZE, vec![], ids);
    Ok((app, ctx, measured))
}

fn same_size<const N: usize>(expected: [Vec2; N], actual: [Vec2; N]) {
    for (old, new) in expected.into_iter().zip(actual) {
        assert!(
            (old - new).abs().max_elem() < 2.,
            "first frame was {new:?}, expected {old:?}"
        );
    }
}

fn grouped(app: &mut Desktop, path: &Path, down: bool, before: bool) -> io::Result<[Id; 2]> {
    let a = terminal(app, path)?;
    let b = terminal(app, path)?;
    let ids = [a.input_id(), b.input_id()];
    let mut tabs = Tabs::new(
        vec![Tab::Terminal(Split::Leaf(a)), Tab::Terminal(Split::Leaf(b))],
        0,
    );
    tabs.move_to_group(1, true, down, before);
    app.benches.insert(path.to_owned(), tabs);
    Ok(ids)
}

fn share([a, b]: [Vec2; 2], down: bool) -> f32 {
    if down {
        a.y / (a.y + b.y)
    } else {
        a.x / (a.x + b.x)
    }
}

#[test]
fn dragged_tab_groups_return_at_their_saved_size_in_the_first_frame() -> io::Result<()> {
    for (down, before) in [(false, false), (true, true), (false, true), (true, false)] {
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        app.sidebar_open = false;
        app.right_sidebar_open = false;
        let ids = grouped(&mut app, &path, down, before)?;
        let ctx = render(&mut app);
        drag(
            &mut app,
            &ctx,
            Divider::group(&path, down, before).id,
            down,
            if down { 145. } else { 305. },
        );
        let after = grids(&ctx, ids);
        app.save_state(&ctx);
        drop(app);
        let (mut app, restored, first_frame) = reopen(root.path(), ids)?;
        same_size(after, first_frame);
        // A resized window gets the same proportion, not the old point count.
        let bigger = frame(&mut app, &restored, vec2(2050., 1430.), vec![], ids);
        assert!((share(after, down) - share(bigger, down)).abs() < 0.015);
        // A temporary minimum size clamp must not overwrite that proportion.
        frame(&mut app, &restored, vec2(520., 350.), vec![], []);
        app.save_state(&restored);
        drop(app);
        let (_, _, first_frame) = reopen(root.path(), ids)?;
        same_size(after, first_frame);
    }
    Ok(())
}

#[test]
fn both_levels_of_a_dragged_terminal_split_restore_in_the_first_frame() -> io::Result<()> {
    for down in [false, true] {
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        app.sidebar_open = false;
        app.right_sidebar_open = false;
        let a = terminal(&app, &path)?;
        let b = terminal(&app, &path)?;
        let c = terminal(&app, &path)?;
        let ids = [a.input_id(), b.input_id(), c.input_id()];
        let b_id = b.id();
        let outer = Id::new(("split", b_id));
        let inner = Id::new(("split", c.id()));
        let (pair, _) = Split::Leaf(a).insert(&|_| true, down, b);
        let (nested, _) = pair.insert(&|pane| pane.id() == b_id, !down, c);
        app.benches
            .insert(path.clone(), Tabs::new(vec![Tab::Terminal(nested)], 0));
        let ctx = render(&mut app);
        drag(
            &mut app,
            &ctx,
            outer,
            down,
            if down { -120. } else { -270. },
        );
        drag(&mut app, &ctx, inner, !down, if down { 280. } else { 110. });
        let after = grids(&ctx, ids);
        app.save_state(&ctx);
        drop(app);
        let (mut app, restored, first_frame) = reopen(root.path(), ids)?;
        same_size(after, first_frame);
        let expand = |app: &mut Desktop, value| {
            app.benches
                .get_mut(&path)
                .unwrap()
                .terminals_mut()
                .next()
                .unwrap()
                .leaves_mut()[1]
                .expanded = value;
        };
        expand(&mut app, true);
        frame(&mut app, &restored, SIZE, vec![], []);
        app.save_state(&restored);
        drop(app);
        let (mut app, restored, _) = reopen(root.path(), [])?;
        assert!(app.benches[&path].terminals().next().unwrap().leaves()[1].expanded);
        expand(&mut app, false);
        same_size(after, frame(&mut app, &restored, SIZE, vec![], ids));
    }
    Ok(())
}

#[test]
fn two_workspaces_keep_independent_group_widths_across_switches_and_restart() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    let project = app.project.clone().unwrap();
    let first_ids = grouped(&mut app, &path, false, false)?;
    let ctx = render(&mut app);
    drag(
        &mut app,
        &ctx,
        Divider::group(&path, false, false).id,
        false,
        300.,
    );
    let first = grids(&ctx, first_ids);

    let other = root.path().join("other");
    std::fs::create_dir(&other)?;
    let second_project = app.store.add(&other)?;
    app.select_project(Some(second_project.clone()), None);
    let other = app.workspace.clone().unwrap();
    let other_ids = grouped(&mut app, &other, false, false)?;
    let other_grids = frame(&mut app, &ctx, SIZE, vec![], other_ids);
    assert!((share(other_grids, false) - 0.5).abs() < 0.01);
    drag(
        &mut app,
        &ctx,
        Divider::group(&other, false, false).id,
        false,
        -220.,
    );
    let second = grids(&ctx, other_ids);

    app.select_project(Some(project), None);
    same_size(first, frame(&mut app, &ctx, SIZE, vec![], first_ids));
    app.save_state(&ctx);
    // Quitting waits for the note of the workspace opened last.
    app.end_saves(crate::sidebar::END_LIMIT);
    drop(app);
    let (mut app, ctx, first_frame) = reopen(root.path(), first_ids)?;
    same_size(first, first_frame);
    app.select_project(Some(second_project), None);
    same_size(second, frame(&mut app, &ctx, SIZE, vec![], other_ids));
    Ok(())
}

#[test]
fn show_beside_size_only_applies_to_the_restored_pair() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    let a = terminal(&app, &path)?;
    let b = terminal(&app, &path)?;
    let c = terminal(&app, &path)?;
    let ids = [a.input_id(), b.input_id(), c.input_id()];
    let mut tabs = Tabs::new(
        [a, b, c]
            .into_iter()
            .map(|term| Tab::Terminal(Split::Leaf(term)))
            .collect(),
        0,
    );
    tabs.show_beside(1);
    let id = tabs.beside_layout(&path).unwrap().panel;
    app.benches.insert(path.clone(), tabs);
    let ctx = render(&mut app);
    drag(&mut app, &ctx, id, false, -260.);
    let pair = [ids[0], ids[1]];
    let expected = grids(&ctx, pair);
    app.save_state(&ctx);
    drop(app);
    let (mut app, ctx, first_frame) = reopen(root.path(), pair)?;
    same_size(expected, first_frame);
    app.benches.get_mut(&path).unwrap().show_beside(2);
    let other = frame(&mut app, &ctx, SIZE, vec![], [ids[0], ids[2]]);
    assert!((share(other, false) - 0.5).abs() < 0.01, "pair {other:?}");
    let other_id = app.benches[&path].beside_layout(&path).unwrap().panel;
    drag(&mut app, &ctx, other_id, false, 170.);
    let other_pair = [ids[0], ids[2]];
    let other_size = grids(&ctx, other_pair);
    app.benches.get_mut(&path).unwrap().show_beside(1);
    same_size(expected, frame(&mut app, &ctx, SIZE, vec![], pair));
    app.benches.get_mut(&path).unwrap().show_beside(2);
    same_size(other_size, frame(&mut app, &ctx, SIZE, vec![], other_pair));
    Ok(())
}

#[test]
fn omitted_tabs_cannot_pass_their_beside_size_to_a_replacement() -> io::Result<()> {
    use crate::state::SavedTab;
    use ruca_sessions::Uuid;
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    let a = terminal(&app, &path)?;
    let b = terminal(&app, &path)?;
    let c = terminal(&app, &path)?;
    let ids = [b.input_id(), c.input_id()];
    let mut tabs = Tabs::new(
        [a, b, c]
            .into_iter()
            .map(|t| Tab::Terminal(Split::Leaf(t)))
            .collect(),
        0,
    );
    tabs.show_beside(2);
    let id = tabs.beside_layout(&path).unwrap().panel;
    app.benches.insert(path.clone(), tabs);
    let ctx = render(&mut app);
    drag(&mut app, &ctx, id, false, 260.);
    let mut saved = app.snapshot(&ctx);
    let strip = saved.workspaces.get_mut(path.to_str().unwrap()).unwrap();
    assert!(!strip.side_ratio.is_auto());
    strip.tabs[0] = SavedTab::Terminal(Split::Leaf(Uuid::new_v4()));
    saved.store(app.store.profile_dir())?;
    drop(app);
    let (mut app, ctx, sizes) = reopen(root.path(), ids)?;
    assert!((share(sizes, false) - 0.5).abs() < 0.01);
    let tabs = app.benches.get_mut(&path).unwrap();
    tabs.list.insert(1, Tab::Starting(Uuid::new_v4()));
    tabs.show_beside(1);
    let snapshot = app.snapshot(&ctx);
    let strip = &snapshot.workspaces[path.to_str().unwrap()];
    assert!(strip.side.is_none() && strip.side_ratio.is_auto());
    Ok(())
}

#[test]
fn same_axis_first_subtree_reserves_its_whole_grid_before_and_after_restore() -> io::Result<()> {
    for down in [false, true] {
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        app.sidebar_open = false;
        app.right_sidebar_open = false;
        let a = terminal(&app, &path)?;
        let b = terminal(&app, &path)?;
        let c = terminal(&app, &path)?;
        let ids = [a.input_id(), b.input_id(), c.input_id()];
        let first = a.id();
        let inner = Id::new(("split", b.id()));
        let outer = Id::new(("split", c.id()));
        let (pair, _) = Split::Leaf(a).insert(&|_| true, down, c);
        let (nested, _) = pair.insert(&|pane| pane.id() == first, down, b);
        app.benches
            .insert(path, Tabs::new(vec![Tab::Terminal(nested)], 0));
        let ctx = render(&mut app);
        let check = |ctx: &Context| {
            let [a, b, c] = ids.map(|id| ctx.read_response(id).unwrap().rect);
            let pos = |p: Pos2| if down { p.y } else { p.x };
            let seam = |id| pos(controls::panel_handle(ctx, id).unwrap().rect.center());
            assert!(
                pos(a.max) <= seam(inner) && seam(inner) <= pos(b.min),
                "A {a:?}, B {b:?}"
            );
            assert!(
                pos(b.max) <= seam(outer) && seam(outer) <= pos(c.min),
                "B {b:?}, C {c:?}, outer seam {}",
                seam(outer)
            );
        };
        check(&ctx);
        drag(&mut app, &ctx, outer, down, -95.);
        drag(&mut app, &ctx, inner, down, 68.);
        check(&ctx);
        let after = grids(&ctx, ids);
        app.save_state(&ctx);
        drop(app);
        let (_, ctx, first_frame) = reopen(root.path(), ids)?;
        same_size(after, first_frame);
        check(&ctx);
    }
    Ok(())
}

#[test]
fn show_beside_keeps_the_divider_when_a_split_loses_its_first_pane() -> io::Result<()> {
    for side in [0, 1] {
        let root = tempfile::tempdir()?;
        let (mut app, path) = window(root.path())?;
        app.sidebar_open = false;
        app.right_sidebar_open = false;
        let a = terminal(&app, &path)?;
        let b = terminal(&app, &path)?;
        let c = terminal(&app, &path)?;
        let first = a.id();
        let second = b.id();
        let ids = [b.input_id(), c.input_id()];
        let (split, _) = Split::Leaf(a).insert(&|_| true, true, b);
        let mut tabs = Tabs::new(
            vec![Tab::Terminal(split), Tab::Terminal(Split::Leaf(c))],
            1 - side,
        );
        tabs.show_beside(side);
        let id = tabs.beside_layout(&path).unwrap().panel;
        app.benches.insert(path.clone(), tabs);
        let ctx = render(&mut app);
        drag(&mut app, &ctx, id, false, -270.);
        let before = grids(&ctx, ids);
        let tabs = app.benches.get_mut(&path).unwrap();
        let saved = tabs.beside_layout(&path).unwrap().ratio;
        assert!(!saved.is_auto());
        for _ in 0..2 {
            let old = tabs.list[0].key();
            let Tab::Terminal(split) = &mut tabs.list[0] else {
                unreachable!()
            };
            split.swap(&|t| t.id() == first, &|t| t.id() == second);
            tabs.remap_key(&old, &tabs.list[0].key());
            assert_eq!(tabs.beside_layout(&path).unwrap().ratio, saved);
        }
        let removed = tabs.remove_pane(0, first);
        assert!(removed.is_some());
        let after = frame(&mut app, &ctx, SIZE, vec![], ids);
        assert!(
            (before[1].x - after[1].x).abs() < 2.,
            "{before:?} -> {after:?}"
        );
        app.save_state(&ctx);
        drop(app);
        let (_, _, restored) = reopen(root.path(), ids)?;
        same_size(after, restored);
    }
    Ok(())
}

#[test]
fn a_promoted_chat_keeps_its_pair_but_a_separate_tab_does_not() {
    use ruca_sessions::Uuid;
    let path = Path::new("workspace");
    let mut tabs = Tabs::new(vec![Tab::new_chat(), Tab::new_browser(), Tab::Graph], 0);
    tabs.show_beside(1);
    let saved = serde_json::from_str("0.3").unwrap();
    tabs.remember_beside_ratio(saved);
    let other = serde_json::from_str("0.72").unwrap();
    tabs.show_beside(2);
    tabs.remember_beside_ratio(other);
    let conversation = Uuid::new_v4();
    tabs.replace_tab(0, Tab::Conversation(conversation, "title".into()))
        .unwrap();
    assert_eq!(tabs.beside_layout(path).unwrap().ratio, other);
    tabs.show_beside(1);
    assert_eq!(tabs.beside_layout(path).unwrap().ratio, saved);
    let browser = tabs.close(1);
    tabs.list.push(browser);
    tabs.show_beside(2);
    assert!(tabs.beside_layout(path).unwrap().ratio.is_auto());
    tabs.show_beside(1);
    assert_eq!(tabs.beside_layout(path).unwrap().ratio, other);
}

#[test]
fn changing_the_front_tab_keeps_the_visible_side_diffs_scroll_state() {
    use egui::scroll_area::State;
    let ctx = Context::default();
    crate::configure_style(&ctx);
    let path = Path::new("workspace");
    let commit = "a".repeat(40);
    let mut tabs = Tabs::new(
        vec![
            Tab::Chat,
            Tab::new_browser(),
            Tab::CommitDiff(crate::history::CommitDiff::new(commit.clone())),
        ],
        0,
    );
    tabs.show_beside(2);
    let mut diff = crate::diff::DiffView::new(format!(
        "diff --git a/test b/test\n--- a/test\n+++ b/test\n@@ -0,0 +1,300 @@\n{}",
        "+line\n".repeat(300)
    ));
    let mut draw = |tabs: &Tabs| {
        let layout = tabs.beside_layout(path).unwrap();
        let panel = layout.panel;
        let mut ratio = layout.ratio;
        let mut scroll = None;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, SIZE)),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    Divider::beside(panel).show(ui, egui::Frame::NONE, &mut ratio, |ui| {
                        // CommitDiff scopes its plain DiffView to the workspace and SHA.
                        ui.push_id((path, &commit), |ui| {
                            diff.show_active(ui, false);
                            scroll = Some(ui.make_persistent_id(Id::new("scroll_area")));
                        });
                    });
                });
            },
        );
        let id = scroll.unwrap();
        (id, State::load(&ctx, id).unwrap())
    };
    let (id, mut state) = draw(&tabs);
    state.offset.y = 320.;
    state.store(&ctx, id);
    assert_eq!(draw(&tabs).1.offset.y, 320.);
    tabs.focus(1);
    assert_eq!(draw(&tabs).1.offset.y, 320.);
}

#[test]
fn changing_the_front_tab_mid_drag_does_not_resize_the_new_pair() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    let tabs = app.benches.get_mut(&path).unwrap();
    *tabs = Tabs::new(vec![Tab::Chat, Tab::new_browser(), Tab::new_chat()], 0);
    tabs.show_beside(1);
    let id = tabs.beside_layout(&path).unwrap().panel;
    let ctx = render(&mut app);
    let from = controls::panel_handle(&ctx, id).unwrap().rect.center();
    let button = |pos, pressed| Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Default::default(),
    };
    for event in [
        Event::PointerMoved(from),
        button(from, true),
        Event::PointerMoved(from + vec2(100., 0.)),
    ] {
        frame(&mut app, &ctx, SIZE, vec![event], []);
    }
    let tabs = app.benches.get_mut(&path).unwrap();
    let ratio = tabs.beside_layout(&path).unwrap().ratio;
    assert!(!ratio.is_auto());
    tabs.focus(2);
    let target = from + vec2(170., 0.);
    for event in [Event::PointerMoved(target), button(target, false)] {
        frame(&mut app, &ctx, SIZE, vec![event], []);
    }
    let tabs = app.benches.get_mut(&path).unwrap();
    let shown = tabs.beside_layout(&path).unwrap();
    assert_eq!(shown.panel, id);
    assert!(shown.ratio.is_auto());
    tabs.focus(0);
    assert_eq!(tabs.beside_layout(&path).unwrap().ratio, ratio);
    Ok(())
}
