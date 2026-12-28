//! Tabs and panes land where the pointer lets them go, as the mark says before, and nothing
//! else changes.
use super::strip_scroll::{names, point, tab};
use super::*;
use crate::split::Split;
use crate::theme::STATUS_BAR_HEIGHT;
use crate::workbench::terminal_launch::tests::terminal;
use egui::{Event, Pos2};

/// Holds what is at `from` over `to`, and gives what is marked there.
fn hold(h: &mut Window, from: Pos2, to: Pos2) -> Option<Rect> {
    point(h, from, Some(true));
    point(h, from + vec2(12., 0.), None);
    point(h, to, None);
    h.run_steps(2);
    marked(h)
}

fn marked(h: &Window) -> Option<Rect> {
    let id = egui::Id::new("tab-drop-mark");
    let layer = egui::LayerId::new(egui::Order::Foreground, id);
    h.ctx.memory(|m| {
        let shown = m.areas().visible_last_frame(&layer);
        m.area_rect(id).filter(|_| shown)
    })
}

fn release(h: &mut Window, at: Pos2) {
    point(h, at, Some(false));
    h.run_steps(4);
}

fn drag(h: &mut Window, from: Pos2, to: Pos2) {
    hold(h, from, to);
    release(h, to);
}

/// The work area below the strip of the only group.
fn area(h: &Window) -> Rect {
    let screen = h.ctx.screen_rect();
    Rect::from_min_max(
        pos2(h.state().rail_width(), HEADER_HEIGHT),
        screen.max - vec2(0., STATUS_BAR_HEIGHT),
    )
}

/// The gap after a tab, which is where a line would stand.
fn after(h: &Window, name: &str) -> Pos2 {
    let close = h.get_by_label(&format!("Close {name}")).rect().center();
    close + vec2(16. + theme::PILL_GAP / 2., 0.)
}

/// Both strips and how the groups are laid out.
type Layout = ([Vec<String>; 2], Option<(bool, bool)>);

fn laid_out(h: &Window, path: &Path) -> Layout {
    let group = h.state().benches[path].group.as_ref();
    let strips = [false, true].map(|second| names(h, path, second));
    (strips, group.map(|group| (group.down, group.before)))
}

fn strips<const A: usize, const B: usize>(first: [&str; A], second: [&str; B]) -> [Vec<String>; 2] {
    let named = |names: &[&str]| names.iter().map(|name| format!("{name}.txt")).collect();
    [named(&first), named(&second)]
}

/// The layout as the next start finds it.
fn saved(h: &mut Window, root: &Path, path: &Path) -> io::Result<Desktop> {
    let ctx = h.ctx.clone();
    h.state_mut().save_state(&ctx);
    let app = Desktop::new(ruca_workspace::Store::new(root.join("state")))?;
    let (was, now) = (&h.state().benches[path], &app.benches[path]);
    let keys = |tabs: &Tabs| {
        [false, true].map(|second| {
            let strip = tabs.group_indices(second).into_iter();
            strip.map(|at| tabs.list[at].key()).collect::<Vec<_>>()
        })
    };
    assert_eq!(keys(was), keys(now));
    let side = |tabs: &Tabs| tabs.group.as_ref().map(|g| (g.down, g.before));
    assert_eq!(side(was), side(now));
    assert_eq!(was.group_fronts(), now.group_fronts());
    Ok(app)
}

#[test]
fn a_tab_splits_the_work_area_from_its_outer_fifth_only() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), false, false)?;
    for (x, y, side) in [
        (0.1, 0.5, Some((false, true))),
        (0.9, 0.5, Some((false, false))),
        (0.5, 0.1, Some((true, true))),
        (0.5, 0.9, Some((true, false))),
        (0.3, 0.5, None),
        (0.7, 0.5, None),
        (0.5, 0.3, None),
        (0.5, 0.7, None),
        (0.5, 0.5, None),
        // Just below the strip.
        (0.1, 0.01, None),
        (0.5, 0.01, None),
    ] {
        h.state_mut().benches.get_mut(&path).unwrap().group = None;
        h.run_steps(3);
        let before = laid_out(&h, &path);
        let area = area(&h);
        let (from, to) = (tab(&h, "two.txt"), area.lerp_inside(vec2(x, y)));
        drag(&mut h, from, to);
        let Some(side) = side else {
            assert_eq!(laid_out(&h, &path), before, "{x} {y}");
            continue;
        };
        let rest = ["one", "three", "four", "five"];
        let split = (strips(rest, ["two"]), Some(side));
        assert_eq!(laid_out(&h, &path), split, "{x} {y}");
        assert_eq!(shown(&h).2, "two.txt");
        saved(&mut h, temp.path(), &path)?;
        // Back where it was, for the next.
        let (from, to) = (tab(&h, "two.txt"), after(&h, "one.txt"));
        drag(&mut h, from, to);
        assert_eq!(laid_out(&h, &path), before);
    }
    Ok(())
}

#[test]
fn the_mark_is_over_the_pane_and_covers_what_the_tab_takes() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), false, false)?;
    h.state_mut().benches.get_mut(&path).unwrap().group = None;
    h.run_steps(3);
    let area = area(&h);
    let from = tab(&h, "two.txt");
    let near = |a: Option<Rect>, b: Rect| {
        let a = a.unwrap_or(Rect::NOTHING);
        assert!(
            (a.min - b.min).length() < 1. && (a.max - b.max).length() < 1.,
            "{a} {b}"
        );
    };
    let right = area.lerp_inside(vec2(0.9, 0.5));
    let mark = hold(&mut h, from, right);
    near(mark, area.with_min_x(area.center().x));
    // A web page is above all that is painted, and makes room for menus and the like.
    #[cfg(target_os = "macos")]
    assert!(crate::browser::covered(&h.ctx, area));
    // The mark follows the pointer, and goes where nothing would change.
    for at in [
        area.center(),
        pos2(right.x, HEADER_HEIGHT + 5.),
        pos2(-20., right.y),
    ] {
        point(&mut h, at, None);
        h.run_steps(2);
        assert_eq!(marked(&h), None, "{at}");
    }
    let line = after(&h, "three.txt");
    point(&mut h, line, None);
    h.run_steps(2);
    let mark = marked(&h).unwrap();
    assert!(
        (mark.center().x - line.x).abs() < 1. && mark.width() < 3.,
        "{mark}"
    );
    point(&mut h, area.lerp_inside(vec2(0.5, 0.9)), None);
    h.run_steps(2);
    near(marked(&h), area.with_min_y(area.center().y));
    // Another window comes to the front, and a web page is in sight again.
    h.input_mut().focused = false;
    h.input_mut().events.push(Event::WindowFocused(false));
    h.run_steps(2);
    assert_eq!(marked(&h), None);
    #[cfg(target_os = "macos")]
    assert!(!crate::browser::covered(&h.ctx, area));
    release(&mut h, area.lerp_inside(vec2(0.5, 0.9)));
    assert!(h.state().benches[&path].group.is_none());
    Ok(())
}

#[test]
fn with_two_groups_the_one_under_the_pointer_takes_the_tab() -> io::Result<()> {
    for (down, before) in [(false, false), (false, true), (true, false), (true, true)] {
        let temp = tempfile::tempdir()?;
        let (mut h, path) = split(temp.path(), down, before)?;
        let start = laid_out(&h, &path);
        // Places in the first and the second group, across and down.
        let all = area(&h);
        let place = |second: bool, x: f32, y: f32| {
            let half = 0.5 * f32::from(u8::from(second != before));
            all.lerp_inside(match down {
                false => vec2(half + x / 2., y),
                true => vec2(x, half + y / 2.),
            })
        };
        for (name, own) in [("one.txt", false), ("four.txt", true)] {
            for (x, y) in [(0.5, 0.5), (0.1, 0.6), (0.9, 0.6), (0.5, 0.9)] {
                let from = tab(&h, name);
                drag(&mut h, from, place(own, x, y));
                assert_eq!(laid_out(&h, &path), start, "{name} {x} {y}");
            }
        }
        // Ruca has two groups at most: from its middle and its sides the other one takes it.
        let from = tab(&h, "one.txt");
        drag(&mut h, from, place(true, 0.5, 0.5));
        let joined = strips(["two"], ["three", "four", "five", "one"]);
        assert_eq!(laid_out(&h, &path), (joined, start.1));
        let from = tab(&h, "four.txt");
        drag(&mut h, from, place(false, 0.1, 0.5));
        let joined = strips(["two", "four"], ["three", "five", "one"]);
        assert_eq!(laid_out(&h, &path), (joined, start.1));
        assert_eq!(shown(&h).2, "four.txt");
        saved(&mut h, temp.path(), &path)?;
    }
    Ok(())
}

#[test]
fn a_tab_alone_in_its_group_takes_the_side_that_is_marked() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), false, false)?;
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    for name in ["one.txt", "four.txt", "five.txt"] {
        let at = tabs.index_of(&Tab::File(name.into()).key()).unwrap();
        tabs.move_to_group(at, false, false, false);
    }
    tabs.group.as_mut().unwrap().ratio = serde_json::from_str("0.3").unwrap();
    h.run_steps(3);
    let all = area(&h);
    // Three is on the right with 30 of 100. The first group is what is left of that.
    let from = tab(&h, "three.txt");
    let mark = hold(&mut h, from, all.lerp_inside(vec2(0.3, 0.9))).unwrap();
    assert!((mark.top() - all.center().y).abs() < 1., "{mark}");
    release(&mut h, all.lerp_inside(vec2(0.3, 0.9)));
    let kept = strips(["one", "two", "four", "five"], ["three"]);
    assert_eq!(laid_out(&h, &path), (kept.clone(), Some((true, false))));
    assert!(
        h.state().benches[&path]
            .group
            .as_ref()
            .unwrap()
            .ratio
            .is_auto()
    );
    let from = tab(&h, "three.txt");
    drag(&mut h, from, all.lerp_inside(vec2(0.05, 0.3)));
    assert_eq!(laid_out(&h, &path), (kept, Some((false, true))));
    assert_eq!(shown(&h).2, "three.txt");
    saved(&mut h, temp.path(), &path)?;

    // The first group can be the one that is a tab alone.
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    for name in ["two.txt", "four.txt", "five.txt"] {
        let at = tabs.index_of(&Tab::File(name.into()).key()).unwrap();
        tabs.move_to_group(at, true, false, false);
    }
    h.run_steps(3);
    let from = tab(&h, "one.txt");
    drag(&mut h, from, all.lerp_inside(vec2(0.25, 0.05)));
    let (strips, side) = laid_out(&h, &path);
    assert_eq!(
        (strips[0].as_slice(), side),
        (&["one.txt".to_owned()][..], Some((true, false)))
    );
    Ok(())
}

#[test]
fn a_tab_lands_between_two_tabs_of_the_other_strip() -> io::Result<()> {
    for down in [false, true] {
        let temp = tempfile::tempdir()?;
        let (mut h, path) = split(temp.path(), down, false)?;
        let (from, to) = (tab(&h, "one.txt"), after(&h, "three.txt"));
        let mark = hold(&mut h, from, to);
        assert!(
            (mark.unwrap_or(Rect::NOTHING).center() - to).length() < 1.,
            "{mark:?} {to}"
        );
        release(&mut h, to);
        let side = Some((down, false));
        let joined = strips(["two"], ["three", "one", "four", "five"]);
        assert_eq!(laid_out(&h, &path), (joined, side));
        assert_eq!(shown(&h).2, "one.txt");
        // The same in its own strip, both ways.
        let (from, to) = (tab(&h, "one.txt"), after(&h, "four.txt"));
        drag(&mut h, from, to);
        let (from, to) = (tab(&h, "five.txt"), after(&h, "three.txt"));
        drag(&mut h, from, to);
        let sorted = strips(["two"], ["three", "five", "four", "one"]);
        assert_eq!(laid_out(&h, &path), (sorted, side));
        // Nothing goes before a pinned tab, and the line says so.
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        let at = tabs.index_of(&Tab::File("three.txt".into()).key()).unwrap();
        tabs.pin(at);
        h.run_steps(3);
        let (from, to) = (tab(&h, "four.txt"), tab(&h, "three.txt") - vec2(40., 0.));
        let mark = hold(&mut h, from, to).unwrap_or(Rect::NOTHING);
        let end = after(&h, "three.txt");
        assert!((mark.center().x - end.x).abs() < 1., "{mark} {end}");
        release(&mut h, to);
        let sorted = strips(["two"], ["three", "four", "five", "one"]);
        assert_eq!(laid_out(&h, &path), (sorted, side));
        // The last tab of a group takes the group with it.
        let (from, to) = (tab(&h, "two.txt"), after(&h, "four.txt"));
        drag(&mut h, from, to);
        let all = strips(["three", "four", "two", "five", "one"], []);
        assert_eq!(laid_out(&h, &path), (all, None));
        saved(&mut h, temp.path(), &path)?;
    }
    Ok(())
}

#[test]
fn a_drag_that_is_given_up_or_ends_nowhere_changes_nothing() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), false, false)?;
    let start = laid_out(&h, &path);
    let between = after(&h, "three.txt");
    let from = tab(&h, "one.txt");
    // Outside of the window, at the height of a strip and elsewhere.
    for at in [
        pos2(-5., from.y),
        pos2(1445., from.y),
        pos2(700., -5.),
        pos2(1000., 905.),
    ] {
        assert_eq!(hold(&mut h, from, at), None, "{at}");
        release(&mut h, at);
        assert_eq!(laid_out(&h, &path), start, "{at}");
    }
    // Escape, and a tab of the same name in another workspace.
    assert!(hold(&mut h, from, between).is_some());
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert_eq!(marked(&h), None);
    release(&mut h, between);
    assert_eq!(laid_out(&h, &path), start);
    hold(&mut h, from, between);
    let key = Tab::File("one.txt".into()).key();
    let other = tab_drop::Drag::Tab("elsewhere".into(), key);
    egui::DragAndDrop::set_payload(&h.ctx, other);
    release(&mut h, between);
    assert_eq!(laid_out(&h, &path), start);

    // The tab closes while it is held, and none beside it moves instead.
    hold(&mut h, from, between);
    h.state_mut().close_or_ask(&path, 0);
    h.run_steps(2);
    release(&mut h, between);
    let rest = strips(["two"], ["three", "four", "five"]);
    assert_eq!(laid_out(&h, &path), (rest, start.1));
    // The group it is held over goes.
    let from = tab(&h, "two.txt");
    let middle = area(&h).lerp_inside(vec2(0.75, 0.5));
    assert!(hold(&mut h, from, middle).is_some());
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.insert_in_group(Tab::Image("six.txt".into()), false, None);
    for name in ["three.txt", "four.txt", "five.txt"] {
        let tabs = &h.state().benches[&path];
        let at = tabs.index_of(&Tab::File(name.into()).key()).unwrap();
        h.state_mut().close_or_ask(&path, at);
    }
    h.run_steps(2);
    assert_eq!(marked(&h), None);
    release(&mut h, middle);
    assert_eq!(laid_out(&h, &path), (strips(["two", "six"], []), None));
    Ok(())
}

#[test]
fn a_release_changes_the_tabs_where_there_is_a_mark_and_nowhere_else() -> io::Result<()> {
    // A tab of several beside the other group, and one alone below it, between whole pixels.
    for (scale, down, name, second) in [
        (1.25, false, "one.txt", 2..5),
        (1.5, true, "five.txt", 4..5),
    ] {
        let temp = tempfile::tempdir()?;
        let (mut h, path) = split(temp.path(), down, false)?;
        h.set_pixels_per_point(scale);
        h.run_steps(2);
        let all = Rect::from_min_max(pos2(area(&h).left(), 0.), area(&h).max);
        let (seam, strip) = (all.center(), HEADER_HEIGHT);
        let near = |at: f32| [-0.6, -0.2, 0., 0.2, 0.6].map(|by| at + by);
        let xs = [all.left() + 1., seam.x, all.right() - 1.]
            .map(near)
            .concat();
        let ys = [
            strip,
            strip + 18.,
            seam.y,
            seam.y + strip,
            all.bottom() - 1.,
        ];
        let ys = ys.map(near).concat();
        let across = xs.iter().flat_map(|x| [18., 300.].map(|y| pos2(*x, y)));
        let along = ys
            .iter()
            .flat_map(|y| [0.1, 0.4, 0.9].map(|x| pos2(all.width() * x, *y)));
        for to in across.chain(along) {
            let files = ["one", "two", "three", "four", "five"];
            let files = files.map(|file| Tab::File(format!("{file}.txt").into()));
            let mut tabs = Tabs::new(files.into(), 0);
            for at in second.clone() {
                tabs.move_to_group(at, true, down, false);
            }
            h.state_mut().benches.insert(path.clone(), tabs);
            h.run_steps(3);
            let before = laid_out(&h, &path);
            let from = tab(&h, name);
            let mark = hold(&mut h, from, to);
            release(&mut h, to);
            let changed = laid_out(&h, &path) != before;
            assert_eq!(changed, mark.is_some(), "{scale} {to} {mark:?}");
            let lines = mark.is_none_or(|mark| mark.width() < 3. || mark.expand(1.).contains(to));
            assert!(lines, "{scale} {to} {mark:?}");
        }
    }
    Ok(())
}

#[test]
fn a_drop_keeps_edits_drafts_and_pages() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), false, false)?;
    let app = h.state_mut();
    app.explorer.as_mut().unwrap().documents[0]
        .text
        .push_str("-edited");
    let tabs = app.benches.get_mut(&path).unwrap();
    let (chat, page) = (Tab::new_chat(), Tab::new_browser());
    let keys = [chat.key(), page.key()];
    for tab in [page, chat] {
        tabs.insert_in_group(tab, false, None);
    }
    // A chat is made when it first shows.
    h.run_steps(4);
    h.state_mut().benches.get_mut(&path).unwrap().focus(0);
    h.run_steps(4);
    let held = |h: &Window| {
        let tabs = &h.state().benches[&path];
        let drafts: Vec<_> = tabs.chat_drafts.keys().copied().collect();
        (drafts, tabs.list.len())
    };
    let before = held(&h);
    assert_eq!(before.0.len(), 1);
    let between = after(&h, "three.txt");
    let from = tab(&h, "one.txt");
    drag(&mut h, from, between);
    for key in keys {
        let tabs = &h.state().benches[&path];
        let title = tabs.title(tabs.index_of(&key).unwrap());
        let (from, to) = (tab(&h, &title), after(&h, "three.txt"));
        drag(&mut h, from, to);
        let tabs = &h.state().benches[&path];
        assert!(tabs.in_group(tabs.index_of(&key).unwrap()), "{title}");
    }
    assert_eq!(held(&h), before);
    let document = &h.state().explorer.as_ref().unwrap().documents[0];
    assert!(document.dirty() && document.text.ends_with("-edited"));
    assert_eq!(std::fs::read_to_string(path.join("one.txt"))?, "one.txt");
    Ok(())
}

/// The two groups, with a terminal tab of the panes a and b beside each other at the end of the
/// first one.
fn panes(root: &Path) -> io::Result<(Window, PathBuf, [Uuid; 2])> {
    let (mut h, path) = split(root, false, false)?;
    let app = h.state_mut();
    let mut a = terminal(app, &path)?;
    a.name = Some("mine".into());
    let b = terminal(app, &path)?;
    let ids = [a.id(), b.id()];
    let (split, _) = Split::Leaf(a).insert(&|_| true, false, b);
    let tabs = app.benches.get_mut(&path).unwrap();
    tabs.insert_in_group(Tab::Terminal(split), false, None);
    h.run_steps(4);
    Ok((h, path, ids))
}

/// Where a pane's own screen is.
fn screen(h: &Window, path: &Path, id: Uuid) -> Rect {
    let tabs = &h.state().benches[path];
    let mut panes = tabs.terminals().flat_map(|split| split.leaves());
    let pane = panes.find(|pane| pane.id() == id).unwrap();
    h.ctx.read_response(pane.input_id()).unwrap().rect
}

/// The grip in the header of a pane.
fn grip(h: &Window, path: &Path, id: Uuid) -> Pos2 {
    screen(h, path, id).left_top() + vec2(7., -14.)
}

/// The panes of the tab that has this one, `|` beside and `/` below each other.
fn shape(h: &Window, path: &Path, of: Uuid, ids: [Uuid; 2]) -> String {
    fn write(split: &Split<char>) -> String {
        match split {
            Split::Leaf(name) => name.to_string(),
            Split::Branch {
                down,
                first,
                second,
                ..
            } => {
                let line = if *down { '/' } else { '|' };
                format!("{}{line}{}", write(first), write(second))
            }
        }
    }
    let tabs = &h.state().benches[path];
    let mut splits = tabs.terminals();
    let split = splits.find(|split| split.leaves().iter().any(|t| t.id() == of));
    write(
        &split
            .unwrap()
            .map(&|t| if t.id() == ids[0] { 'a' } else { 'b' }),
    )
}

#[test]
fn a_pane_lands_beside_above_or_below_another() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, [a, b]) = panes(temp.path())?;
    let ids = [a, b];
    let starts = h.state().sessions.list()?.len();
    // The side nearest to the pointer takes it, and there is no middle without one, as in Orca.
    for (pane, onto, x, y, then) in [
        (a, b, 0.5, 0.95, "b/a"),
        (a, b, 0.5, 0.3, "a/b"),
        (b, a, 0.05, 0.5, "b|a"),
        (b, a, 0.7, 0.5, "a|b"),
        // There already, and on itself.
        (a, b, 0.1, 0.5, "a|b"),
        (b, b, 0.5, 0.9, "a|b"),
    ] {
        let from = grip(&h, &path, pane);
        let to = screen(&h, &path, onto).lerp_inside(vec2(x, y));
        let now = shape(&h, &path, a, ids);
        let mark = hold(&mut h, from, to);
        assert_eq!(mark.is_some(), now != then, "{now} {then} {mark:?}");
        assert!(mark.is_none_or(|mark| mark.contains(to)), "{mark:?} {to}");
        release(&mut h, to);
        assert_eq!(shape(&h, &path, a, ids), then);
        // The tab's place, group and name stay with it, whichever pane is its first.
        let tabs = &h.state().benches[&path];
        assert_eq!(
            (tabs.list.len(), tabs.group_indices(false)[2]),
            (6, tabs.front)
        );
        let app = saved(&mut h, temp.path(), &path)?;
        let same = |tabs: &Tabs| tabs.terminals().next().unwrap().map(&|t| t.id());
        assert!(same(&app.benches[&path]) == same(&h.state().benches[&path]));
    }
    // The same terminals, not new ones.
    let tabs = &h.state().benches[&path];
    let named = |t: &&Terminal| t.name.as_deref() == Some("mine");
    let leaves = tabs.terminals().flat_map(|split| split.leaves());
    assert_eq!(
        leaves.filter(named).map(Terminal::id).collect::<Vec<_>>(),
        [a]
    );
    assert_eq!(h.state().sessions.list()?.len(), starts);

    // Escape, a place that is no pane, and a pane of another tab.
    let from = grip(&h, &path, a);
    let to = screen(&h, &path, b).lerp_inside(vec2(0.5, 0.9));
    assert!(hold(&mut h, from, to).is_some());
    h.key_press(Key::Escape);
    h.run_steps(2);
    release(&mut h, to);
    drag(&mut h, from, pos2(1200., 400.));
    assert_eq!(shape(&h, &path, a, ids), "a|b");
    let app = h.state_mut();
    let c = terminal(app, &path)?;
    let other = c.id();
    let tabs = app.benches.get_mut(&path).unwrap();
    tabs.insert_in_group(Tab::Terminal(Split::Leaf(c)), true, None);
    h.run_steps(4);
    let to = screen(&h, &path, other).lerp_inside(vec2(0.5, 0.9));
    assert_eq!(hold(&mut h, from, to), None);
    release(&mut h, to);
    assert_eq!(shape(&h, &path, a, ids), "a|b");
    Ok(())
}

#[test]
fn a_pane_becomes_a_tab_of_the_strip_it_is_dropped_on() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path, [a, b]) = panes(temp.path())?;
    let place = |h: &Window, id: Uuid| {
        let tabs = &h.state().benches[&path];
        let at = tabs.index_of(&id.to_string()).unwrap();
        let second = tabs.in_group(at);
        let place = tabs.group_indices(second).iter().position(|i| *i == at);
        (second, place.unwrap())
    };
    // Between the two tabs of the other group, where the line stands. The pane is the first of
    // its tab, which keeps its place under the name of the one that stays.
    let (from, to) = (grip(&h, &path, a), after(&h, "three.txt"));
    let mark = hold(&mut h, from, to).unwrap_or(Rect::NOTHING);
    assert!((mark.center() - to).length() < 1., "{mark} {to}");
    release(&mut h, to);
    assert_eq!((place(&h, a), place(&h, b)), ((true, 1), (false, 2)));
    let tabs = &h.state().benches[&path];
    assert_eq!(
        (tabs.list.len(), tabs.front),
        (7, tabs.index_of(&a.to_string()).unwrap())
    );
    let Some(Tab::Terminal(split)) = tabs.front() else {
        panic!("another tab is in front");
    };
    assert_eq!(split.focused().name.as_deref(), Some("mine"));
    saved(&mut h, temp.path(), &path)?;

    // A pane that is all of its tab takes the tab along.
    let (from, to) = (grip(&h, &path, a), after(&h, "one.txt"));
    drag(&mut h, from, to);
    assert_eq!((place(&h, a), place(&h, b)), ((false, 1), (false, 3)));

    // On the strip of its own group.
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let from = tabs.index_of(&a.to_string()).unwrap();
    let pane = tabs.remove_pane(from, a).unwrap();
    let at = tabs.index_of(&b.to_string()).unwrap();
    let Tab::Terminal(split) = std::mem::replace(&mut tabs.list[at], Tab::NewSession) else {
        unreachable!();
    };
    tabs.list[at] = Tab::Terminal(split.insert(&|_| true, false, pane).0);
    tabs.focus(at);
    h.run_steps(4);
    let (from, to) = (grip(&h, &path, a), after(&h, "one.txt"));
    drag(&mut h, from, to);
    assert_eq!((place(&h, a), place(&h, b)), ((false, 1), (false, 3)));
    Ok(())
}

#[test]
fn a_press_on_the_grip_of_a_lone_pane_leaves_its_tab() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, path) = split(temp.path(), false, false)?;
    let app = h.state_mut();
    // Room above the text, and the grip is lower than the first points below the strip.
    app.settings.terminal_padding_y = 16.;
    let lone = terminal(app, &path)?;
    let id = lone.id();
    let tabs = app.benches.get_mut(&path).unwrap();
    tabs.group = None;
    tabs.insert_in_group(Tab::Terminal(Split::Leaf(lone)), false, None);
    h.run_steps(4);
    let before = laid_out(&h, &path);
    // It shows under the pointer.
    let grip = screen(&h, &path, id).left_top() + vec2(13., 13.);
    assert!(grip.y > HEADER_HEIGHT + 18.);
    point(&mut h, grip, None);
    h.run_steps(2);
    // Held as it is, and with a click that slips.
    for slip in [vec2(0., 0.), vec2(9., 9.)] {
        point(&mut h, grip, Some(true));
        point(&mut h, grip + slip, None);
        h.run_steps(2);
        assert!(tab_drop::dragging(&h.ctx));
        assert_eq!(marked(&h), None);
        release(&mut h, grip + slip);
        assert_eq!(laid_out(&h, &path), before);
    }
    let left = area(&h).lerp_inside(vec2(0.1, 0.5));
    drag(&mut h, grip, left);
    assert_eq!(laid_out(&h, &path).1, Some((false, true)));
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.group_indices(true), [tabs.front]);
    Ok(())
}
