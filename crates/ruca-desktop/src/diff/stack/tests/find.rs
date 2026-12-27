use super::*;
use crate::find::{Ask, Place, ask, offer};
use egui::Key;

fn searching(stack: Stack) -> Window {
    let page = Page {
        stack,
        saved: vec![],
        scroll: None,
        away: false,
    };
    let mut h = Harness::builder()
        .with_size(vec2(980.0, 600.0))
        .build_state(
            |ctx, page: &mut Page| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    offer(ctx, Place::Front, || page.stack.show(ui, true));
                    page.scroll = Some(ui.make_persistent_id(Id::new("scroll_area")));
                });
            },
            page,
        );
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    h
}

/// Draws until everything is searched, and looks at every frame.
fn settle(h: &mut Window, mut look: impl FnMut(&mut Window)) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        h.step();
        look(h);
        let stack = &h.state().stack;
        assert!(Arc::strong_count(&stack.reads) <= READS + 1);
        if !stack.reading() && !stack.search.busy() {
            break;
        }
        assert!(Instant::now() < deadline, "the search never ended");
        std::thread::sleep(Duration::from_millis(2));
    }
    h.run_steps(3);
}

fn open(h: &mut Window, query: &str) {
    ask(&h.ctx, Place::Front, Ask::Open);
    h.run_steps(2);
    h.input_mut().events.push(Event::Text(query.into()));
    h.step();
}

fn enter(h: &mut Window, modifiers: Modifiers) {
    h.key_press_modifiers(modifiers, Key::Enter);
    settle(h, |_| {});
}

/// The line of the match gone to, once it is in view.
#[track_caller]
fn seen(h: &Window) -> String {
    assert!((0.0..560.0).contains(&below(h)), "{}", below(h));
    let stack = &h.state().stack;
    let (i, line) = stack.at.unwrap();
    let view = stack.sections[i].view.as_ref().unwrap();
    view.text.lines().nth(line).unwrap().to_owned()
}

/// How far below the top of the view the match gone to is.
fn below(h: &Window) -> f64 {
    let stack = &h.state().stack;
    let (i, line) = stack.at.unwrap();
    let view = stack.sections[i].view.as_ref().unwrap();
    stack.tops[i] + f64::from(view.place(line).unwrap()) - stack.offset
}

#[test]
fn matches_go_from_file_to_file_and_open_a_folded_one() {
    for split in [false, true] {
        let mut stack = Stack::of(&[A, B, C].concat());
        stack.split = split;
        let mut h = searching(stack);
        click(&mut h, "Collapse one");
        open(&mut h, "another");
        settle(&mut h, |_| {});
        h.get_by_label("2 found");
        // Nothing of the last file can be searched, but nothing is missing either.
        assert!(h.query_by_label_contains("not searched").is_none());
        visible(&h, "one", false);
        enter(&mut h, Modifiers::NONE);
        h.get_by_label("1 of 2");
        visible(&h, "one", true);
        assert_eq!(seen(&h), "+another one");
        enter(&mut h, Modifiers::NONE);
        assert_eq!(seen(&h), "-another two");
        enter(&mut h, Modifiers::NONE);
        assert_eq!(seen(&h), "+another one");
        // The keys between changes work beside it, and so do its notes after it.
        press(&mut h, Modifiers::NONE);
        assert_eq!(h.state().stack.at.unwrap().0, 1);
        h.key_press(Key::Escape);
        h.run_steps(2);
        assert!(h.query_by_label("Close find").is_none());
        assert_eq!(h.ctx.memory(|m| m.focused()), None);
    }
}

#[test]
fn files_that_are_not_read_yet_are_searched_without_a_wrong_count() {
    let (_tmp, path) = repo();
    let mut h = searching(Stack::new(&path, listed(&path)));
    finish(&mut h, |_| {});
    let read_before = read(&h);
    open(&mut h, "f39 line");
    let mut waited = false;
    settle(&mut h, |h| {
        waited |= h
            .query_by_label_contains("files not searched yet")
            .is_some();
        let left = h.query_by_label_contains("not searched yet").is_some();
        let none = h.query_by_label("No results").is_some();
        assert!(!none, "files left: {left}");
    });
    assert!(waited);
    h.get_by_label("30 found");
    // They were read for the search alone, and the page stays where it is.
    assert_eq!((read(&h), h.state().stack.offset), (read_before, 0.0));
    enter(&mut h, Modifiers::NONE);
    h.get_by_label("1 of 30");
    assert_eq!(seen(&h), "+f39 line 1");
    // Not for every query again.
    let stack = &h.state().stack;
    assert!(stack.search.kept() >= 40);
    // Nowhere at all: that is known in the end.
    open(&mut h, "nowhere");
    settle(&mut h, |_| {});
    h.get_by_label("No results");
}

#[test]
fn a_step_waits_for_the_files_between_and_a_scroll_calls_it_off() {
    let (_tmp, path) = repo();
    let mut h = searching(Stack::new(&path, listed(&path)));
    finish(&mut h, |_| {});
    // Before any other file is searched.
    open(&mut h, "line 30");
    h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
    settle(&mut h, |_| {});
    h.get_by_label("40 of 40");
    assert_eq!(seen(&h), "+f39 line 30");
    let mut h = searching(Stack::new(&path, listed(&path)));
    finish(&mut h, |_| {});
    open(&mut h, "f38 line 9");
    h.key_press(Key::Enter);
    h.step();
    assert!(h.state().stack.search.busy());
    scroll(&mut h, 50.0);
    settle(&mut h, |_| {});
    h.get_by_label("1 found");
    assert_eq!(h.state().stack.offset, 50.0);
}

#[test]
fn a_match_and_the_place_stay_while_files_load_and_change() {
    let (_tmp, path) = repo();
    let mut h = searching(Stack::new(&path, listed(&path)));
    finish(&mut h, |_| {});
    open(&mut h, "line 15");
    settle(&mut h, |_| {});
    for _ in 0..21 {
        enter(&mut h, Modifiers::NONE);
    }
    h.get_by_label("21 of 40");
    assert_eq!(seen(&h), "+f20 line 15");
    let place = below(&h);
    // One more match above it, one less, and a file that is gone.
    fs::write(path.join("f05"), lines("f05", 15).repeat(2)).unwrap();
    fs::write(path.join("f07"), "nothing\n").unwrap();
    git(&path, &["checkout", "-q", "f10"]);
    h.state_mut().stack.refresh(listed(&path));
    settle(&mut h, |h| {
        let now = below(h);
        assert!((now - place).abs() < 1.5, "{place} to {now}");
    });
    h.get_by_label("20 of 39");
    assert!(h.ctx.memory(|m| m.focused()).is_some());
    enter(&mut h, Modifiers::NONE);
    assert_eq!(seen(&h), "+f21 line 15");
    // Without its file the search goes on from the next one.
    fs::remove_file(path.join("f21")).unwrap();
    h.state_mut().stack.refresh(listed(&path));
    settle(&mut h, |_| {});
    h.get_by_label("38 found");
    enter(&mut h, Modifiers::NONE);
    assert_eq!(seen(&h), "+f22 line 15");
}

#[test]
fn files_shown_on_request_only_are_named_as_left_out() {
    let (_tmp, path) = repo();
    git(&path, &["checkout", "-q", "."]);
    git(&path, &["clean", "-qfd"]);
    fs::write(path.join("yarn.lock"), "locked\n").unwrap();
    fs::write(path.join("a"), "a\n").unwrap();
    let mut h = searching(Stack::new(&path, listed(&path)));
    finish(&mut h, |_| {});
    open(&mut h, "locked");
    settle(&mut h, |_| {});
    h.get_by_label("0 found");
    h.get_by_label("1 file not searched");
    h.get_by_label("Load diff: yarn.lock").click();
    settle(&mut h, |_| {});
    h.get_by_label("1 found");
    assert!(h.query_by_label_contains("not searched").is_none());
    // Files that the page does not even list.
    h.state_mut().stack.unlisted = 2;
    h.run_steps(3);
    h.get_by_label("2 files not searched");
    h.state_mut().stack.unlisted = 0;
    h.state_mut().stack.truncated = true;
    open(&mut h, "nowhere");
    settle(&mut h, |_| {});
    h.get_by_label("0 found");
    h.get_by_label("Only the listed files are searched");
}

#[test]
fn another_comparison_goes_on_with_the_search() {
    let mut h = searching(Stack::of(A));
    open(&mut h, "changed");
    settle(&mut h, |_| {});
    h.get_by_label("1 found");
    let focused = h.ctx.memory(|m| m.focused());
    let mut next = Stack::of(&[A, B].concat());
    let page = &mut h.state_mut().stack;
    std::mem::swap(page, &mut next);
    page.follow(next);
    settle(&mut h, |_| {});
    h.get_by_label("2 found");
    assert_eq!(h.ctx.memory(|m| m.focused()), focused);
}

#[test]
fn a_submodule_is_searched_again_after_a_refresh() {
    let (_tmp, path) = repo();
    let module = path.join("z");
    fs::create_dir(&module).unwrap();
    git(&module, &["init", "-q", "-b", "main"]);
    fs::write(module.join("own"), "own\n").unwrap();
    git(&module, &["add", "."]);
    git(&module, &["commit", "-qm", "own"]);
    git(&path, &["add", "z"]);
    git(&module, &["commit", "-qm", "next", "--allow-empty"]);
    let mut h = searching(Stack::new(&path, listed(&path)));
    finish(&mut h, |_| {});
    open(&mut h, "-dirty");
    settle(&mut h, |_| {});
    h.get_by_label("No results");
    // The list is the same as before.
    fs::write(module.join("own"), "other\n").unwrap();
    h.state_mut().stack.refresh(listed(&path));
    settle(&mut h, |_| {});
    h.get_by_label("1 found");
}
