use super::*;
use crate::tests::window;
use eframe::egui::{self, Rect, vec2};
use egui_kittest::kittest::Queryable;
use std::io;

type Harness = egui_kittest::Harness<'static, Desktop>;

fn sized(h: &mut Harness, width: f32) {
    h.set_size(vec2(width, 480.0));
    h.run_steps(3);
}

/// What shows of the two sidebars, and how wide.
fn shown(h: &Harness) -> [Option<f32>; 2] {
    let app = h.state();
    [
        (Side::Left, app.sidebar_open),
        (Side::Right, app.right_sidebar_open),
    ]
    .map(|(side, open)| open.then(|| rect(h, side.id()).width()))
}

fn rect(h: &Harness, id: Id) -> Rect {
    PanelState::load(&h.ctx, id).unwrap().rect
}

/// What the sidebars leave for the workbench.
fn workbench(h: &Harness) -> f32 {
    let app = h.state();
    let left = match app.sidebar_open {
        true => rect(h, Side::Left.id()).right(),
        false => rect(h, Id::new("app-rail")).right(),
    };
    let right = match app.right_sidebar_open {
        true => rect(h, Side::Right.id()).left(),
        false => h.ctx.screen_rect().right(),
    };
    right - left
}

#[test]
fn the_right_sidebar_gives_way_first_and_both_come_back_as_they_were() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    h.state_mut().saved.sidebar_width = Some(400.0);
    h.state_mut().saved.right_sidebar_width = Some(450.0);
    sized(&mut h, 1400.0);
    assert_eq!(shown(&h), [Some(400.0), Some(450.0)]);

    let down: Vec<_> = (28..=69).rev().map(|step| step as f32 * 20.0).collect();
    let mut seen = vec![];
    for width in down.iter().chain(down.iter().rev()) {
        sized(&mut h, *width);
        assert!(workbench(&h) >= 319.0, "{width}: {}", workbench(&h));
        let open = shown(&h).map(|side| side.is_some());
        assert_ne!(open, [false, true], "{width}");
        if seen.last() != Some(&open) {
            seen.push(open);
        }
        // Neither the width nor what is open is changed by the window.
        let saved = h.state().snapshot(&h.ctx);
        assert_eq!(saved.sidebar_width, Some(400.0));
        assert_eq!(saved.right_sidebar_width, Some(450.0));
        assert!(!saved.sidebar_hidden && !saved.right_sidebar_hidden);
    }
    let [both, left, none] = [[true, true], [true, false], [false, false]];
    assert_eq!(seen, [both, left, none, left, both]);
    sized(&mut h, 1400.0);
    assert_eq!(shown(&h), [Some(400.0), Some(450.0)]);
    Ok(())
}

#[test]
fn the_sidebar_the_user_opens_stays_and_the_other_one_gives_way() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let press = |h: &mut Harness| {
        h.get_by_label("Toggle right sidebar").click();
        h.run_steps(3);
    };
    let open = |h: &Harness| shown(h).map(|side| side.is_some());
    sized(&mut h, 760.0);
    assert_eq!(open(&h), [true, false]);
    press(&mut h);
    assert_eq!(open(&h), [false, true]);
    // The left one is opened over it, and the right one again.
    h.state_mut().sidebar_open = true;
    h.run_steps(3);
    assert_eq!(open(&h), [true, false]);
    press(&mut h);
    assert_eq!(open(&h), [false, true]);
    // Closed by the user it stays closed, also when there is room.
    press(&mut h);
    assert_eq!(open(&h), [true, false]);
    sized(&mut h, 1280.0);
    assert_eq!(open(&h), [true, false]);
    assert!(h.state().snapshot(&h.ctx).right_sidebar_hidden);
    // And so does the left one, which was away for a while.
    h.state_mut().sidebar_open = false;
    h.run_steps(3);
    assert_eq!(open(&h), [false, false]);
    Ok(())
}

#[test]
fn a_dragged_edge_goes_as_far_as_there_is_room_and_is_saved() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    sized(&mut h, 1000.0);
    let edge = rect(&h, Side::Left.id()).right();
    let start = egui::pos2(edge, 240.0);
    let press = |h: &mut Harness, pos, pressed| {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    };
    let to = |h: &mut Harness, x: f32| {
        let at = start + vec2(x, 0.0);
        h.input_mut().events.push(egui::Event::PointerMoved(at));
        h.run_steps(2);
        at
    };
    to(&mut h, 0.0);
    press(&mut h, start, true);
    to(&mut h, 30.0);
    assert_eq!(shown(&h)[0], Some(310.0));
    // The right one makes room down to its narrowest, and then the edge stops.
    let end = to(&mut h, 300.0);
    press(&mut h, end, false);
    h.run_steps(3);
    let [Some(left), Some(right)] = shown(&h) else {
        panic!("a sidebar closed under the pointer");
    };
    assert_eq!(right, LEAST);
    assert!(
        (319.0..=321.0).contains(&workbench(&h)),
        "{}",
        workbench(&h)
    );
    let saved = h.state().snapshot(&h.ctx);
    assert_eq!(saved.sidebar_width, Some(left));
    // Only what was dragged is a choice.
    assert_eq!(saved.right_sidebar_width, None);
    sized(&mut h, 1280.0);
    assert_eq!(shown(&h), [Some(left), Some(300.0)]);
    Ok(())
}

#[test]
fn the_right_sidebar_is_away_while_the_board_needs_its_room() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    for (open, right) in [(true, None), (false, Some(300.0))] {
        h.state_mut().board_open = open;
        h.run_steps(3);
        assert_eq!(shown(&h), [Some(280.0), right], "board {open}");
        assert!(!h.state().snapshot(&h.ctx).right_sidebar_hidden);
    }
    // Asked for, it comes all the same.
    h.state_mut().board_open = true;
    h.run_steps(3);
    h.state_mut().right_sidebar_open = true;
    h.run_steps(3);
    assert!(shown(&h)[1].is_some());
    Ok(())
}

#[test]
fn an_open_dialog_keeps_the_right_sidebar_that_may_have_asked_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    h.state_mut().quick_edit = Some((None, Default::default()));
    h.run_steps(3);
    sized(&mut h, 640.0);
    let open = |h: &Harness| shown(h).map(|side| side.is_some());
    assert_eq!(open(&h), [false, true]);
    // Then it gives way first, as ever.
    h.state_mut().quick_edit = None;
    h.run_steps(4);
    assert_eq!(open(&h), [true, false]);
    Ok(())
}
