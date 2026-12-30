//! What is marked in the text without being asked for.
use super::{
    brackets::select,
    typing::{compose, open, set},
    *,
};
use egui::{Color32, Pos2, Shape, epaint::StrokeKind};
use std::{sync::Arc, time::Duration};

fn palette(h: &Window) -> theme::Palette {
    theme::palette(&h.ctx)
}

/// The shapes under the text of the file in front, as far as they are in view.
fn painted(h: &Window) -> Vec<(Rect, Shape)> {
    let shapes = h.output().shapes.iter();
    let groups = shapes.filter_map(|shape| match &shape.shape {
        Shape::Vec(items) => Some((shape.clip_rect, items)),
        _ => None,
    });
    groups
        .flat_map(|(clip, items)| items.iter().map(move |item| (clip, item.clone())))
        .collect()
}

/// The outlines of that color.
pub(super) fn boxes(h: &Window, color: Color32) -> Vec<Rect> {
    let boxes = painted(h)
        .into_iter()
        .filter_map(|(clip, shape)| match shape {
            Shape::Rect(shape) if shape.stroke.color == color => {
                assert_eq!(shape.stroke_kind, StrokeKind::Inside);
                // A little of what is beside the view is painted, too.
                assert!(clip.expand(60.).intersects(shape.rect));
                Some(shape.rect)
            }
            _ => None,
        });
    boxes.collect()
}

/// The characters each mark of that color is on, from the first one, with the text there.
fn marked(h: &Window, name: &str, color: Color32) -> Vec<(usize, String)> {
    let id = editor_view::id(h.state().workspace.as_ref().unwrap(), Path::new(name));
    let laid = text_layout::Kept::load(&h.ctx, id).layout.unwrap();
    let shapes = h.output().shapes.iter();
    let mut text = shapes.filter_map(|shape| match &shape.shape {
        Shape::Text(text) if Arc::ptr_eq(&text.galley.job, &laid.galley.job) => Some(text.pos),
        _ => None,
    });
    let text = text.next_back().expect("the text is painted");
    let boxes = boxes(h, color).into_iter().map(|at| {
        let from = at.left_center() - text;
        let [from, to] =
            [from, from + vec2(at.width(), 0.)].map(|at| laid.galley.cursor_from_pos(at).index);
        let text = laid.text().chars().skip(from).take(to - from).collect();
        (from, text)
    });
    boxes.collect()
}

fn elsewhere(h: &Window, name: &str) -> Vec<(usize, String)> {
    marked(h, name, palette(h).wash(0.35))
}

/// The two edges of the lit line.
pub(super) fn band(h: &Window) -> Vec<[Pos2; 2]> {
    let edge = palette(h).wash(0.12);
    let lines = painted(h).into_iter().filter_map(|(_, shape)| match shape {
        Shape::LineSegment { points, stroke } if stroke.color == edge => Some(points),
        _ => None,
    });
    lines.collect()
}

/// Waits for a worker to have read the file, and for the frames after it.
fn until(h: &mut Window, mut done: impl FnMut(&Window) -> bool) {
    for _ in 0..500 {
        h.run_steps(2);
        if done(h) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("this did not come");
}

#[test]
fn the_line_with_the_cursor_and_the_other_places_of_a_word_are_marked() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let code = "값 = 값들 + 값;\n\nword(words, Word, word)\n";
    let mut h = open(dir.path(), "code.rs", code)?;
    let at = |part: &str| code[..code.find(part).unwrap()].chars().count();
    let row = |h: &Window| {
        let id = source(h, "code.rs").id;
        let edges = band(h);
        assert_eq!(edges.len(), 2, "{edges:?}");
        let field = egui::TextEdit::load_state(&h.ctx, id).unwrap();
        assert!(field.cursor.char_range().is_some());
        (edges[1][0].y - edges[0][0].y, edges[0][0].y)
    };

    // The word at the cursor, as a word and with its capitals.
    select(&mut h, "code.rs", 0, 0);
    let whole = |at: usize, word: &str| (at, word.to_owned());
    assert_eq!(elsewhere(&h, "code.rs"), [whole(0, "값"), whole(9, "값")]);
    let (height, first) = row(&h);
    let word = at("word(");
    // Also where the cursor touches its end.
    select(&mut h, "code.rs", word + 4, word + 4);
    let last = word + "word(words, Word, ".len();
    assert_eq!(
        elsewhere(&h, "code.rs"),
        [whole(word, "word"), whole(last, "word")]
    );
    let (same, third) = row(&h);
    assert!((same - height).abs() < 1. && third > first + 1.5 * height);
    // Between signs there is no word, and the empty line is lit all the same.
    select(&mut h, "code.rs", word - 1, word - 1);
    assert_eq!(elsewhere(&h, "code.rs"), []);
    row(&h);

    // A selection is looked for in other words, too, and its line is not lit.
    select(&mut h, "code.rs", word, word + 4);
    let found = [
        whole(word + 5, "word"),
        whole(word + 12, "Word"),
        whole(last, "word"),
    ];
    assert_eq!(elsewhere(&h, "code.rs"), found);
    assert_eq!(band(&h).len(), 0);
    for range in [[1, 2], [0, word + 4]] {
        select(&mut h, "code.rs", range[0], range[1]);
        assert_eq!(elsewhere(&h, "code.rs"), [], "{range:?}");
    }

    // The match of a search is marked by the search.
    select(&mut h, "code.rs", word, word + 4);
    command(&mut h, Key::F);
    h.run_steps(3);
    h.key_press(Key::Enter);
    h.run_steps(3);
    h.get_by_label_contains("of 4");
    assert_eq!(elsewhere(&h, "code.rs"), []);
    h.key_press(Key::Escape);
    h.run_steps(3);

    // What is composed is no selection, and has no other place yet.
    set(&mut h, "code.rs", "값 |");
    compose(&mut h, "값");
    row(&h);
    assert_eq!(elsewhere(&h, "code.rs"), []);
    assert_eq!(texts(&h)[1], "값 값");
    // Without the keyboard only the line is.
    let commit = Event::Ime(egui::ImeEvent::Commit("값".into()));
    h.input_mut().events.push(commit);
    h.run_steps(3);
    assert_eq!(elsewhere(&h, "code.rs").len(), 2);
    click_source(&mut h, "left.txt");
    let left = source(&h, "left.txt").rect;
    let words = boxes(&h, palette(&h).wash(0.35));
    assert!(words.iter().all(|word| left.contains(word.center())));
    assert_eq!(band(&h).len(), 4);
    Ok(())
}

#[test]
fn of_a_word_that_is_everywhere_only_what_is_in_view_is_marked() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "one.txt", "")?;
    for wrapped in [true, false] {
        h.state_mut().settings.word_wrap = wrapped;
        set(&mut h, "one.txt", &format!("|{}", "word ".repeat(50_000)));
        select(&mut h, "one.txt", 120_002, 120_002);
        h.run_steps(5);
        let found = elsewhere(&h, "one.txt");
        assert!((10..5_000).contains(&found.len()), "{}", found.len());
        // A word that goes on in the next row is marked in both.
        for (at, text) in &found {
            assert!("word word".contains(text.as_str()) && at % 5 < 4, "{text}");
        }
        assert_eq!(band(&h).len(), 2);
    }
    // A fold hides the marks with the text.
    let code = "word {\n    word\n    word\n}\nword\n";
    let mut h = open(&dir.path().join("fold"), "code.rs", code)?;
    select(&mut h, "code.rs", 0, 0);
    assert_eq!(elsewhere(&h, "code.rs").len(), 4);
    h.get_by_role_and_label(Role::Button, "Fold line 1").click();
    h.run_steps(4);
    assert_eq!(elsewhere(&h, "code.rs").len(), 2);
    Ok(())
}

#[test]
fn characters_that_mislead_are_marked_and_named_under_the_pointer() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let code =
        "let 값 = \"한글 👩🏽\u{200D}💻\"; // 漢字、かな\nlet a\u{200B}b = p\u{430}y\u{A0}+ 1;\n";
    let mut h = open(dir.path(), "code.rs", code)?;
    let warning = palette(&h).status_warning;
    let boxes = |h: &Window| boxes(h, warning);
    let marks = boxes(&h);
    assert_eq!(marks.len(), 3, "{marks:?}");
    // One that has no width of its own is still seen.
    assert!(marks.iter().all(|mark| mark.width() >= 4.9), "{marks:?}");
    for (mark, name) in marks.iter().zip([
        "U+200B zero-width space: it cannot be seen",
        "U+0430 Cyrillic letter: it looks like a (U+0061)",
        "U+00A0 no-break space: it is not an ordinary space",
    ]) {
        h.input_mut()
            .events
            .push(Event::PointerMoved(mark.center()));
        h.run_steps(8);
        h.get_by_label(name);
    }
    // The pointer still puts the caret there.
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos: marks[2].center(),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(2);
    }
    let field = egui::TextEdit::load_state(&h.ctx, source(&h, "code.rs").id).unwrap();
    let caret = field.cursor.char_range().unwrap().primary.index;
    let at = code[..code.find('\u{A0}').unwrap()].chars().count();
    assert!((at..=at + 1).contains(&caret));
    assert_eq!(texts(&h)[1], code);
    assert!(!h.state().has_edits());

    // A note is prose: there only what hides is marked, as in Orca.
    let mut h = open(&dir.path().join("note"), "note.md", code)?;
    assert_eq!(boxes(&h).len(), 2);
    // A run of them is one mark that does not name them all.
    set(
        &mut h,
        "note.md",
        &format!("a{}|", "\u{200B}".repeat(30_000)),
    );
    let marks = boxes(&h);
    assert_eq!(marks.len(), 1);
    h.input_mut()
        .events
        .push(Event::PointerMoved(marks[0].center()));
    h.run_steps(8);
    h.get_by_label_contains("more");
    Ok(())
}

/// How many wavy lines have this color.
fn waves(h: &Window, color: Color32) -> usize {
    let is = |shape: &Shape| matches!(shape, Shape::Path(path) if path.stroke.color == egui::epaint::ColorMode::Solid(color));
    painted(h).iter().filter(|(_, shape)| is(shape)).count()
}

#[test]
fn the_problems_of_a_json_file_are_marked_and_lead_to_their_places() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "data.json", "{\n  \"값\": 1,\n}\n")?;
    let red = palette(&h).destructive;
    until(&mut h, |h| h.query_by_label("JSON problems (1)").is_some());
    assert_eq!(waves(&h, red), 1);
    h.get_by_label("JSON problems (1)").click();
    h.run_steps(4);
    h.get_by_label("2:9  Trailing comma.").click();
    h.run_steps(4);
    assert!(h.query_by_label("2:9  Trailing comma.").is_none());
    assert!(source(&h, "data.json").has_focus());
    let caret = |h: &Window| {
        let field = egui::TextEdit::load_state(&h.ctx, source(h, "data.json").id).unwrap();
        field.cursor.char_range().unwrap().as_sorted_char_range()
    };
    assert_eq!(caret(&h), 10..10);
    // An edit before it moves the mark at once, and one that repairs it takes the mark away.
    let id = editor_view::id(
        h.state().workspace.as_ref().unwrap(),
        Path::new("data.json"),
    );
    let found = |h: &Window| text_layout::Kept::load(&h.ctx, id).problems.found;
    let at = "{\n  \"값\": 1".len();
    assert_eq!(found(&h)[0].at, at..at + 1);
    select(&mut h, "data.json", 0, 0);
    h.input_mut().events.push(Event::Text(" ".into()));
    h.step();
    assert_eq!(found(&h)[0].at, at + 1..at + 2);
    select(&mut h, "data.json", 12, 12);
    h.key_press(Key::Backspace);
    h.run_steps(1);
    assert_eq!(found(&h).len(), 0);
    // Nothing comes back once it was read again.
    for _ in 0..20 {
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(h.query_by_label_contains("JSON problems").is_none());
    assert_eq!(texts(&h)[1], " {\n  \"값\": 1\n}\n");
    type_text(&mut h, ",");
    until(&mut h, |h| h.query_by_label("JSON problems (1)").is_some());

    // This one may have comments, and a trailing comma is only warned of.
    let text = "{ // one\n  \"a\": 1, \"a\": 2,\n}\n";
    let mut h = open(&dir.path().join("two"), "tsconfig.json", text)?;
    until(&mut h, |h| h.query_by_label("JSON problems (2)").is_some());
    let warning = palette(&h).status_warning;
    assert_eq!([waves(&h, red), waves(&h, warning)], [0, 2]);
    h.get_by_label("JSON problems (2)").click();
    h.run_steps(4);
    h.get_by_label("2:11  Warning: Duplicate object key.");
    h.get_by_label("2:17  Warning: Trailing comma.");
    // The lines are counted once, and not in each frame.
    let id = editor_view::id(
        h.state().workspace.as_ref().unwrap(),
        Path::new("tsconfig.json"),
    );
    let places = |h: &Window| {
        let kept = text_layout::Kept::load(&h.ctx, id);
        kept.problems.places.expect("the list is open")
    };
    let counted = places(&h);
    h.run_steps(3);
    assert!(Arc::ptr_eq(&counted, &places(&h)));
    // No other file is read as JSON.
    let mut h = open(&dir.path().join("three"), "code.rs", "{,}")?;
    h.run_steps(8);
    assert_eq!(waves(&h, red), 0);
    Ok(())
}

#[test]
fn the_json_schema_button_names_what_is_read_and_rereads_on_request() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("project");
    fs::create_dir_all(&root)?;
    fs::write(
        root.join("schema.json"),
        r#"{"properties":{"port":{"type":"integer"}}}"#,
    )?;
    let text = r#"{"$schema":"./schema.json","port":"wrong"}"#;
    let mut h = open(dir.path(), "config.json", text)?;
    until(&mut h, |h| h.query_by_label("JSON problems (1)").is_some());
    h.get_by_label("JSON problems (1)").click();
    h.run_steps(4);
    h.get_by_label_contains("Local schema");
    h.get_by_label_contains("integer");
    fs::write(root.join("schema.json"), "{}")?;
    h.get_by_label("Check again").click();
    until(&mut h, |h| h.query_by_label("JSON schema").is_some());
    h.get_by_label("JSON schema").click();
    h.run_steps(4);
    h.get_by_label("No schema errors.");

    let mut h = open(&dir.path().join("other"), "package.json", "{}")?;
    until(&mut h, |h| h.query_by_label("JSON schema").is_some());
    h.get_by_label("JSON schema").click();
    h.run_steps(4);
    h.get_by_label("https://www.schemastore.org/package.json");
    h.get_by_label("Download and check");
    Ok(())
}
