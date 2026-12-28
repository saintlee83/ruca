use super::*;
use crate::{
    diff::ink,
    find::{Place, ask, offer},
};
use egui::{Event, ImeEvent};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};

const PATCH: &str = concat!(
    "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,4 +1,4 @@ word\n",
    " word 한글 word\n",
    "-    word moved\n",
    "+  word moved\n",
    "-old wordy\n",
    "+new Word\n",
    " last\n",
);

fn search(find: Find, whitespace: bool) -> Vec<Hit> {
    let pattern = find.pattern().unwrap();
    let source = Source::new(PATCH.into(), false, whitespace);
    source.search(&pattern, 0, MOST, &[]).hits
}

fn find(query: &str) -> Find {
    let mut find = Find::default();
    find.query = query.into();
    find
}

/// The text of a match on each side that has it.
fn text(hit: &Hit, whitespace: bool) -> [Option<String>; 2] {
    let lines: Vec<_> = PATCH.split_inclusive('\n').collect();
    let kinds = classify(PATCH);
    let projection = Projection::new(PATCH, &kinds, whitespace);
    let line = hit.line as usize;
    let old = projection.lines(&kinds).find(|row| row.0 == line);
    let old = old.and_then(|row| row.1).unwrap_or(line);
    [(0, old), (1, line)].map(|(side, line)| {
        let at = hit.chars(Some(side))?;
        Some(lines[line].chars().skip(at.start).take(at.len()).collect())
    })
}

#[test]
fn both_sides_of_a_diff_are_searched_and_an_unchanged_line_once() {
    let hits = search(find("word"), false);
    let lines: Vec<_> = hits.iter().map(|hit| hit.line).collect();
    // Not the headers. The line whose indentation alone changed is one line.
    assert_eq!(lines, [4, 4, 6, 7, 8]);
    for hit in &hits[..3] {
        assert_eq!(text(hit, false), [(); 2].map(|_| Some("word".to_owned())));
    }
    assert_eq!((hits[2].old, hits[2].new), (Some(5), Some(3)));
    assert_eq!(text(&hits[3], false), [Some("word".into()), None]);
    assert_eq!(text(&hits[4], false), [None, Some("Word".into())]);
    // With white space shown it is two lines.
    let hits = search(find("word"), true);
    let lines: Vec<_> = hits.iter().map(|hit| hit.line).collect();
    assert_eq!(lines, [4, 4, 5, 6, 7, 8]);

    let count = |find| search(find, false).len();
    let [mut case, mut word] = [find("word"), find("word")];
    (case.case, word.word) = (true, true);
    assert_eq!((count(case), count(word)), (4, 4));
    // The marker is no part of a line, and the ends of it are where a pattern ends.
    let regex = |query| {
        let mut find = find(query);
        find.regex = true;
        find
    };
    assert_eq!(count(regex("^(old|new|last$)")), 3);
    assert_eq!((count(find("+new")), count(regex("x*"))), (0, 0));
    // Not a line to go to, as in a file.
    assert_eq!(count(find(":1")), 0);
    assert_eq!(ink::body("+a\n"), "a");
}

type Window = Harness<'static, DiffView>;

fn window(view: DiffView) -> Window {
    let mut h = Harness::builder()
        .with_size(egui::vec2(700.0, 400.0))
        .build_state(
            |ctx, view: &mut DiffView| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    offer(ctx, Place::Front, || view.show_active(ui, true));
                });
            },
            view,
        );
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    h
}

fn settle(h: &mut Window) {
    for _ in 0..30_000 {
        h.step();
        if !h.state().search.busy() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(!h.state().search.busy());
    h.run_steps(3);
}

fn open(h: &mut Window, query: &str) {
    ask(&h.ctx, Place::Front, Ask::Open);
    h.run_steps(2);
    h.input_mut().events.push(Event::Text(query.into()));
    settle(h);
}

fn press(h: &mut Window, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    settle(h);
}

/// Three hundred lines, of which one near the middle and one near the end changed.
fn long() -> String {
    let line = |n: usize| match n {
        150 | 290 => format!("-was target {n}\n+is target {n}\n"),
        n => format!(" line {n}\n"),
    };
    let body: String = (1..=300).map(line).collect();
    format!("diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,300 +1,300 @@\n{body}")
}

fn offset(h: &Window) -> f32 {
    h.state().place.unwrap().1
}

/// Where the current match was painted.
fn current(h: &Window) -> Rect {
    fn within(shape: &Shape, found: &mut Vec<Rect>) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| within(shape, found)),
            Shape::Rect(rect) if rect.stroke.color == find::HIGHLIGHT => found.push(rect.rect),
            _ => {}
        }
    }
    let mut found = vec![];
    for shape in &h.output().shapes {
        within(&shape.shape, &mut found);
    }
    assert_eq!(found.len(), 1, "{found:?}");
    found[0]
}

#[test]
fn a_file_tab_goes_from_match_to_match_and_back_in_both_layouts() {
    for split in [false, true] {
        let mut view = DiffView::for_file(long(), "f");
        view.split = split;
        let mut h = window(view);
        let start = offset(&h);
        open(&mut h, "target");
        // Typing moves nothing.
        h.get_by_label("4 found");
        assert_eq!(offset(&h), start);
        press(&mut h, Modifiers::NONE, Key::Enter);
        h.get_by_label("1 of 4");
        // It was in view already.
        assert_eq!(offset(&h), start);
        press(&mut h, Modifiers::NONE, Key::Enter);
        press(&mut h, Modifiers::NONE, Key::Enter);
        h.get_by_label("3 of 4");
        assert!(offset(&h) > start + 1000., "{} of {start}", offset(&h));
        let view = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(700.0, 400.0));
        assert!(view.contains_rect(current(&h)), "{:?}", current(&h));
        // Past the end it starts over, and back again.
        press(&mut h, Modifiers::NONE, Key::Enter);
        press(&mut h, Modifiers::NONE, Key::Enter);
        h.get_by_label("1 of 4");
        press(&mut h, Modifiers::SHIFT, Key::Enter);
        h.get_by_label("4 of 4");
        // Escape gives the keyboard back, and the steps between changes go on from here.
        press(&mut h, Modifiers::NONE, Key::Escape);
        assert!(h.query_by_label("4 of 4").is_none());
        assert_eq!(h.ctx.memory(|m| m.focused()), None);
        let at = h.state().at;
        press(&mut h, Modifiers::SHIFT, Key::F7);
        assert!(h.state().at < at);
        // The query is still there, and selected.
        ask(&h.ctx, Place::Front, Ask::Step(1));
        settle(&mut h);
        assert_eq!(h.ctx.memory(|m| m.focused()), None);
        h.get_by_label_contains(" of 4");
        open(&mut h, "line 299");
        h.get_by_label("1 found");
    }
}

#[test]
fn a_match_opens_the_hidden_lines_and_the_folded_file_around_it() {
    let mut h = window(DiffView::for_file(long(), "f"));
    crate::diff::unchanged::set(&h.ctx, true);
    h.run_steps(3);
    assert!(h.query_by_label_contains(" line 40\n").is_none());
    open(&mut h, "line 40");
    press(&mut h, Modifiers::NONE, Key::Enter);
    h.get_by_label_contains(" line 40\n");
    current(&h);
    h.state_mut().fold(0, true);
    h.run_steps(3);
    assert!(h.query_by_label_contains(" line 40\n").is_none());
    press(&mut h, Modifiers::NONE, Key::Enter);
    h.get_by_label_contains(" line 40\n");
}

#[test]
fn a_match_far_to_the_right_or_in_a_wrapped_line_is_seen() {
    for (split, wrap) in [(false, false), (true, false), (false, true)] {
        let long = "가나다 ".repeat(400);
        let patch = format!("--- a/f\n+++ b/f\n@@ -1 +1 @@\n-short\n+{long}needle {long}\n");
        let mut view = DiffView::for_file(patch, "f");
        view.split = split;
        let mut h = window(view);
        crate::diff::set_wrap(&h.ctx, wrap);
        h.run_steps(3);
        open(&mut h, "needle");
        press(&mut h, Modifiers::NONE, Key::Enter);
        h.get_by_label("1 of 1");
        let at = current(&h);
        let left = if split { 350.0 } else { 0.0 };
        assert!(
            at.left() > left && at.right() < 700.0 && at.top() > 0.0 && at.bottom() < 400.0,
            "{split} {wrap} {at:?}"
        );
        // As wide as it is written.
        assert!((20.0..80.0).contains(&at.width()), "{at:?}");
    }
}

#[test]
fn the_search_goes_on_in_a_new_patch_and_while_that_is_read() {
    let mut h = window(DiffView::for_file(long(), "f"));
    open(&mut h, "target");
    press(&mut h, Modifiers::NONE, Key::Enter);
    let focused = h.ctx.memory(|m| m.focused());
    assert!(focused.is_some());
    let more = long().replace(" line 10\n", " target 10\n");
    let mut view = DiffView::for_file(more, "f");
    view.keep_search(h.state_mut());
    *h.state_mut() = view;
    settle(&mut h);
    h.get_by_label("2 of 5");
    assert_eq!(h.ctx.memory(|m| m.focused()), focused);
    // The keys that egui takes from a field while a syllable is composed.
    for event in [ImeEvent::Enabled, ImeEvent::Preedit("ㅎ".into())] {
        h.input_mut().events.push(Event::Ime(event));
    }
    h.step();
    let step = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    h.input_mut().events.push(step);
    h.input_mut()
        .events
        .push(Event::Ime(ImeEvent::Commit("한".into())));
    settle(&mut h);
    assert_eq!(h.state().search.find.query, "target한");
    assert_eq!(h.ctx.memory(|m| m.focused()), focused);
    assert_eq!(h.state().search.steps, 0);
    // Now nothing is left out.
    h.get_by_label("No results");
    h.state_mut().truncated = true;
    h.state_mut().search.outdate();
    settle(&mut h);
    h.get_by_label("0 found");
}

#[test]
fn a_pattern_that_is_none_and_an_empty_query_find_nothing() {
    let mut h = window(DiffView::for_file(long(), "f"));
    ask(&h.ctx, Place::Front, Ask::Step(1));
    settle(&mut h);
    // Nothing to look for yet: it is asked for.
    assert!(h.ctx.memory(|m| m.focused()).is_some());
    h.state_mut().search.find.regex = true;
    h.input_mut().events.push(Event::Text("(".into()));
    settle(&mut h);
    h.get_by_label("Invalid regular expression");
    press(&mut h, Modifiers::NONE, Key::Enter);
    h.get_by_label("Invalid regular expression");
    h.get_by_label("Close find").click();
    h.run_steps(3);
    assert!(h.query_by_label("Close find").is_none());
}

#[test]
fn a_search_begins_at_the_line_on_top_wherever_the_patch_has_it() {
    let view = DiffView::new(crate::diff::preference_tests::MIXED.to_owned());
    // The third of the lines as they are shown, though the first ones come after it in the patch.
    assert_eq!(view.row_of(5), (3, 0, 0));
    let end = "\\ No newline at end of file\n";
    let view = DiffView::new(long() + end);
    let last = view.text.lines().count() - 1;
    assert_eq!(view.row_of(3).0, 0);
    // Below all of them, and not back at the first.
    assert_eq!([last - 1, last].map(|line| view.row_of(line).0), [302, 302]);
    assert!(view.row_of(last - 1) < view.row_of(last));
}

#[test]
fn a_frame_costs_no_more_than_the_matches_in_view() {
    for (split, wrap) in [(false, true), (true, false), (false, false)] {
        let long = "a".repeat(20_000);
        let patch = format!("--- a/f\n+++ b/f\n@@ -1 +1 @@\n-b\n+{long}\n");
        let mut view = DiffView::for_file(patch, "f");
        view.split = split;
        let mut h = window(view);
        crate::diff::set_wrap(&h.ctx, wrap);
        h.run_steps(3);
        open(&mut h, "a");
        press(&mut h, Modifiers::NONE, Key::Enter);
        h.get_by_label("1 of 20000");
        find::PLACES.set(0);
        h.step();
        let looked = find::PLACES.get();
        assert!((30..5_000).contains(&looked), "{looked} {split} {wrap}");
    }
}

#[test]
fn a_screen_reader_is_told_the_controls_and_the_count_once_it_stays() {
    use egui::accesskit::Live;
    let mut h = window(DiffView::for_file(long(), "f"));
    open(&mut h, "target");
    for name in [
        "Find in diff",
        "Match Case",
        "Match Whole Word",
        "Use Regular Expression",
        "Previous match",
        "Next match",
        "Close find",
    ] {
        h.get_by_label(name);
    }
    let said = |h: &Window, count| h.get_by_label(count).accesskit_node().live();
    h.key_press(Key::Enter);
    while h.query_by_label("1 of 4").is_none() {
        h.step();
    }
    assert_eq!(said(&h, "1 of 4"), Live::Off);
    h.run_steps(4);
    assert_eq!(said(&h, "1 of 4"), Live::Polite);
}
