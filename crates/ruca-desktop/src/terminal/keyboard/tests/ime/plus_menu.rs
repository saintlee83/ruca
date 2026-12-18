//! The + trigger owns keyboard cancellation. Grid is a disposable owner
//! whose SQLite input queue records exactly what each PTY would receive.
use super::*;
use std::time::{Duration, Instant};

fn settings_twice(h: &mut Window) {
    for _ in 0..2 {
        if cfg!(target_os = "macos") {
            h.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
        } else {
            let ctx = h.ctx.clone();
            h.state_mut()
                .run_command(&ctx, crate::shortcuts::Command::Settings);
        }
        h.run_steps(4);
        assert_eq!(h.state().page, Page::Settings);
        h.get_by_label("Back to app");
    }
    h.get_by_label("Back to app").click();
    h.run_steps(4);
    assert_eq!(h.state().page, Page::Workbench);
}

fn groups(root: &Path) -> io::Result<(Window, [Grid; 3])> {
    let (mut h, first, second) = window(root, true)?;
    h.set_size(egui::vec2(1720., 1080.));
    let path = h.state().workspace.clone().unwrap();
    let (third, other) = Grid::new(h.state(), &path, "Right group")?;
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.reveal(Tab::Terminal(Split::Leaf(other)));
    tabs.move_to_group(1, true, false, false);
    tabs.focus(0);
    h.run_steps(5);
    first.focused(&h);
    Ok((h, [first, second, third]))
}

fn cancel_right(h: &mut Window, inputs: &[Grid; 3]) {
    let folder = h.state().workspace.clone().unwrap();
    assert_eq!(h.get_all_by_label("New tab").count(), 2);
    h.get_all_by_label("New tab")
        .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap()
        .click();
    h.run_steps(4);
    assert_eq!(h.state().plus_target, Some((folder.clone(), true)));
    h.key_press(Key::Escape);
    h.run_steps(5);
    assert!(h.state().plus_target.is_none());
    let tabs = &h.state().benches[&folder];
    assert_eq!(
        (tabs.front, tabs.group_fronts(), tabs.list.len()),
        (0, Some((0, 1)), 2)
    );
    let focused = h
        .get_all_by_label("New tab")
        .filter(|node| node.is_focused())
        .collect::<Vec<_>>();
    assert_eq!(focused.len(), 1, "Escape returns to the invoking +");
    assert!(
        focused[0].rect().left() > h.ctx.screen_rect().center().x,
        "the inactive right strip's + must have focus"
    );
    drop(focused);
    h.input_mut()
        .events
        .push(Event::Text("not a shell command".into()));
    h.run_steps(2);
    assert!(inputs.iter().all(|g| g.bytes().is_empty()));
}

// Use the launcher's existing fixture seam before pressing any activation
// key. No path through this fixture starts a shell.
fn reserve(h: &mut Window, path: &Path) -> io::Result<Grid> {
    let (grid, terminal) = Grid::new(h.state(), path, "Created in right")?;
    h.ctx
        .data_mut(|d| d.insert_temp(Id::new("next-test-shell"), terminal.id()));
    Ok(grid)
}

#[test]
fn menu_cancel_on_the_inactive_group_keeps_the_exact_trigger_and_allows_keyboard_reentry()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, inputs) = groups(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    settings_twice(&mut h);
    inputs[0].focused(&h);
    cancel_right(&mut h, &inputs);
    let fresh = reserve(&mut h, &path)?;
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert_eq!(
        h.state().benches[&path].list.len(),
        2,
        "opening the menu cannot create a terminal"
    );
    assert_eq!(
        h.state().plus_target,
        Some((path.clone(), true)),
        "one Enter must only reopen the right menu"
    );
    assert!(h.state().session_starts.is_empty());
    h.get_by_label("New Terminal");
    h.key_press(Key::Escape);
    h.run_steps(3);
    h.key_down(Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().plus_target, Some((path.clone(), true)));
    // A repeated Enter and an unrelated modified Enter are not a fresh
    // unmodified submission, even when delivered in the same frame.
    h.input_mut().events.extend([
        stroke(Key::Enter, NONE, 2),
        stroke(Key::Enter, NONE, 3),
        stroke(Key::Enter, CTRL, 1),
        stroke(Key::Enter, CTRL, 3),
    ]);
    h.run_steps(3);
    assert_eq!(
        h.state().benches[&path].list.len(),
        2,
        "the repeat must not borrow a modified press"
    );
    assert_eq!(h.state().plus_target, Some((path.clone(), true)));
    h.key_press(Key::Enter);
    h.run_steps(4);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !h.state().session_starts.is_empty() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
        h.step();
    }
    h.run_steps(3);
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.group_indices(true), [1, 2]);
    assert_eq!(tabs.front, 2);
    fresh.focused(&h);
    type_line(&mut h, "new-key");
    assert_eq!(fresh.bytes(), b"new-key\r");
    assert!(inputs.iter().all(|g| g.bytes().is_empty()));
    h.key_press_modifiers(Modifiers::COMMAND, Key::W);
    h.run_steps(6);
    let tabs = &h.state().benches[&path];
    assert_eq!((tabs.front, tabs.group_fronts()), (1, Some((0, 1))));
    inputs[2].focused(&h);
    type_line(&mut h, "right-key");
    assert_eq!(inputs[2].bytes(), b"right-key\r");
    assert!(inputs[..2].iter().all(|g| g.bytes().is_empty()));
    assert_eq!(fresh.bytes(), b"new-key\r");
    Ok(())
}

#[test]
fn menu_cancel_space_reopens_a_single_strip_without_prefixing_the_query() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, left, other) = window(root.path(), false)?;
    let path = h.state().workspace.clone().unwrap();
    h.get_by_label("New tab").click();
    h.run_steps(3);
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.get_by_label("New tab").is_focused());
    let _unused = reserve(&mut h, &path)?;
    h.input_mut().events.extend([
        stroke(Key::Space, NONE, 1),
        Event::Text(" ".into()),
        stroke(Key::Space, NONE, 3),
    ]);
    h.run_steps(3);
    assert_eq!(h.state().plus_target, Some((path.clone(), false)));
    assert!(
        h.state().plus_query.is_empty(),
        "opening space leaked into the query"
    );
    h.input_mut().events.push(Event::Text("a b".into()));
    h.run_steps(3);
    assert_eq!(h.state().plus_query, "a b");
    left.click(&mut h);
    assert!(h.state().plus_target.is_none());
    type_line(&mut h, "after-click");
    assert_eq!(left.bytes(), b"after-click\r");
    assert!(other.bytes().is_empty());
    Ok(())
}
