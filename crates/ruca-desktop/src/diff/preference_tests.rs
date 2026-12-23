use super::*;
use crate::state::Settings;
use egui_kittest::{Harness, kittest::Queryable};

const SPACE: &str = "diff --git a/demo.rs b/demo.rs\n--- a/demo.rs\n+++ b/demo.rs\n@@ -10 +20 @@\n-   한글\t\n+한글 \n";
const MIXED: &str = concat!(
    "diff --git a/demo.rs b/demo.rs\n--- a/demo.rs\n+++ b/demo.rs\n",
    "@@ -8,4 +17,4 @@\n-   title\n-same  inside\n-\tpair\n-delete\n",
    "+intro\n+title   \n+same inside\n+pair   \n"
);

type Window = Harness<'static, DiffView>;

fn window(patch: &str, split: bool, tree: bool) -> Window {
    let mut view = DiffView::new(patch.to_owned());
    view.split = split;
    view.notes = true;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1060., 770.))
        .build_state(
            |ctx, view: &mut DiffView| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if view.file_tab {
                        view.file_controls(ui);
                    }
                    view.show(ui);
                });
            },
            view,
        );
    crate::configure_style(&h.ctx);
    begin_frame(
        &h.ctx,
        &Settings {
            diff_tree_visible: tree,
            ..Settings::default()
        },
    );
    h.run_steps(4);
    h
}

fn click(h: &mut Window, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

#[test]
fn mixed_replacements_preserve_raw_targets_in_visual_order_and_internal_spaces() {
    for split in [false, true] {
        let mut h = window(MIXED, split, false);
        assert!(h.state().matches_patch(MIXED));
        let shown = h.state().shown.as_ref().unwrap();
        assert_eq!(&shown.raw[4..], &[8, 9, 5, 10, 11, 7]);
        assert_eq!(
            &shown.kinds[4..],
            &[
                Line::Added,
                Line::Context,
                Line::Removed,
                Line::Added,
                Line::Context,
                Line::Removed
            ]
        );
        assert!(
            shown
                .text
                .ends_with("+intro\n title   \n-same  inside\n+same inside\n pair   \n-delete\n")
        );
        if split {
            let pair = &h.state().sides.as_ref().unwrap().0;
            assert!(
                pair.left
                    .ends_with("\n    title\n-same  inside\n \tpair\n-delete\n")
            );
            assert!(
                pair.right
                    .ends_with("+intro\n title   \n+same inside\n pair   \n\n")
            );
        }
        for (backward, raw) in [(false, 8), (false, 5), (false, 7), (false, 8), (true, 7)] {
            h.key_press_modifiers(
                if backward {
                    egui::Modifiers::SHIFT
                } else {
                    egui::Modifiers::NONE
                },
                egui::Key::F7,
            );
            h.run_steps(2);
            assert_eq!(h.state().at, Some(raw));
        }
        let files = h.state().files.clone();
        click(&mut h, "Whitespace Off");
        assert_eq!(h.state().shown.as_ref().unwrap().text, MIXED);
        assert_eq!(h.state().files, files);
        let mut settings = Settings::default();
        finish_frame(&h.ctx, &mut settings);
        assert!(settings.diff_show_whitespace);
        click(&mut h, "Whitespace On");
        assert!(h.state().matches_patch(MIXED));
        assert_eq!(h.state().files, files);
        for line in 17..=20 {
            h.get_by_label(&format!("Add note on demo.rs:{line}"));
        }
    }
}

#[test]
fn folder_visibility_and_bulk_fold_are_window_choices_not_review_marks() {
    let patch = format!("{}{MIXED}", SPACE.replace("demo.rs", "first.rs"));
    for split in [false, true] {
        let mut h = window(&patch, split, false);
        assert!(h.query_by_label("demo.rs  +4 −4").is_none());
        click(&mut h, "Show file tree");
        click(&mut h, "Mark first.rs as viewed");
        click(&mut h, "demo.rs  +4 −4");
        let selected = h.state().at;
        assert_eq!(selected, Some(h.state().files[1].0));
        click(&mut h, "Hide file tree");
        click(&mut h, "Whitespace Off");
        click(&mut h, "Collapse All");
        assert_eq!(h.state().folded.len(), 2);
        assert_eq!(h.state().viewed, [0].into());
        assert_eq!(h.state().at, selected);
        click(&mut h, "Show file tree");
        click(&mut h, "demo.rs  +4 −4");
        assert_eq!(h.state().folded, [0].into());
        assert_eq!(h.state().viewed, [0].into());
        // A newly mounted patch inherits the window choices only.
        *h.state_mut() = DiffView::new(patch.clone());
        h.run_steps(3);
        assert_eq!(h.state().folded.len(), 2);
        assert!(h.state().viewed.is_empty());
        h.get_by_label("Hide file tree");
        click(&mut h, "Expand All");
        assert!(h.state().folded.is_empty());
        *h.state_mut() = DiffView::for_file(SPACE.to_owned(), "demo.rs");
        h.run_steps(3);
        assert!(h.query_by_label("Hide file tree").is_none());
        assert!(h.query_by_label("Collapse All").is_none());
        h.get_by_label("Whitespace On");
        click(&mut h, "Whitespace On");
        click(&mut h, "Next change");
        assert_eq!(h.state().at, Some(0));
        click(&mut h, "Whitespace Off");
        click(&mut h, "Next change");
        assert_eq!(h.state().at, Some(4));
    }
    let h = window(&patch, false, true);
    h.get_by_label("Hide file tree");
    h.get_by_label("first.rs  +1 −1");
    assert!(h.state().folded.is_empty() && h.state().viewed.is_empty());
}

#[test]
fn unmatched_blank_lines_endings_conflicts_and_truncated_hunks_are_not_hidden() {
    let project = |patch: &str| {
        let view = DiffView::new(patch.to_owned());
        view.projection
            .visible(&view.text, &view.lines, &view.files, &view.folded, None)
            .text
    };
    for patch in [
        "@@ -1 +1 @@\n- x\r\n+x\n",
        "@@ -1 +1 @@\n- x\n\\ No newline at end of file\n+x\n",
        "@@ -1 +1 @@\n- x\n+x\n\\ No newline at end of file\n",
        "@@ -1 +1,2 @@\n- x\n+x\n",
        "@@ -1 +1 @@\n- x\n+x",
        "@@ -1 +1 @@\n- a b\n+a  b\n",
        "@@ -1 +1 @@\n- �\n+�\n",
        "@@@ -1 -1 +1 @@@\n-- x\n++x\n",
        "@@ -0,0 +1 @@\n+   \n",
        "@@ -1 +0,0 @@\n-   \n",
        "@@ -bad +bad @@\n- x\n+x\n",
    ] {
        assert_eq!(project(patch), patch);
    }
    assert_eq!(
        project("@@ -1 +1 @@\n- x\r\n+x\t\r\n"),
        "@@ -1 +1 @@\n x\t\r\n"
    );
    assert_eq!(
        project(
            "@@ -1 +1 @@\n- x\n\\ No newline at end of file\n+x\n\\ No newline at end of file\n"
        ),
        "@@ -1 +1 @@\n x\n\\ No newline at end of file\n"
    );
}

#[test]
fn settings_search_persists_both_diff_preferences_and_leaves_editor_whitespace_alone()
-> std::io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, None);
    let old = h.state().settings.show_whitespace;
    for (query, label, target) in [
        ("indentation", "Show whitespace in diffs", "On"),
        ("combined diff", "Default diff file tree", "Shown"),
        ("hide unchanged", "Collapse unchanged lines", "On"),
    ] {
        h.state_mut().settings_search = query.into();
        h.run_steps(3);
        h.get_all_by_label(label)
            .min_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
            .unwrap()
            .click();
        h.run_steps(4);
        assert!(
            matches!(&h.state().settings_target,Some((title,Some(_))) if title==label),
            "missing {label}, pane {:?}, target {:?}",
            h.state().settings_pane,
            h.state().settings_target
        );
        // Another setting has an "On" too: take the one in this setting's row.
        let row = (h.get_all_by_label(label))
            .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
            .unwrap()
            .rect();
        h.get_all_by_label(target)
            .find(|node| node.rect().y_range().contains(row.center().y))
            .unwrap()
            .click();
        h.run_steps(3);
    }
    let prefs = &h.state().settings;
    assert_eq!(prefs.show_whitespace, old);
    let loaded: Settings = serde_json::from_slice(&serde_json::to_vec(prefs)?)?;
    assert!(loaded.diff_tree_visible && loaded.diff_show_whitespace);
    let legacy: Settings = serde_json::from_str("{}")?;
    assert!(!legacy.diff_tree_visible && !legacy.diff_show_whitespace);
    assert!(loaded.diff_collapse_unchanged && !legacy.diff_collapse_unchanged);
    Ok(())
}

#[test]
fn collapsing_a_folder_only_hides_its_tree_rows_and_never_a_similarly_named_sibling() {
    let text = ["src/main.rs", "src/ui/main.rs", "src.rs", "src2/main.rs"]
        .map(|path| SPACE.replace("demo.rs", path))
        .join("");
    let mut h = window(&text, true, true);
    click(&mut h, "Mark src/ui/main.rs as viewed");
    click(&mut h, "src2/main.rs  +1 −1");
    let selected = h.state().at;
    let viewed = h.state().viewed.clone();
    let folded = h.state().folded.clone();
    click(&mut h, "Collapse folder src/ui");
    click(&mut h, "Collapse folder src");
    assert!(h.query_by_label("src/main.rs  +1 −1").is_none());
    h.get_by_label("src.rs  +1 −1");
    h.get_by_label("src2/main.rs  +1 −1");
    h.get_by_label("Mark src/main.rs as viewed");
    click(&mut h, "Hide file tree");
    click(&mut h, "Show file tree");
    click(&mut h, "Expand folder src");
    h.get_by_label("Expand folder src/ui");
    assert_eq!(h.state().at, selected);
    assert_eq!(h.state().viewed, viewed);
    assert_eq!(h.state().folded, folded);
    click(&mut h, "Expand folder src/ui");
    click(&mut h, "✔ src/ui/main.rs  +1 −1");
    h.get_by_label("Collapse src/ui/main.rs");
    assert_eq!(h.state().viewed, viewed);
}

#[test]
fn the_display_retains_each_sides_exact_payload_even_in_repeated_and_shifted_blocks() {
    let examples = [
        vec!["first", "a", "b", "a", "last"],
        vec!["a", " b ", "a\t", "a", "b", "new"],
        vec!["", "   ", "끝", "한 글", "한글", "x "],
        vec!["  a "; 128],
    ];
    for old in &examples {
        for new in &examples {
            let mut text = format!("@@ -1,{} +1,{} @@\n", old.len(), new.len());
            for line in old {
                text.push_str(&format!("-{line}\n"));
            }
            for line in new {
                text.push_str(&format!("+{line}\n"));
            }
            let view = DiffView::new(text.clone());
            let shown =
                view.projection
                    .visible(&view.text, &view.lines, &view.files, &view.folded, None);
            let mut before = vec![];
            let mut after = vec![];
            let mut numbers = vec![];
            for (i, (text, kind)) in shown.text.lines().zip(&shown.kinds).enumerate() {
                if matches!(kind, Line::Context | Line::Removed) {
                    let left = shown
                        .originals
                        .get(&i)
                        .map_or(text, |old| old.trim_end_matches('\n'));
                    before.push(&left[1..]);
                }
                if matches!(kind, Line::Context | Line::Added) {
                    after.push(&text[1..]);
                    numbers.push(shown.raw[i]);
                }
            }
            assert_eq!(before, *old);
            assert_eq!(after, *new);
            assert!(numbers.windows(2).all(|pair| pair[0] < pair[1]));
            assert!(view.matches_patch(&text));
        }
    }
}
