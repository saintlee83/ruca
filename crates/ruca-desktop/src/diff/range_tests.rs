use super::*;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, pos2};
use egui_kittest::{Harness, kittest::Queryable};

const PATCH: &str = concat!(
    "diff --git a/demo.rs b/demo.rs\n--- a/demo.rs\n+++ b/demo.rs\n",
    "@@ -10,6 +20,5 @@\n unchanged twenty\n-old first\n-old second\n-old third\n-old fourth\n",
    "+new first\n+new second\n+new third\n unchanged twenty four\n",
    "@@ -60 +90 @@\n-old ninety\n+new ninety\n",
);
const OTHER: &str = "diff --git a/next b/next\n--- a/next\n+++ b/next\n@@ -1 +1 @@\n-old\n+new\n";

struct Fixture {
    view: DiffView,
    saved: Vec<Note>,
}

type Window = Harness<'static, Fixture>;

fn window(text: &str, split: bool) -> Window {
    let mut view = DiffView::new(text.into());
    view.split = split;
    view.notes = true;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1080., 740.))
        .build_state(
            |ctx, state: &mut Fixture| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(note) = state.view.show_active(ui, true) {
                        state.saved.push(note);
                    }
                });
            },
            Fixture {
                view,
                saved: vec![],
            },
        );
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    h
}

fn line(h: &Window, number: u32) -> Pos2 {
    h.get_by_label(&format!("Add note on demo.rs:{number}"))
        .rect()
        .center()
}

fn pointer(h: &mut Window, pos: Pos2, pressed: bool, button: PointerButton) {
    h.input_mut().events.extend([
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        },
    ]);
    h.run_steps(2);
}

fn drag(h: &mut Window, from: Pos2, to: Pos2) {
    pointer(h, from, true, PointerButton::Primary);
    h.input_mut().events.push(Event::PointerMoved(to));
    h.run_steps(1);
    pointer(h, to, false, PointerButton::Primary);
    h.run_steps(2);
}

fn text(h: &mut Window, body: &str) {
    h.input_mut().events.push(Event::Text(body.into()));
    h.run_steps(2);
}

#[test]
fn both_layouts_use_inclusive_modified_lines_in_either_drag_direction() {
    for split in [false, true] {
        for (from, to) in [(21, 24), (24, 21)] {
            let mut h = window(PATCH, split);
            let (start, end) = (line(&h, from), line(&h, to));
            if split {
                assert!(start.x > h.ctx.screen_rect().center().x);
            }
            drag(&mut h, start, end);
            h.get_by_label("demo.rs:21-24");
            text(&mut h, "범위 메모");
            h.get_by_label("Add note").click();
            h.run_steps(3);
            let note = &h.state().saved[0];
            assert_eq!(note.path, "demo.rs");
            assert_eq!((note.start_line, note.line), (Some(21), 24));
            assert_eq!(note.text, "범위 메모");
        }
    }
}

#[test]
fn the_shortcut_uses_the_text_selection_and_excludes_an_end_at_column_one() {
    for split in [false, true] {
        for reverse in [false, true] {
            let mut h = window(PATCH, split);
            let x = h.get_by_label_contains("+new first").rect().left();
            let first = pos2(x + 17., line(&h, 20).y);
            let last = pos2(x, line(&h, 24).y);
            let (from, to) = if reverse {
                (last, first)
            } else {
                (first, last)
            };
            drag(&mut h, from, to);
            assert!(h.query_by_label("Add note").is_none());
            h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::A);
            h.run_steps(3);
            h.get_by_label("demo.rs:20-23");
            text(&mut h, "before");
            h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
            h.run_steps(2);
            text(&mut h, "after");
            h.key_press(Key::Enter);
            h.run_steps(3);
            assert_eq!(h.state().saved[0].text, "before\nafter");
        }
    }
}

#[test]
fn right_click_on_selected_text_keeps_the_range_and_escape_drops_it() {
    for split in [false, true] {
        let mut h = window(PATCH, split);
        let a = line(&h, 21) + egui::vec2(52., 0.);
        let b = line(&h, 23) + egui::vec2(52., 0.);
        drag(&mut h, a, b);
        let mid = line(&h, 22) + egui::vec2(52., 0.);
        pointer(&mut h, mid, true, PointerButton::Secondary);
        pointer(&mut h, mid, false, PointerButton::Secondary);
        h.get_by_label("demo.rs:21-23");
        text(&mut h, "discard");
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert!(h.state().saved.is_empty());
        pointer(&mut h, mid, true, PointerButton::Secondary);
        pointer(&mut h, mid, false, PointerButton::Secondary);
        h.get_by_label("demo.rs:22");
        text(&mut h, "keep");
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().saved[0].start_line, None);
        assert_eq!(h.state().saved[0].text, "keep");
    }
}

#[test]
fn drag_clamps_to_the_anchor_hunk_even_when_crossing_another_file() {
    for split in [false, true] {
        let mut h = window(&format!("{PATCH}{OTHER}"), split);
        let a = line(&h, 21);
        let b = h.get_by_label("Add note on next:1").rect().center();
        drag(&mut h, a, b);
        h.get_by_label("demo.rs:21-24");
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        let (a, b) = (line(&h, 90), line(&h, 21));
        drag(&mut h, a, b);
        h.get_by_label("demo.rs:90");
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        pointer(&mut h, b, true, PointerButton::Primary);
        h.key_press(Key::Escape);
        h.run_steps(2);
        pointer(&mut h, a, false, PointerButton::Primary);
        assert!(h.query_by_label("Add note").is_none());
    }
}

#[test]
fn legacy_notes_stay_single_or_whole_file_and_ranges_round_trip() {
    let note: Note = serde_json::from_str(r#"{"path":"file","line":9,"text":"old"}"#).unwrap();
    assert_eq!(note.location(), "file:9");
    assert!(note.start_line.is_none() && !note.sent);
    assert!(
        serde_json::to_value(&note)
            .unwrap()
            .get("start_line")
            .is_none()
    );
    let mut note = Note {
        selected_text: None,
        start_line: Some(4),
        ..note
    };
    assert_eq!(note.location(), "file:4-9");
    assert_eq!(
        serde_json::from_slice::<Note>(&serde_json::to_vec(&note).unwrap()).unwrap(),
        note
    );
    note.line = 0;
    assert_eq!(note.location(), "file (whole file)");
    note.line = 2;
    assert_eq!(note.location(), "file:2");
}

#[test]
fn composition_cannot_submit_a_note_and_the_old_column_and_padding_have_no_target() {
    let mut h = window(PATCH, true);
    let a = line(&h, 21);
    let b = line(&h, 23);
    let left = pos2(a.x - 490.0, a.y);
    drag(&mut h, left, pos2(left.x, b.y));
    assert!(h.query_by_label("Add note").is_none());
    let blank = pos2(a.x + 40.0, (b.y + line(&h, 24).y) / 2.0);
    pointer(&mut h, blank, true, PointerButton::Secondary);
    pointer(&mut h, blank, false, PointerButton::Secondary);
    assert!(h.query_by_label("Add note").is_none());
    drag(&mut h, a, b);
    h.input_mut().events.extend([
        Event::Ime(egui::ImeEvent::Enabled),
        Event::Ime(egui::ImeEvent::Preedit("ㅎ".into())),
    ]);
    h.run_steps(2);
    h.key_press(Key::Escape);
    h.run_steps(2);
    h.get_by_label("Add note");
    h.input_mut()
        .events
        .push(Event::Ime(egui::ImeEvent::Commit("한글".into())));
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(h.state().saved.is_empty());
    h.get_by_label("Add note");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().saved[0].text, "한글");
}

#[test]
fn wrapping_and_an_earlier_fold_do_not_change_the_original_line_numbers() {
    let long = PATCH.replace("new second", &"가".repeat(130));
    let mut h = window(&format!("{OTHER}{long}"), false);
    super::set_wrap(&h.ctx, true);
    h.run_steps(2);
    h.get_by_label("Collapse next").click();
    h.run_steps(3);
    let (a, b) = (line(&h, 23), line(&h, 21));
    drag(&mut h, a, b);
    h.get_by_label("demo.rs:21-23");
    text(&mut h, "wrapped");
    h.get_by_label("Add note").click();
    h.run_steps(3);
    assert_eq!(
        (h.state().saved[0].start_line, h.state().saved[0].line),
        (Some(21), 23)
    );
}

#[test]
fn gutter_edge_scrolling_can_extend_beyond_the_initial_viewport() {
    let mut source =
        "diff --git a/demo.rs b/demo.rs\n--- /dev/null\n+++ b/demo.rs\n@@ -0,0 +1,160 @@\n"
            .to_string();
    for i in 1..=160 {
        source.push_str(&format!("+line {i}\n"));
    }
    for split in [false, true] {
        let mut h = window(&source, split);
        let first = line(&h, 3);
        assert!(h.query_by_label("Add note on demo.rs:75").is_none());
        let to = pos2(first.x, h.ctx.screen_rect().bottom() + 35.0);
        pointer(&mut h, first, true, PointerButton::Primary);
        h.input_mut().events.push(Event::PointerMoved(to));
        h.run_steps(24);
        pointer(&mut h, to, false, PointerButton::Primary);
        h.run_steps(3);
        text(&mut h, "long");
        h.get_by_label("Add note").click();
        h.run_steps(3);
        let note = &h.state().saved[0];
        assert_eq!(note.start_line, Some(3));
        assert!(
            note.line >= 75,
            "reached only {} in split {split}",
            note.line
        );
    }
}

#[test]
fn releasing_secondary_in_another_row_cannot_place_a_note_on_the_wrong_target() {
    let mut h = window(PATCH, true);
    let from = line(&h, 20) + egui::vec2(50., 0.);
    let to = line(&h, 24) + egui::vec2(50., 0.);
    pointer(&mut h, from, true, PointerButton::Secondary);
    pointer(&mut h, to, false, PointerButton::Secondary);
    assert!(h.query_by_label("Add note").is_none());
}

#[test]
fn whitespace_projection_keeps_modified_note_ranges_across_mixed_replacements() {
    let patch = concat!(
        "diff --git a/demo.rs b/demo.rs\n--- a/demo.rs\n+++ b/demo.rs\n",
        "@@ -8,4 +17,4 @@\n-   title\n-same  inside\n-\tpair\n-delete\n",
        "+intro\n+title   \n+same inside\n+pair   \n"
    );
    for split in [false, true] {
        let mut h = window(patch, split);
        for enabled in [false, true, false] {
            if enabled != super::show_whitespace(&h.ctx) {
                h.get_by_label(if enabled {
                    "Whitespace Off"
                } else {
                    "Whitespace On"
                })
                .click();
                h.run_steps(3);
            }
            let (a, b) = (line(&h, 18), line(&h, 20));
            drag(&mut h, a, b);
            h.get_by_label("demo.rs:18-20");
            text(&mut h, "한글 note");
            h.get_by_label("Add note").click();
            h.run_steps(3);
            let note = h.state().saved.last().unwrap();
            assert_eq!(note.path, "demo.rs");
            assert_eq!((note.start_line, note.line), (Some(18), 20));
            assert!(h.state().view.matches_patch(patch));
        }
    }
}

#[test]
fn text_selected_before_a_refresh_does_not_become_other_text_after_it() {
    for split in [false, true] {
        let mut h = window(PATCH, split);
        let from = line(&h, 21) + egui::vec2(52., 0.);
        let to = line(&h, 23) + egui::vec2(52., 0.);
        drag(&mut h, from, to);
        let selected =
            |h: &Window| egui::text_selection::LabelSelectionState::load(&h.ctx).has_selection();
        assert!(selected(&h));
        let mut next = DiffView::new(format!("{OTHER}{PATCH}"));
        next.split = split;
        next.notes = true;
        next.restore_sections(&h.state().view, false, false);
        h.state_mut().view = next;
        h.run_steps(2);
        assert!(!selected(&h));
    }
}

#[test]
fn a_note_being_written_moves_with_its_unchanged_file_and_no_other() {
    for split in [false, true] {
        let mut h = window(PATCH, split);
        let (from, to) = (line(&h, 21), line(&h, 23));
        drag(&mut h, from, to);
        text(&mut h, "half");
        let mut next = |patch: String| {
            let mut next = DiffView::new(patch);
            next.split = split;
            next.notes = true;
            next.restore_sections(&h.state().view, false, false);
            h.state_mut().view = next;
            h.run_steps(3);
            h.query_by_label("demo.rs:21-23").is_some()
        };
        assert!(next(format!("{OTHER}{PATCH}")));
        text(&mut h, " done");
        h.key_press(Key::Enter);
        h.run_steps(3);
        let note = &h.state().saved[0];
        assert_eq!((note.start_line, note.line), (Some(21), 23));
        assert_eq!(
            (note.path.as_str(), note.text.as_str()),
            ("demo.rs", "half done")
        );
        // Its own file changed, so the lines it was for may be gone.
        let mut h = window(PATCH, split);
        let (from, to) = (line(&h, 21), line(&h, 23));
        drag(&mut h, from, to);
        let mut next = DiffView::new(PATCH.replace("new second", "newer"));
        next.restore_sections(&h.state().view, false, false);
        h.state_mut().view = next;
        h.run_steps(3);
        assert!(h.query_by_label("Add note").is_none());
    }
}

#[test]
fn a_note_with_text_stays_through_clicks_folds_and_tab_changes_until_it_is_cancelled() {
    for split in [false, true] {
        let mut h = window(PATCH, split);
        let (from, to) = (line(&h, 21), line(&h, 23));
        drag(&mut h, from, to);
        text(&mut h, "half");
        let outside = pos2(700., 700.);
        pointer(&mut h, outside, true, PointerButton::Primary);
        pointer(&mut h, outside, false, PointerButton::Primary);
        h.get_by_label("demo.rs:21-23");
        // Escape for something else is not for the note.
        h.key_press(Key::Escape);
        h.run_steps(2);
        h.get_by_label("demo.rs:21-23");
        h.state_mut().view.fold(0, true);
        h.run_steps(2);
        h.state_mut().view.fold(0, false);
        h.run_steps(2);
        // Another tab is shown for a while.
        let shown = std::mem::replace(&mut h.state_mut().view, DiffView::new(String::new()));
        h.run_steps(3);
        assert!(h.query_by_label("Add note").is_none());
        h.state_mut().view = shown;
        h.run_steps(3);
        text(&mut h, " done");
        h.get_by_label("Add note").click();
        h.run_steps(3);
        assert!(h.query_by_label("Add note").is_none());
        let note = &h.state().saved[0];
        assert_eq!((note.start_line, note.line), (Some(21), 23));
        assert_eq!(note.text, "half done");

        let (from, to) = (line(&h, 21), line(&h, 23));
        drag(&mut h, from, to);
        pointer(&mut h, outside, true, PointerButton::Primary);
        pointer(&mut h, outside, false, PointerButton::Primary);
        assert!(h.query_by_label("Add note").is_none());
        drag(&mut h, from, to);
        text(&mut h, "no");
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        assert!(h.query_by_label("Add note").is_none());
        assert_eq!(h.state().saved.len(), 1);
    }
}

#[test]
fn a_note_with_text_follows_its_lines_when_the_file_changes() {
    let moved = PATCH
        .replace("+20,5", "+20,6")
        .replace("+new first", "+inserted\n+new first");
    let gone = PATCH.replace("new second", "newer");
    let none = String::new();
    for (patches, lines) in [
        (vec![&moved], (Some(22), 24)),
        (vec![&gone], (Some(21), 23)),
        // Another view without the file in between.
        (vec![&none, &moved], (Some(22), 24)),
    ] {
        let mut h = window(PATCH, false);
        let (from, to) = (line(&h, 21), line(&h, 23));
        drag(&mut h, from, to);
        text(&mut h, "mind this");
        for patch in patches {
            let mut next = DiffView::new(patch.clone());
            next.notes = true;
            next.restore_sections(&h.state().view, false, false);
            h.state_mut().view = next;
            h.run_steps(3);
        }
        h.key_press(Key::Enter);
        h.run_steps(3);
        let note = &h.state().saved[0];
        assert_eq!((note.start_line, note.line), lines);
        assert_eq!(note.text, "mind this");
    }
}

#[test]
fn a_file_with_conflicts_has_its_own_section_and_takes_notes() {
    let conflict = "diff --cc both.rs\nindex 1,2..0\n--- a/both.rs\n+++ b/both.rs\n@@@ -1,2 -1,2 +1,4 @@@\n  kept\n++<<<<<<< HEAD\n +ours\n+ theirs\n";
    let mut h = window(&format!("{PATCH}{conflict}{OTHER}"), false);
    let names: Vec<_> = (h.state().view.files.iter())
        .map(|(_, name, added, _)| (name.as_str(), *added))
        .collect();
    assert_eq!(names, [("demo.rs", 4), ("both.rs", 3), ("next", 1)]);
    let at = h.get_by_label("Add note on both.rs:3").rect().center();
    drag(&mut h, at, at);
    text(&mut h, "take ours");
    h.key_press(Key::Enter);
    h.run_steps(3);
    let note = &h.state().saved[0];
    assert_eq!((note.path.as_str(), note.line), ("both.rs", 3));
}

#[test]
fn a_deleted_line_after_a_file_with_conflicts_takes_a_note() {
    let conflict = "diff --cc both.rs\nindex 1,2..0\n--- a/both.rs\n+++ b/both.rs\n@@@ -1,2 -1,2 +1,4 @@@\n  kept\n++<<<<<<< HEAD\n +ours\n+ theirs\n* Unmerged path gone.rs\n";
    let after = "diff --git a/next b/next\n--- a/next\n+++ b/next\n@@ -7,2 +7 @@\n kept\n-old\n";
    let mut h = window(&format!("{conflict}{after}"), false);
    let row = h.get_by_label("Add note on next:7").rect();
    let below = pos2(row.right() + 40., row.center().y + row.height());
    pointer(&mut h, below, true, PointerButton::Secondary);
    pointer(&mut h, below, false, PointerButton::Secondary);
    text(&mut h, "keep this");
    h.key_press(Key::Enter);
    h.run_steps(3);
    let note = &h.state().saved[0];
    assert_eq!((note.path.as_str(), note.line), ("next", 8));
}

#[test]
fn another_text_size_lays_the_diff_out_again_at_the_same_line() {
    let mut source =
        "diff --git a/demo.rs b/demo.rs\n--- /dev/null\n+++ b/demo.rs\n@@ -0,0 +1,300 @@\n"
            .to_string();
    for i in 1..=300 {
        source.push_str(&format!("+line {i}\n"));
    }
    let shown = |h: &Window| {
        let numbers = (1..=300).filter(|n| {
            let label = format!("Add note on demo.rs:{n}");
            h.query_by_label(&label).is_some()
        });
        numbers.collect::<Vec<u32>>()
    };
    let mut settings = crate::state::Settings::default();
    for split in [false, true] {
        let mut h = window(&source, split);
        let over = line(&h, 9);
        h.input_mut().events.extend([
            Event::PointerMoved(over),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., -2000.),
                modifiers: Modifiers::NONE,
            },
        ]);
        h.run_steps(16);
        let before = shown(&h);
        assert!(before[0] > 50, "{before:?}");
        for (size, height) in [(24., 1.), (24., 1.8), (13., 1.)] {
            settings.editor_font_size = size;
            settings.editor_line_height = height;
            crate::editor_text::share(&h.ctx, &settings);
            h.run_steps(4);
            let now = shown(&h);
            assert!(now[0].abs_diff(before[0]) <= 1, "{now:?} from {before:?}");
            assert_eq!(now.len() < before.len() - 9, size > 13.);
            let step = line(&h, now[4]).y - line(&h, now[3]).y;
            let font = crate::editor_text::diff_font(&h.ctx);
            let row = h.ctx.fonts(|fonts| fonts.row_height(&font)) * height;
            assert!((step - row).abs() < 0.6, "{step} is not {row}");
        }
    }
}

#[test]
fn another_text_size_keeps_the_line_at_the_top_of_wrapped_lines() {
    let mut source = String::from("diff --git a/demo.rs b/demo.rs\n@@ -0,0 +1,300 @@\n");
    for i in 1..=300 {
        // Many of them take more rows the larger the text is.
        source.push_str(&format!("+line {i}{}\n", " more".repeat(i % 4 * 25)));
    }
    let mut h = window(&source, false);
    crate::diff::set_wrap(&h.ctx, true);
    h.run_steps(3);
    let top = |h: &Window| {
        let (_, offset) = h.state().view.place.unwrap();
        h.state().view.line_at(offset - 8.0).unwrap().0
    };
    let over = line(&h, 9);
    h.input_mut().events.extend([
        Event::PointerMoved(over),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., -4000.),
            modifiers: Modifiers::NONE,
        },
    ]);
    h.run_steps(16);
    let before = top(&h);
    assert!(before > 100, "{before}");
    for (size, height) in [(24., 1.), (32., 2.), (8., 1.), (13., 1.)] {
        let settings = crate::state::Settings {
            editor_font_size: size,
            editor_line_height: height,
            ..Default::default()
        };
        crate::editor_text::share(&h.ctx, &settings);
        h.run_steps(4);
        assert_eq!(top(&h), before, "{size} {height}");
    }
}
