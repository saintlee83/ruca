use super::*;
use egui::pos2;

const LEFT: Side = (false, true);
const RIGHT: Side = (false, false);
const UP: Side = (true, true);
const DOWN: Side = (true, false);

fn file(name: &str) -> Tab {
    Tab::File(name.into())
}

fn rect(x: [f32; 2], y: [f32; 2]) -> Rect {
    Rect::from_x_y_ranges(x[0]..=x[1], y[0]..=y[1])
}

/// Tabs 100 wide in a row 500 wide and 40 high, of which 450 are in sight.
fn row(left: f32, top: f32, tabs: usize) -> Strip {
    let tab = |n| {
        let x = left + n as f32 * (100. + theme::PILL_GAP);
        rect([x, x + 100.], [top, top + 40.])
    };
    Strip {
        row: rect([left, left + 500.], [top, top + 40.]),
        view: rect([left, left + 450.], [top, top + 40.]),
        tabs: (0..tabs).map(tab).collect(),
    }
}

/// a, b and c in one group whose body is 500 by 1000.
fn one() -> (Tabs, Places) {
    let places = Places {
        strips: [Some(row(0., 0., 3)), None],
        bodies: [Some(rect([0., 500.], [40., 1040.])), None],
        panes: vec![],
    };
    (Tabs::new(["a", "b", "c"].map(file).into(), 0), places)
}

/// The same with x and y in a second group on the right.
fn two() -> (Tabs, Places) {
    let mut tabs = Tabs::new(["a", "b", "c", "x", "y"].map(file).into(), 0);
    tabs.move_to_group(3, true, false, false);
    tabs.move_to_group(4, true, false, false);
    let places = Places {
        strips: [Some(row(0., 0., 3)), Some(row(500., 0., 2))],
        bodies: [
            Some(rect([0., 500.], [40., 1040.])),
            Some(rect([500., 1000.], [40., 1040.])),
        ],
        panes: vec![],
    };
    (tabs, places)
}

#[test]
fn a_side_takes_the_outer_fifth_and_the_middle_and_the_points_below_the_strip_nothing() {
    let (tabs, places) = one();
    let at = |x, y| places.landing(&tabs, 1, None, pos2(x, y));
    let side = |side, x, y| Some((Landing::Group(side), rect(x, y)));
    let (wide, high) = ([0., 500.], [40., 1040.]);
    assert_eq!(at(99., 540.), side(LEFT, [0., 250.], high));
    assert_eq!(at(101., 540.), None);
    assert_eq!(at(399., 540.), None);
    assert_eq!(at(401., 540.), side(RIGHT, [250., 500.], high));
    assert_eq!(at(250., 239.), side(UP, wide, [40., 540.]));
    assert_eq!(at(250., 241.), None);
    assert_eq!(at(250., 839.), None);
    assert_eq!(at(250., 841.), side(DOWN, wide, [540., 1040.]));
    assert_eq!(at(250., 540.), None);
    // Beside goes before below in the corners.
    assert_eq!(at(10., 1030.), side(LEFT, [0., 250.], high));
    for x in [10., 250., 490.] {
        assert_eq!(at(x, 57.), None);
        assert!(at(x, 59.).is_some());
    }
    assert_eq!(at(250., 1041.), None);

    // A tab alone has nothing to be split from.
    let alone = Tabs::new(vec![file("a")], 0);
    assert_eq!(places.landing(&alone, 0, None, pos2(10., 540.)), None);
}

#[test]
fn a_line_stands_where_the_tab_goes_and_none_where_it_is() {
    let (mut tabs, places) = one();
    let strip = |tabs: &Tabs, from, x| {
        let landing = places.landing(tabs, from, None, pos2(x, 20.));
        landing.map(|(landing, line)| (landing, line.center().x, line.height()))
    };
    let line = |place, x| Some((Landing::Strip(false, place), x, 30.));
    // The middles of the tabs are at 50, 156 and 262.
    assert_eq!(strip(&tabs, 1, 49.), line(0, 1.));
    for x in [50., 155., 156., 261.] {
        assert_eq!(strip(&tabs, 1, x), None, "{x}");
    }
    for x in [262., 480., 700.] {
        assert_eq!(strip(&tabs, 1, x), line(3, 315.), "{x}");
    }
    assert_eq!(strip(&tabs, 0, 200.), line(2, 209.));
    // The first is pinned: nothing goes before it, and it goes nowhere else.
    tabs.pinned = 1;
    assert_eq!(strip(&tabs, 2, 10.), line(1, 103.));
    assert_eq!(strip(&tabs, 1, 10.), None);
    assert_eq!(strip(&tabs, 0, 480.), None);
    // A tab scrolled out of the strip is not in the way of the end in sight.
    let mut scrolled = row(0., 0., 5);
    scrolled.tabs[4] = rect([460., 560.], [0., 40.]);
    assert_eq!(scrolled.place(480.), 4);
    assert_eq!(scrolled.line(5).center().x, 449.);
}

#[test]
fn the_group_under_the_pointer_takes_the_tab_and_a_group_of_one_can_change_sides() {
    let (mut tabs, places) = two();
    let at = |tabs: &Tabs, from, x, y| places.landing(tabs, from, None, pos2(x, y));
    let whole = |second: bool| {
        let area = places.bodies[usize::from(second)].unwrap();
        Some((Landing::Strip(second, usize::MAX), area))
    };
    // Over its own group nothing changes, wherever it is.
    for (from, left) in [(1, 0.), (3, 500.)] {
        for (x, y) in [(250., 540.), (10., 540.), (490., 540.), (250., 1030.)] {
            assert_eq!(at(&tabs, from, left + x, y), None);
        }
    }
    for (x, y) in [(750., 540.), (510., 540.), (750., 45.), (750., 1030.)] {
        assert_eq!(at(&tabs, 1, x, y), whole(true));
        assert_eq!(at(&tabs, 3, x - 500., y), whole(false));
    }
    // Between the two of the other strip, and at the ends of both.
    let place = |from, x| at(&tabs, from, x, 20.).map(|(landing, _)| landing);
    assert_eq!(place(1, 600.), Some(Landing::Strip(true, 1)));
    assert_eq!(place(1, 501.), Some(Landing::Strip(true, 0)));
    assert_eq!(place(1, 2000.), Some(Landing::Strip(true, 2)));
    assert_eq!(place(3, 499.), Some(Landing::Strip(false, 3)));
    assert_eq!(place(3, -300.), Some(Landing::Strip(false, 0)));

    // x is alone on the right now, and that is where it is already.
    tabs.move_to_group(4, false, false, false);
    let x = tabs.index_of(&file("x").key()).unwrap();
    let side = |tabs: &Tabs, x: usize, at_x, y| at(tabs, x, at_x, y).map(|(landing, _)| landing);
    assert_eq!(side(&tabs, x, 10., 540.), Some(Landing::Group(LEFT)));
    assert_eq!(side(&tabs, x, 250., 50.), Some(Landing::Group(UP)));
    assert_eq!(side(&tabs, x, 250., 1030.), Some(Landing::Group(DOWN)));
    assert_eq!(at(&tabs, x, 490., 540.), whole(false));
    assert_eq!(at(&tabs, x, 250., 540.), whole(false));

    // A group that is gone takes nothing.
    tabs.group = None;
    assert_eq!(at(&tabs, 1, 750., 540.), None);
}
