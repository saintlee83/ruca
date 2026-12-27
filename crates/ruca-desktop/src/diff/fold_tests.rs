use super::*;
use egui_kittest::{Harness, kittest::Queryable};

pub(super) const A: &str = "diff --git a/one b/one\nindex 101..202 100644\n--- a/one\n+++ b/one\n@@ -1 +1,2 @@\n-original one\n+changed one\n+another one\n";
pub(super) const B: &str = "diff --git a/two b/two\nindex 303..404 100644\n--- a/two\n+++ b/two\n@@ -3,2 +3 @@\n-original two\n-another two\n+changed two\n";
pub(super) const C: &str = "diff --git a/three b/three\nold mode 100644\nnew mode 100755\n";

type Window = Harness<'static, DiffView>;

fn window(text: &str, split: bool) -> Window {
    let mut view = DiffView::new(text.to_owned());
    view.split = split;
    let mut h = Harness::builder()
        .with_size(egui::vec2(980.0, 600.0))
        .build_state(
            |ctx, view: &mut DiffView| {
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

#[track_caller]
fn visible(h: &Window, name: &str, expected: bool) {
    for line in [format!("-original {name}"), format!("+changed {name}")] {
        assert_eq!(
            h.query_by_label_contains(&line).is_some(),
            expected,
            "{line}, folded {:?}, viewed {:?}",
            h.state().folded,
            h.state().viewed
        );
    }
}

#[test]
fn a_single_section_keeps_its_header_and_display_modes_share_both_flags() {
    let mut h = window(A, true);
    assert_eq!(crate::focus::tests::nameless(&h), [""; 0]);
    click(&mut h, "Mark one as viewed");
    visible(&h, "one", false);
    h.state_mut().split = false;
    h.run_steps(3);
    visible(&h, "one", false);
    click(&mut h, "Expand one");
    h.get_by_label("Unmark one as viewed");
    visible(&h, "one", true);
    h.state_mut().split = true;
    h.run_steps(3);
    click(&mut h, "Unmark one as viewed");
    visible(&h, "one", true);
    h.get_by_label("Mark one as viewed");
    click(&mut h, "Collapse one");
    visible(&h, "one", false);
    h.get_by_label("Mark one as viewed");
}

#[test]
fn refresh_remaps_only_exact_complete_file_sections_including_status_and_mode() {
    let mut old = DiffView::new(format!("{A}{B}{C}"));
    let b = old.files[1].0;
    let c = old.files[2].0;
    old.set_viewed(0, true);
    old.set_viewed(b, true);
    old.fold(b, false);
    old.fold(c, true);
    let edited = A.replace("101..202", "101..505");
    let mut new = DiffView::new(format!("{C}{edited}{B}"));
    new.restore_sections(&old, false, false);
    assert_eq!(new.folded, [0].into());
    assert_eq!(new.viewed, [new.files[2].0].into());
    let mut mode = DiffView::new(C.replace("100755", "100644"));
    mode.restore_sections(&old, false, false);
    assert!(mode.viewed.is_empty() && mode.folded.is_empty());
    let mut partial = DiffView::new(format!("{A}{B}"));
    partial.restore_sections(&old, false, true);
    assert_eq!(partial.viewed, [0].into());
    let mut restored = DiffView::new(format!("{A}{B}{C}"));
    restored.restore_sections(&old, true, false);
    assert!(!restored.folded.contains(&c));
}

#[test]
fn one_logical_type_change_folds_both_sections_and_uses_the_complete_content() {
    let deleted = "diff --git a/link b/link\ndeleted file mode 120000\n--- a/link\n+++ /dev/null\n@@ -1 +0,0 @@\n-target\n";
    let added = "diff --git a/link b/link\nnew file mode 100644\n--- /dev/null\n+++ b/link\n@@ -0,0 +1 @@\n+content\n";
    let mut h = window(&format!("{deleted}{added}{B}"), true);
    assert_eq!(h.state().files.len(), 2);
    assert_eq!(h.state().files[0], (0, "link".to_owned(), 1, 1));
    click(&mut h, "Mark link as viewed");
    assert!(h.query_by_label_contains("-target").is_none());
    assert!(h.query_by_label_contains("+content").is_none());
    visible(&h, "two", true);
    let mut new = DiffView::new(format!(
        "{deleted}{}{B}",
        added.replace("content", "edited")
    ));
    new.restore_sections(h.state(), false, false);
    assert!(new.viewed.is_empty() && new.folded.is_empty());
}

#[test]
fn quoted_paths_and_names_with_a_literal_diff_separator_have_independent_controls() {
    let path = "quoted\"tab\tslash\\t";
    let quoted = concat!(
        "diff --git \"a/quoted\\\"tab\\tslash\\\\t\" \"b/quoted\\\"tab\\tslash\\\\t\"\n",
        "old mode 100644\nnew mode 100755\n",
    );
    let odd = "diff --git a/folder b/item b/folder b/item\nold mode 100644\nnew mode 100755\n";
    let mut h = window(&format!("{quoted}{odd}"), true);
    assert_eq!(h.state().files[0].1, path);
    assert_eq!(h.state().files[1].1, "folder b/item");
    click(&mut h, &format!("Mark {path} as viewed"));
    h.get_by_label("Mark folder b/item as viewed");
    h.get_by_label(&format!("Unmark {path} as viewed"));
}

#[test]
fn compact_display_ids_never_allow_a_different_blob_to_inherit_a_check() {
    for length in [40, 64] {
        let old = "0".repeat(length);
        let common = "f".repeat(length - 1);
        let text = |tail| A.replace("101..202", &format!("{old}..{common}{tail}"));
        let mut before = DiffView::new(text('1'));
        let mut after = DiffView::new(text('2'));
        let visible = |view: &DiffView| {
            view.projection
                .visible(
                    &view.text,
                    &view.lines,
                    &view.files,
                    &view.folded,
                    None,
                    &[],
                )
                .text
        };
        assert_eq!(visible(&before), visible(&after));
        assert!(visible(&before).contains("index 0000000..fffffff 100644\n"));
        before.set_viewed(0, true);
        after.restore_sections(&before, false, false);
        assert!(after.viewed.is_empty() && after.folded.is_empty());
    }
}

#[test]
fn only_rows_in_view_look_for_the_file_they_head() {
    let mut h = window(&A.repeat(100), false);
    header::LOOKUPS.set(0);
    h.step();
    assert!((1..60).contains(&header::LOOKUPS.get()));
}
