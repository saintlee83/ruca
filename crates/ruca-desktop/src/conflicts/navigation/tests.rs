use super::*;
use crate::conflicts::tests::{repository, settled, wait, window};
use egui_kittest::{Harness, kittest::Queryable};
use std::{fs, io, path::Path};

fn example(count: usize) -> String {
    (0..count).map(|i| format!(
        "공백 🪴\r\n<<<<<<< branch-{i}\r\nours\r\n||||||| base\r\nancestor\r\n=======\r\ntheirs\r\n>>>>>>> other\r\n"
    )).collect()
}

#[test]
fn no_marker_single_marker_and_invalidated_choices_wrap_like_the_editor() {
    for backwards in [false, true] {
        assert_eq!(next(Some(0), 0, backwards), None);
        assert_eq!(next(None, 1, backwards), Some(0));
        assert_eq!(next(Some(0), 1, backwards), Some(0));
    }
    for unknown in [None, Some(3), Some(8)] {
        assert_eq!(next(unknown, 3, true), Some(2));
        assert_eq!(next(unknown, 3, false), Some(0));
    }
    assert_eq!(next(Some(2), 3, false), Some(0));
    assert_eq!(next(Some(0), 3, true), Some(2));
    let text = "<<<<<<< HEAD\nmine\n======= also mine\n=======\ntheirs\n>>>>>>> end\n";
    assert_eq!(split(text, WIDTH).found[0].side(false), 1..3);
    assert!(
        split("<<<<<<< left\nours\n>>>>>>> right\n", WIDTH)
            .found
            .is_empty()
    );
    assert!(
        split("<<<<<<< broken\n=======\nno end", WIDTH)
            .found
            .is_empty()
    );
    assert_eq!(
        split(&format!("<<<<<<< broken\n{text}"), WIDTH).found.len(),
        1
    );
}

#[test]
fn source_reveals_only_the_marker_even_after_unicode_and_repeated_single_hits() {
    let mut h = Harness::builder().build_state(
        |ctx, state: &mut (String, Vec<String>)| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if let Some(range) = editor_navigation(ui, egui::Id::new("source"), &state.0) {
                    state.1.push(state.0[range].to_owned());
                }
            });
        },
        (example(3), vec![]),
    );
    for (button, index) in [
        ("Previous conflict", 2),
        ("Next conflict", 0),
        ("Next conflict", 1),
    ] {
        h.get_by_label(button).click();
        h.run_steps(3);
        assert_eq!(
            h.state().1.last().unwrap(),
            &format!("<<<<<<< branch-{index}")
        );
    }
    h.state_mut().0 = example(1);
    h.run_steps(2);
    for _ in 0..2 {
        h.get_by_label("Next conflict").click();
        h.run_steps(3);
    }
    assert_eq!(h.state().1.len(), 5);
    h.state_mut().0 = String::new();
    h.run_steps(2);
    assert!(h.query_by_label("Previous conflict").is_none());
}

#[test]
fn review_reveals_distant_conflicts_in_both_directions_and_keeps_a_separate_place_per_file()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let original = example(12);
    let second = example(2);
    let repo = repository(
        root.path(),
        &[
            ("first", b"123", Some(original.as_bytes())),
            ("second", b"123", Some(second.as_bytes())),
        ],
    );
    let mut h = window(root.path(), &repo);
    wait(&mut h, "1 / 12");
    for (button, number) in [
        ("Previous conflict", 12),
        ("Next conflict", 1),
        ("Next conflict", 2),
    ] {
        h.get_by_label(button).click();
        h.run_steps(12);
        h.get_by_label(&format!("{number} / 12"));
        let rect = h.get_by_label(&format!("Conflict {number} of 12")).rect();
        assert!(
            rect.top() > 150. && rect.bottom() < 780.,
            "conflict {number}: {rect:?}"
        );
    }
    h.get_by_label("second  ·  Both modified").click();
    h.run_steps(1);
    wait(&mut h, "1 / 2");
    h.get_by_label("Previous conflict").click();
    h.run_steps(4);
    h.get_by_label("2 / 2");
    h.get_by_label("first  ·  Both modified").click();
    wait(&mut h, "2 / 12");
    assert_eq!(fs::read_to_string(repo.join("first"))?, original);
    fs::write(repo.join("first"), "<<<<<<< incomplete\n")?;
    h.state_mut().review.invalidate();
    wait(&mut h, "cannot be sure where");
    assert!(h.query_by_label("Next conflict").is_none());
    assert!(h.query_by_label("Mark resolved").is_none());
    Ok(())
}

#[test]
fn editor_selects_the_full_marker_line_without_inserting_text_or_staging() -> io::Result<()> {
    use crate::{Desktop, Store, Tab, tabs::Tabs};
    let root = tempfile::tempdir()?;
    let path = root.path().join("Project");
    fs::create_dir(&path)?;
    let file = Path::new("demo.txt");
    let original = example(3);
    fs::write(path.join(file), &original)?;
    let store = Store::new(root.path().join("state"));
    store.add(&path)?;
    let mut app = Desktop::new(store)?;
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    let workspace = app.workspace.clone().unwrap();
    let tabs = Tabs::new(vec![Tab::File(file.to_owned())], 0);
    let source = tabs.editor_id(&workspace, file).with("source");
    app.explorer.as_mut().unwrap().preview(file.to_owned())?;
    app.benches.insert(workspace.clone(), tabs);
    assert!(app.conflict_reviews.is_empty());
    let mut h = Harness::builder()
        .with_size(egui::vec2(1024., 640.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    h.get_by_label("Previous conflict").click();
    h.run_steps(4);
    let state = egui::TextEdit::load_state(&h.ctx, source).unwrap();
    let cursor = state.cursor.char_range().unwrap().as_sorted_char_range();
    let doc = &h.state().explorer.as_ref().unwrap().documents[0];
    let selection: String = doc
        .text
        .chars()
        .skip(cursor.start)
        .take(cursor.len())
        .collect();
    assert_eq!(selection, "<<<<<<< branch-2");
    assert!(h.ctx.memory(|m| m.has_focus(source)));
    assert!(!doc.dirty());
    assert_eq!(fs::read_to_string(path.join(file))?, original);
    Ok(())
}

#[test]
fn a_wide_block_keeps_shorter_marker_lines_as_content_on_both_sides() {
    let left = "ours\n<<<<<<< literal\n||||||| literal\n=======\n>>>>>>> literal\n";
    let right = "theirs\n<<<<<<< literal\n=======\n>>>>>>> literal\n";
    let text = format!(
        "<<<<<<<<< ours\n{left}||||||||| base\nancestor\n=========\n{right}>>>>>>>>> theirs\n"
    );
    let blocks = split(&text, WIDTH).found;
    assert_eq!(blocks.len(), 1);
    let taken = |take| settled(&text, &blocks[0], take);
    use crate::conflicts::Take::{Both, Current, Incoming};
    assert_eq!([Current, Incoming].map(taken), [left, right]);
    assert_eq!(taken(Both), format!("{left}{right}"));
}
