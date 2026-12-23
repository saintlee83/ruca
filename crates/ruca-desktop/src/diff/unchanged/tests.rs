use super::*;
use eframe::egui;
use egui_kittest::{Harness, kittest::Queryable};

type Window = Harness<'static, DiffView>;

/// A file of `len` lines whose lines at `changed` were written again, with whole context.
fn patch(name: &str, len: usize, changed: &[usize]) -> String {
    let mut text = format!(
        "diff --git a/{name} b/{name}\n--- a/{name}\n+++ b/{name}\n@@ -1,{len} +1,{len} @@\n"
    );
    for n in 1..=len {
        if changed.contains(&n) {
            text += &format!("-old {n}\n+new {n}\n");
        } else {
            text += &format!(" same {n}\n");
        }
    }
    text
}

fn window(mut view: DiffView, split: bool, collapse: bool) -> Window {
    view.split = split;
    view.notes = true;
    let mut h = Harness::builder()
        .with_size(egui::vec2(900.0, 1400.0))
        .build_state(
            move |ctx, view: &mut DiffView| {
                set(ctx, collapse);
                egui::CentralPanel::default().show(ctx, |ui| {
                    view.show(ui);
                });
            },
            view,
        );
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    h
}

fn click(h: &mut Window, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

fn text(h: &Window) -> &str {
    &h.state().shown.as_ref().unwrap().text
}

#[test]
fn three_lines_stay_around_a_change_and_short_stretches_are_not_folded() {
    let changed = [10, 19, 29];
    let anchor = |at: usize| changed.contains(&at);
    let found = runs(40, anchor, |at| !anchor(at), |_| false);
    // Between 10 and 19 only two lines are far from both changes.
    assert_eq!(found, [0..7, 23..26, 33..40]);
    let found = runs(40, anchor, |at| !anchor(at), |at| at < 5);
    assert_eq!(found, [23..26, 33..40]);
}

#[test]
fn folds_say_what_they_hide_and_open_by_steps_or_whole_in_both_layouts() {
    for split in [false, true] {
        let view = DiffView::new(patch("one", 200, &[100]));
        let mut h = window(view, split, false);
        assert!(text(&h).contains("@@\n96 hidden lines · 1–96\n same 97\n"));
        assert!(text(&h).ends_with(" same 103\n97 hidden lines · 104–200\n"));
        click(&mut h, "Show more below, 96 hidden lines · 1–96");
        assert!(text(&h).contains("76 hidden lines · 1–76\n same 77\n"));
        click(&mut h, "Show more above, 97 hidden lines · 104–200");
        assert!(text(&h).contains(" same 123\n77 hidden lines · 124–200\n"));
        click(&mut h, "Show unchanged region, 77 hidden lines · 124–200");
        assert!(text(&h).ends_with(" same 200\n"));
        assert!(text(&h).contains("76 hidden lines · 1–76\n"));
        // An opened line takes a note under its own number, a fold takes none.
        h.get_by_label("Add note on one:77");
        assert!(h.query_by_label("Add note on one:1").is_none());
    }
}

#[test]
fn a_change_gone_to_is_in_view_past_a_fold() {
    let mut h = window(DiffView::new(patch("one", 900, &[100, 800])), false, false);
    for (at, line) in [(103, "new 100"), (804, "new 800")] {
        h.key_press(egui::Key::F7);
        h.run_steps(3);
        assert_eq!(h.state().at, Some(at), "{line}");
        assert!(text(&h).contains(line));
    }
}

#[test]
fn a_file_of_its_own_is_whole_unless_the_setting_or_its_size_folds_it() {
    let file = |len| DiffView::for_file(patch("one", len, &[100]), "one");
    let h = window(file(200), false, false);
    assert!(!text(&h).contains("hidden lines"));
    let h = window(file(200), false, true);
    assert!(text(&h).contains("96 hidden lines"));
    let h = window(file(30_000), false, false);
    assert!(text(&h).contains("29897 hidden lines"));
}

#[test]
fn opened_lines_stay_open_when_another_file_joins_the_patch() {
    let one = patch("one", 200, &[100]);
    let mut old = DiffView::new(one.clone());
    old.open_lines(4..24);
    let mut new = DiffView::new(patch("another", 50, &[9]) + &one);
    new.restore_sections(&old, false, false);
    let start = patch("another", 50, &[9]).lines().count();
    assert_eq!(new.opened.len(), 1);
    assert_eq!(new.opened[0], start + 4..start + 24);
}

#[test]
fn a_change_of_whitespace_alone_is_not_folded_away() {
    let text = patch("one", 60, &[30]).replace("-old 30\n+new 30\n", "-word\n+  word\n");
    let h = window(DiffView::new(text), false, false);
    let shown = h.state().shown.as_ref().unwrap();
    assert!(shown.text.contains("26 hidden lines · 1–26\n same 27\n"));
    assert!(shown.text.contains("   word\n same 31\n"));
}

#[test]
fn a_file_opens_with_its_lines_where_they_stay() {
    // One that fits, and one whose first change is too near its end to be at the top.
    for (len, changed) in [(20, 10), (300, 295)] {
        let mut h = window(DiffView::new(String::new()), true, true);
        let mut view = DiffView::for_file(patch("one", len, &[changed]), "one");
        view.split = true;
        view.notes = true;
        *h.state_mut() = view;
        h.run_steps(1);
        let line = format!("Add note on one:{changed}");
        let first = h.get_by_label(&line).rect();
        h.run_steps(4);
        assert_eq!(first, h.get_by_label(&line).rect(), "{len} lines");
    }
}
