use super::*;
use egui_kittest::Harness;
use std::time::{Duration, Instant};

const HEAD: &str = "diff --git a/demo.rs b/demo.rs\n--- a/demo.rs\n+++ b/demo.rs\n";

type Window = Harness<'static, DiffView>;

fn searched(h: &mut Window) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while h.state().marks.is_none() {
        assert!(Instant::now() < deadline);
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}

fn window(patch: &str, split: bool) -> Window {
    let mut view = DiffView::new(patch.to_owned());
    view.split = split;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1000., 600.))
        .build_state(
            |ctx, view: &mut DiffView| {
                egui::CentralPanel::default().show(ctx, |ui| view.show(ui));
            },
            view,
        );
    crate::configure_style(&h.ctx);
    searched(&mut h);
    h
}

/// The text with a mark behind it, as each column shown was laid out.
fn marked(view: &DiffView) -> Vec<Vec<String>> {
    let galleys = match &view.sides {
        Some((_, left, right)) => vec![left, right],
        None => vec![&view.galley],
    };
    let words = |laid: &Option<Laid>| {
        let job = &laid.as_ref().unwrap().3.job;
        let marked = job.sections.iter();
        let marked = marked.filter(|s| s.format.background != Color32::TRANSPARENT);
        marked
            .map(|s| job.text[s.byte_range.clone()].to_owned())
            .collect()
    };
    galleys.into_iter().map(words).collect()
}

#[test]
fn both_layouts_mark_the_changed_words_of_the_right_lines_past_a_folded_file() {
    let other = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x one\n+x two\n";
    let patch = format!(
        "{other}{HEAD}@@ -1,4 +1,4 @@\n same\n-let old = 1;\n-gone line\n+let new = 1;\n+other text\n+added\n end\n"
    );
    for split in [false, true] {
        let mut h = window(&patch, split);
        let columns = |all: &[&'static str], old: &[&'static str], new: &[&'static str]| match split
        {
            true => vec![old.to_vec(), new.to_vec()],
            false => vec![all.to_vec()],
        };
        let all = columns(
            &["one", "two", "old", "new"],
            &["one", "old"],
            &["two", "new"],
        );
        assert_eq!(marked(h.state()), all);
        h.state_mut().fold(0, true);
        h.run_steps(2);
        assert_eq!(
            marked(h.state()),
            columns(&["old", "new"], &["old"], &["new"])
        );
    }
}

#[test]
fn hidden_whitespace_is_not_marked_until_it_is_shown() {
    let patch = format!("{HEAD}@@ -1 +1 @@\n-  let old = 1;\n+\tlet new = 1;  \n");
    let mut h = window(&patch, false);
    assert_eq!(marked(h.state()), [["old", "new"]]);
    // The setting is put back into the context by the app; here the test does it.
    h.ctx
        .data_mut(|data| data.insert_temp(egui::Id::new("git-diff-whitespace"), true));
    h.run_steps(1);
    searched(&mut h);
    assert_eq!(marked(h.state()), [["  ", "old", "\t", "new", "  "]]);
}

#[test]
fn conflicts_and_patches_past_the_limits_have_no_marks() {
    let marks = |patch: &str| {
        let lines = classify(patch);
        Projection::new(patch, &lines, true).marks(patch, &lines)
    };
    assert!(marks("@@@ -1,1 -1,1 +1,1 @@@\n--one two\n++one 2\n").is_empty());
    let pair = "-one two\n+one three\n";
    let many = |count: usize| {
        // Pairs parted by a context line, each found by itself.
        let lines = format!("{pair} same\n").repeat(count);
        let size = count * 2;
        format!("@@ -1,{size} +1,{size} @@\n{lines}")
    };
    assert_eq!(marks(&many(100)).len(), 200);
    assert!(marks(&many(20_000)).is_empty());
    let long = "word ".repeat(100);
    assert!(marks(&format!("@@ -1 +1 @@\n-{long}a\n+{long}b\n")).is_empty());
}
