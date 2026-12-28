//! A strip with more tabs than it has room for, under the wheel and under a dragged tab.
use super::*;
use egui::{Event, Pos2};

/// Two groups side by side, or one below the other, each with twenty tabs more.
fn full(root: &Path, down: bool) -> io::Result<(Window, PathBuf)> {
    let (mut h, path) = split(root, down, false)?;
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    for second in [false, true] {
        for n in 0..20 {
            let name = format!("{}-{n}.png", if second { "right" } else { "left" });
            tabs.insert_in_group(Tab::Image(name.into()), second, None);
        }
    }
    let (left, right) = (
        0,
        tabs.index_of(&Tab::File("three.txt".into()).key()).unwrap(),
    );
    tabs.focus(right);
    tabs.focus(left);
    h.run_steps(4);
    Ok((h, path))
}

/// The body of a tab, which its close button is at the end of.
pub(super) fn tab(h: &Window, name: &str) -> Pos2 {
    h.get_by_label(&format!("Close {name}")).rect().center() - vec2(30., 0.)
}

pub(super) fn names(h: &Window, path: &Path, second: bool) -> Vec<String> {
    let tabs = &h.state().benches[path];
    let strip = tabs.group_indices(second).into_iter();
    strip.map(|at| tabs.title(at)).collect()
}

pub(super) fn point(h: &mut Window, at: Pos2, pressed: Option<bool>) {
    let events = &mut h.input_mut().events;
    events.push(Event::PointerMoved(at));
    events.extend(pressed.map(|pressed| Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }));
    h.step();
}

fn wheel(h: &mut Window, at: Pos2, delta: egui::Vec2) {
    h.input_mut().events.extend([
        Event::PointerMoved(at),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta,
            modifiers: Modifiers::NONE,
        },
    ]);
    h.run_steps(16);
}

#[test]
fn the_plain_wheel_scrolls_the_strip_under_the_pointer_and_nothing_else() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = full(temp.path(), false)?;
    let text = "line\n".repeat(300);
    h.state_mut().explorer.as_mut().unwrap().documents[0].text = text.into();
    h.run_steps(3);
    let id = h.state().benches[&path].editor_id(&path, Path::new("one.txt"));
    let below = |h: &Window| {
        let at = h
            .ctx
            .data(|d| d.get_temp::<egui::Vec2>(id.with("source-scroll")));
        at.unwrap()
    };
    let over = tab(&h, "left-1.png");
    let at = |h: &Window, name: &str| tab(h, name).x;
    let (left, right) = (at(&h, "left-1.png"), at(&h, "right-1.png"));
    wheel(&mut h, over, vec2(0., -120.));
    assert_eq!(at(&h, "left-1.png"), left - 120.);
    // Sideways as before, with a trackpad.
    wheel(&mut h, over, vec2(-60., 0.));
    assert_eq!(at(&h, "left-1.png"), left - 180.);
    wheel(&mut h, over, vec2(0., 80.));
    assert_eq!(at(&h, "left-1.png"), left - 100.);
    // Past its end as well, what is below keeps its place.
    wheel(&mut h, over, vec2(0., -9_000.));
    wheel(&mut h, over, vec2(0., -90.));
    assert_eq!(at(&h, "right-1.png"), right);
    assert_eq!(below(&h), egui::Vec2::ZERO);
    let editor = pos2(over.x, over.y + 300.);
    wheel(&mut h, editor, vec2(0., -90.));
    assert_eq!(below(&h), vec2(0., 90.));
    Ok(())
}

#[test]
fn escape_leaves_a_dragged_tab_where_it_was() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = full(temp.path(), false)?;
    let tabs = |h: &Window| [false, true].map(|second| names(h, &path, second));
    let before = tabs(&h);
    let from = tab(&h, "left-1.png");
    // Over its own strip, and over the work area, whose edge takes a tab to the other group.
    for way in [vec2(250., 0.), vec2(0., 400.)] {
        point(&mut h, from, Some(true));
        point(&mut h, from + vec2(12., 0.), None);
        point(&mut h, from + way, None);
        h.key_press(Key::Escape);
        h.run_steps(3);
        point(&mut h, from + way, Some(false));
        h.run_steps(4);
        assert_eq!(tabs(&h), before, "{way:?}");
    }
    Ok(())
}

#[test]
fn a_tab_dragged_past_the_outer_end_of_a_strip_goes_to_that_end() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = full(temp.path(), false)?;
    h.state_mut().sidebar_open = true;
    h.state_mut().right_sidebar_open = true;
    h.run_steps(4);
    // Over the sidebars.
    for (name, x) in [("two.txt", 60.), ("four.txt", 1430.)] {
        let from = tab(&h, name);
        point(&mut h, from, Some(true));
        point(&mut h, from + vec2(12., 0.), None);
        point(&mut h, pos2(x, from.y), None);
        h.run_steps(200);
        point(&mut h, pos2(x, from.y), Some(false));
        h.run_steps(4);
    }
    assert_eq!(names(&h, &path, false).first().unwrap(), "two.txt");
    assert_eq!(names(&h, &path, true).last().unwrap(), "four.txt");
    Ok(())
}

#[test]
fn a_dragged_tab_scrolls_its_own_strip_and_lands_at_the_end_in_view() -> io::Result<()> {
    for down in [false, true] {
        drag_in(down)?;
    }
    Ok(())
}

fn drag_in(down: bool) -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = full(temp.path(), down)?;
    h.state_mut().benches.get_mut(&path).unwrap().pin(0);
    h.run_steps(2);
    let right = names(&h, &path, true);
    let other = tab(&h, "right-1.png");
    let from = tab(&h, "left-1.png");
    // To the last point of the strip, where its chevron is.
    let end = h
        .get_all_by_label("Scroll tabs right")
        .map(|node| node.rect().center())
        .min_by(|a, b| (a.x + a.y).total_cmp(&(b.x + b.y)))
        .unwrap();
    point(&mut h, from, Some(true));
    point(&mut h, from + vec2(12., 0.), None);
    point(&mut h, end, None);
    let begun = tab(&h, "left-19.png").x;
    h.run_steps(3);
    let some = begun - tab(&h, "left-19.png").x;
    assert!(some > 20., "{some}");
    h.run_steps(200);
    assert!(tab(&h, "left-19.png").x < end.x);
    // The strip beside it, whose end is not under the pointer, stays.
    assert_eq!(tab(&h, "right-1.png"), other);
    point(&mut h, end, Some(false));
    h.run_steps(4);
    let left = names(&h, &path, false);
    assert_eq!(left.first().unwrap(), "one.txt");
    assert_eq!(left.last().unwrap(), "left-1.png");
    assert_eq!(left.len(), 22, "it stays in its group");
    assert_eq!(names(&h, &path, true), right);

    // Held in the middle of the strip nothing moves, and the chevrons and menus still work.
    let from = tab(&h, "left-19.png");
    point(&mut h, from, Some(true));
    point(&mut h, from - vec2(150., 0.), None);
    let still = tab(&h, "left-19.png");
    h.run_steps(5);
    assert_eq!(tab(&h, "left-19.png"), still);
    point(&mut h, from, Some(false));
    h.run_steps(3);

    // Let go over the other strip, it goes to that group, which keeps its place.
    let other = tab(&h, "right-1.png");
    let to = other + vec2(10., 0.);
    let from = tab(&h, "left-19.png");
    point(&mut h, from, Some(true));
    point(&mut h, from + vec2(12., 0.), None);
    point(&mut h, to, None);
    h.run_steps(20);
    assert_eq!(tab(&h, "right-1.png"), other);
    point(&mut h, to, Some(false));
    h.run_steps(4);
    let right = names(&h, &path, true);
    let at = right.iter().position(|name| name == "right-1.png").unwrap();
    assert_eq!(right[at + 1], "left-19.png");
    // The groups stay beside or below each other.
    assert_eq!(h.state().benches[&path].group.as_ref().unwrap().down, down);

    // The close button and the menu of a tab in the scrolled strip are its own.
    h.get_by_label("Close left-18.png").click();
    h.run_steps(4);
    assert!(h.query_by_label("Close left-18.png").is_none());
    let at = tab(&h, "left-17.png");
    for pressed in [true, false] {
        h.input_mut().events.extend([
            Event::PointerMoved(at),
            Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
        h.run_steps(2);
    }
    h.get_by_label("Close Others");
    Ok(())
}
