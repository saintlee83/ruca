//! Drag the text actually painted by CommonMark, not a test-only source map.
use super::*;
use egui::{Pos2, text::CCursor};

fn preview(h: &Window, name: &str) -> Rect {
    let id = editor_view::id(h.state().workspace.as_ref().unwrap(), Path::new(name));
    let mut rect = h
        .ctx
        .read_response(crate::workbench::preview_find::body(id))
        .unwrap()
        .interact_rect;
    if let Some(find) = h
        .ctx
        .read_response(crate::workbench::preview_find::field(id))
    {
        rect.min.y = rect.min.y.max(find.rect.bottom());
    }
    rect
}

fn cursor(h: &Window, file: &str, label: &str, occurrence: usize, column: usize) -> Pos2 {
    let pane = preview(h, file);
    h.output()
        .shapes
        .iter()
        .filter_map(|shape| {
            let egui::Shape::Text(text) = &shape.shape else {
                return None;
            };
            if text.galley.text() != label {
                return None;
            }
            let pos =
                text.galley.pos_from_cursor(CCursor::new(column)).center() + text.pos.to_vec2();
            (pane.contains(pos) && shape.clip_rect.contains(pos)).then_some(pos)
        })
        .nth(occurrence)
        .unwrap_or_else(|| panic!("missing label {label:?}, occurrence {occurrence}"))
}

fn drag(h: &mut Window, start: Pos2, end: Pos2) {
    for (pos, pressed) in [(start, Some(true)), (end, None), (end, Some(false))] {
        h.input_mut().events.push(Event::PointerMoved(pos));
        if let Some(pressed) = pressed {
            h.input_mut().events.push(Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        h.run_steps(2);
    }
}

fn shortcut(h: &mut Window) {
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::A);
    h.run_steps(4);
}

fn add(h: &mut Window) {
    h.get_by_role_and_label(Role::Button, "Add note").click();
    h.run_steps(4);
}

fn saved(h: &Window) -> &[crate::diff::Note] {
    let root = h.state().workspace.as_ref().unwrap();
    h.state().review.notes.get(root).map_or(&[], Vec::as_slice)
}

#[test]
fn preview_note_uses_the_selected_occurrence_with_hidden_front_matter_and_find() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let raw = "\u{feff}---\r\ntitle: 에디터\r\n---\r\n# 에디터\r\n\r\n에디터\r\n\r\n에디터\r\nsecond **bold** [링크][r] and `code`.\r\n\r\n[r]: https://example.invalid\r\n";
    let mut h = split(
        temp.path(),
        [("plain.txt", "left"), ("file.md", raw)],
        false,
    )?;
    click_source(&mut h, "file.md");
    h.state_mut().previews.insert("file.md".into());
    h.run_steps(4);
    h.get_by_label("Front Matter").click();
    h.run_steps(3);
    command(&mut h, Key::F);
    type_text(&mut h, "에디터");
    h.run_steps(3);
    h.get_by_label("1/3");
    let first = cursor(&h, "file.md", "에디터", 2, 1);
    let last = cursor(&h, "file.md", "링크", 0, 1);
    drag(&mut h, last, first);
    shortcut(&mut h);
    h.get_by_label("file.md:8-9");
    h.get_by_label("디터 second bold 링");
    type_text(&mut h, "수정 필요");
    h.key_press(Key::Enter);
    h.run_steps(3);
    let [note] = saved(&h) else {
        panic!("expected exactly one note")
    };
    assert_eq!(
        (note.start_line, note.line, note.path.as_str()),
        (Some(8), 9, "file.md")
    );
    assert_eq!(note.selected_text.as_deref(), Some("디터 second bold 링"));
    assert!(
        note.formatted()
            .contains("file.md:8-9 \"디터 second bold 링\": 수정 필요")
    );
    h.get_by_label("1/3");
    assert!(!h.state().has_edits());
    assert_eq!(
        fs::read(h.state().workspace.as_ref().unwrap().join("file.md"))?,
        raw.as_bytes()
    );
    Ok(())
}

#[test]
fn preview_note_in_the_side_pane_uses_the_unsaved_fenced_block_and_selected_code() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let raw = "## Heading\n\n```rust\nlet a = 0;\nlet a = 1;\n```\n";
    let mut h = split(temp.path(), [("plain.txt", "left"), ("code.md", raw)], true)?;
    h.state_mut().side_previews.insert("code.md".into());
    h.run_steps(3);
    click_source(&mut h, "code.md");
    command(&mut h, Key::A);
    type_text(&mut h, &format!("new\n\n{raw}"));
    h.run_steps(3);
    let code = "let a = 0;\nlet a = 1;";
    let start = cursor(&h, "code.md", code, 0, 4);
    let end = cursor(&h, "code.md", code, 0, 16);
    drag(&mut h, start, end);
    add(&mut h);
    h.get_by_label("code.md:5-8");
    type_text(&mut h, "Why?");
    add(&mut h);
    let note = &saved(&h)[0];
    assert_eq!(note.selected_text.as_deref(), Some("a = 0;\nlet a"));
    assert_eq!(note.formatted().lines().count(), 1);
    assert!(h.state().has_edits());
    assert_eq!(
        fs::read_to_string(h.state().workspace.as_ref().unwrap().join("code.md"))?,
        raw
    );
    Ok(())
}

#[test]
fn preview_note_never_crosses_panes_or_survives_a_stale_document() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let raw = "# Same text\n\nOther block\n";
    let mut h = split(temp.path(), [("left.md", raw), ("right.md", raw)], false)?;
    for path in ["left.md", "right.md"] {
        h.state_mut().previews.insert(path.into());
    }
    h.run_steps(4);
    let select = |h: &mut Window, file: &str| {
        let start = cursor(h, file, "Same text", 0, 0);
        let end = cursor(h, file, "Same text", 0, 4);
        drag(h, start, end);
        shortcut(h);
    };
    select(&mut h, "left.md");
    h.get_by_label("left.md:1");
    type_text(&mut h, "old text");
    h.state_mut().explorer.as_mut().unwrap().documents[0]
        .text
        .insert_str(0, "## New\n");
    h.run_steps(4);
    assert!(h.query_by_label("Selected text").is_none());
    shortcut(&mut h);
    assert!(h.query_by_label("Selected text").is_none());
    assert!(saved(&h).is_empty());

    select(&mut h, "right.md");
    h.get_by_label("right.md:1");
    type_text(&mut h, "discard");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(saved(&h).is_empty());
    let first = cursor(&h, "left.md", "Other block", 0, 4);
    let last = cursor(&h, "left.md", "Same text", 0, 4);
    drag(&mut h, first, last);
    shortcut(&mut h);
    h.get_by_label("left.md:4");
    type_text(&mut h, "keep me");
    add(&mut h);
    let [note] = saved(&h) else {
        panic!("expected exactly one note")
    };
    assert_eq!(note.selected_text.as_deref(), Some("Other block"));
    assert_eq!(note.text, "keep me");
    Ok(())
}

#[test]
fn preview_note_and_the_place_of_find_stay_when_a_picture_is_written_anew() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let lines = "A long paragraph here.\n\n".repeat(84);
    let raw = format!("# Same text\n\n![a](a.gif) ![b](b.gif)\n\n{lines}The needle\n");
    let mut h = split(
        temp.path(),
        [("left.txt", "left"), ("note.md", &raw)],
        false,
    )?;
    let root = h.state().workspace.clone().unwrap();
    let mut picture = crate::image_decode::fixtures::gif();
    fs::write(root.join("a.gif"), &picture)?;
    click_source(&mut h, "note.md");
    h.state_mut().previews.insert("note.md".into());
    h.run_steps(4);
    let mut change = |h: &mut Window| -> io::Result<()> {
        picture.push(0);
        fs::write(root.join("a.gif"), &picture)?;
        // The note itself is put in place anew, too, with the same text.
        fs::write(root.join("new"), &raw)?;
        fs::rename(root.join("new"), root.join("note.md"))?;
        // A save that fails puts back the text it had prepared.
        let docs = &mut h.state_mut().explorer.as_mut().unwrap().documents;
        docs[1].text.push('\n');
        docs[1].text.pop();
        let ctx = h.ctx.clone();
        h.state_mut().read_again(&ctx);
        crate::tests::documents_read(h);
        h.run_steps(3);
        Ok(())
    };
    let start = cursor(&h, "note.md", "Same text", 0, 0);
    let end = cursor(&h, "note.md", "Same text", 0, 4);
    drag(&mut h, start, end);
    shortcut(&mut h);
    type_text(&mut h, "keep ");
    change(&mut h)?;
    type_text(&mut h, "me");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(saved(&h)[0].text, "keep me");

    // Find has shown its match, and the reader has gone elsewhere since.
    super::preview_find::text_query(&mut h, "needle");
    let id = editor_view::id(h.state().workspace.as_ref().unwrap(), Path::new("note.md"));
    let scroll = id.with("preview-scroll");
    let offset = |h: &Window| h.ctx.data(|d| d.get_temp::<egui::Vec2>(scroll)).unwrap().y;
    assert!(offset(&h) > 500.0, "{}", offset(&h));
    let at = preview(&h, "note.md").center();
    h.input_mut().events.extend([
        Event::PointerMoved(at),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 9000.0),
            modifiers: Modifiers::NONE,
        },
    ]);
    h.run_steps(30);
    assert_eq!(offset(&h), 0.0);
    change(&mut h)?;
    assert_eq!(offset(&h), 0.0);
    Ok(())
}

fn source_cursor(h: &Window, needle: &str) -> Pos2 {
    let text = texts(h)[1];
    let byte = text.find(needle).unwrap();
    let at = CCursor::new(text[..byte].chars().count());
    h.output()
        .shapes
        .iter()
        .find_map(|s| {
            let egui::Shape::Text(label) = &s.shape else {
                return None;
            };
            (label.galley.text() == text)
                .then(|| label.galley.pos_from_cursor(at).center() + label.pos.to_vec2())
        })
        .expect("source galley")
}

#[test]
fn preview_note_source_preserves_internal_blank_lines_and_excludes_column_one() -> io::Result<()> {
    for (end, last, quote) in [("abc", 3, "선택"), ("123", 4, "선택\n\nabc")] {
        let temp = tempfile::tempdir()?;
        let raw = "title\r\n중간 선택\r\n\r\nabc123\r\nlast";
        let mut h = split(
            temp.path(),
            [("other.txt", "other"), ("source.md", raw)],
            false,
        )?;
        click_source(&mut h, "source.md");
        let first = source_cursor(&h, "선택");
        let end = source_cursor(&h, end);
        drag(&mut h, end, first);
        h.get_by_label("Add note on selected text");
        if last == 3 {
            shortcut(&mut h);
        } else {
            h.get_by_label("Add note on selected text").click();
            h.run_steps(3);
        }
        h.get_by_label(&format!("source.md:2-{last}"));
        type_text(&mut h, "테스트");
        add(&mut h);
        let [note] = saved(&h) else {
            panic!("expected exactly one note")
        };
        assert_eq!(
            (note.start_line, note.line, note.selected_text.as_deref()),
            (Some(2), last, Some(quote))
        );
        assert_eq!(note.text, "테스트");
        assert!(!h.state().has_edits());
        let root = h.state().workspace.as_ref().unwrap();
        assert_eq!(fs::read(root.join("source.md"))?, raw.as_bytes());
        let snapshot = h.state().snapshot(&h.ctx);
        assert_eq!(snapshot.review_notes[root.to_str().unwrap()], saved(&h));
        let json = serde_json::to_string(note).unwrap();
        assert_eq!(
            &serde_json::from_str::<crate::diff::Note>(&json).unwrap(),
            note
        );
    }
    Ok(())
}

#[test]
fn preview_note_source_context_menu_never_keeps_a_draft_for_new_text() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = split(
        temp.path(),
        [
            ("other.txt", "other"),
            ("source.md", "first\nsecond\nthird"),
        ],
        false,
    )?;
    click_source(&mut h, "source.md");
    let first = source_cursor(&h, "second");
    let end = source_cursor(&h, "third");
    drag(&mut h, first, end);
    let pos = first + vec2(5., 0.);
    for pressed in [true, false] {
        h.input_mut().events.extend([
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Secondary,
                modifiers: Modifiers::NONE,
            },
        ]);
        h.run_steps(3);
    }
    h.get_by_label("Add review note").click();
    h.run_steps(4);
    h.get_by_label("source.md:2");
    type_text(&mut h, "old draft");
    h.state_mut().explorer.as_mut().unwrap().documents[1]
        .text
        .insert_str(0, "new line\n");
    h.run_steps(3);
    assert!(h.query_by_label("Selected text").is_none());
    assert!(saved(&h).is_empty());
    Ok(())
}

#[test]
fn source_context_menu_edits_the_selection_it_was_opened_on() -> io::Result<()> {
    use crate::text_menu::tests::{asked_to_paste, choose, right_click};
    let temp = tempfile::tempdir()?;
    let mut h = split(
        temp.path(),
        [
            ("other.txt", "other"),
            ("source.md", "first\nsecond\nthird"),
        ],
        false,
    )?;
    let text = |h: &Window| {
        h.state().explorer.as_ref().unwrap().documents[1]
            .text
            .clone()
    };
    click_source(&mut h, "source.md");
    let first = source_cursor(&h, "second");
    let end = source_cursor(&h, "third");
    drag(&mut h, first, end);
    right_click(&mut h, first + vec2(5., 0.));
    // One menu holds both the editor's own entries and the clipboard's.
    h.get_by_label("Add to chat");
    assert_eq!(h.get_all_by_label_contains("Select All").count(), 1);
    choose(&mut h, "Cut");
    h.run_steps(2);
    assert_eq!(text(&h), "first\nthird");
    let at = source_cursor(&h, "third");
    right_click(&mut h, at);
    choose(&mut h, "Paste");
    assert!(asked_to_paste(&h));
    h.input_mut().events.push(Event::Paste("second\n".into()));
    h.run_steps(3);
    assert_eq!(text(&h), "first\nsecond\nthird");
    // Formatting is offered for Markdown, with a selection in the editor's own menu.
    let first = source_cursor(&h, "second");
    let end = source_cursor(&h, "third");
    drag(&mut h, first, end);
    right_click(&mut h, first + vec2(5., 0.));
    choose(&mut h, "Format");
    h.run_steps(3);
    choose(&mut h, "Heading 2");
    h.run_steps(3);
    assert_eq!(text(&h), "first\n## second\nthird");
    assert!(h.state().explorer.as_ref().unwrap().documents[1].dirty());
    command(&mut h, Key::Z);
    h.run_steps(3);
    assert_eq!(text(&h), "first\nsecond\nthird");
    // Without a selection it is the line, as with the keys.
    click_source(&mut h, "source.md");
    let at = source_cursor(&h, "third");
    right_click(&mut h, at + vec2(5., 0.));
    choose(&mut h, "Copy");
    assert_eq!(super::find_keys::copied(&h).as_deref(), Some("third\n"));
    let at = source_cursor(&h, "second");
    right_click(&mut h, at + vec2(5., 0.));
    choose(&mut h, "Cut");
    h.run_steps(2);
    assert_eq!(text(&h), "first\nthird");
    click_source(&mut h, "other.txt");
    let at = source(&h, "other.txt").interact_rect.left_top() + vec2(75., 15.);
    right_click(&mut h, at);
    h.get_by_label_contains("Select All");
    assert!(h.query_by_label_contains("Format").is_none());
    Ok(())
}

#[test]
fn preview_note_offscreen_duplicates_links_images_and_callouts_keep_original_lines()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let raw = format!(
        "> [!TIP]\n> Same\n\n![asset](\nasset.png)\n\n{}# Anchor\n\n|item|name|\n|---|---|\n|[Same][r]|same|\n\n[r]: https://example.invalid\n\nSame\n",
        "Same\n\n".repeat(72)
    );
    let mut h = split(
        temp.path(),
        [("other.txt", "left"), ("large.md", &raw)],
        false,
    )?;
    let path = h.state().workspace.clone().unwrap();
    fs::write(path.join("asset.png"), [1])?;
    click_source(&mut h, "large.md");
    h.state_mut().previews.insert("large.md".into());
    h.run_steps(3);
    command(&mut h, Key::F);
    type_text(&mut h, "Anchor");
    h.run_steps(5);
    h.get_by_label("1/1");
    let start = cursor(&h, "large.md", "Anchor", 0, 0);
    let end = cursor(&h, "large.md", "Anchor", 0, 4);
    drag(&mut h, start, end);
    shortcut(&mut h);
    h.get_by_label("large.md:151");
    type_text(&mut h, "first");
    add(&mut h);
    let start = cursor(&h, "large.md", "same", 0, 1);
    let end = cursor(&h, "large.md", "same", 0, 4);
    drag(&mut h, start, end);
    shortcut(&mut h);
    let quote_location = h.get_by_label("large.md:153-155");
    assert!(quote_location.rect().is_positive());
    type_text(&mut h, "second");
    add(&mut h);
    let notes = saved(&h);
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0].selected_text.as_deref(), Some("Anch"));
    assert_eq!(notes[1].selected_text.as_deref(), Some("ame"));
    Ok(())
}

#[test]
fn preview_note_on_a_link_to_a_note_keeps_its_line() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let raw = "# First\n\nSee [[key|the other]] one.\n\n[[key|Its text]]\n";
    let mut h = split(
        temp.path(),
        [("other.txt", "other"), ("key.md", raw)],
        false,
    )?;
    click_source(&mut h, "key.md");
    h.state_mut().previews.insert("key.md".into());
    h.run_steps(3);
    for (label, chars, location, quote) in [
        (" one.", 4, "key.md:3", "one"),
        ("Its text", 3, "key.md:5", "Its"),
    ] {
        let at = cursor(&h, "key.md", label, 0, 0);
        let to = cursor(&h, "key.md", label, 0, chars);
        drag(&mut h, at, to);
        shortcut(&mut h);
        h.get_by_label(location);
        type_text(&mut h, "yes");
        add(&mut h);
        let notes = saved(&h);
        assert_eq!(notes.last().unwrap().selected_text.as_deref(), Some(quote));
    }
    Ok(())
}

#[test]
fn preview_note_shortcut_uses_the_keyboard_selection_and_never_quotes_front_matter()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let raw = "---\ntitle: secret\n---\n\n# Heading\n\n```\n한글 text\n```";
    let mut h = split(
        temp.path(),
        [("other.txt", "other"), ("key.md", raw)],
        false,
    )?;
    click_source(&mut h, "key.md");
    h.state_mut().previews.insert("key.md".into());
    h.run_steps(3);
    let from = cursor(&h, "key.md", "title: secret", 0, 7);
    let to = cursor(&h, "key.md", "title: secret", 0, 13);
    drag(&mut h, from, to);
    shortcut(&mut h);
    assert!(h.query_by_label("Selected text").is_none());
    assert!(saved(&h).is_empty());
    for (label, location, quote) in [
        ("Heading", "key.md:5", "He"),
        ("한글 text", "key.md:7-9", "한글"),
    ] {
        let at = cursor(&h, "key.md", label, 0, 0);
        drag(&mut h, at, at);
        for _ in 0..2 {
            h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowRight);
            h.run_steps(2);
        }
        shortcut(&mut h);
        h.get_by_label(location);
        h.get_by_label(quote);
        type_text(&mut h, "yes");
        add(&mut h);
        assert_eq!(
            saved(&h).last().unwrap().selected_text.as_deref(),
            Some(quote)
        );
    }
    Ok(())
}

#[test]
fn preview_note_reuses_hover_measurement_and_keeps_a_wrapped_selection_on_one_source_line()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let text = format!("begin {} end", "길게 이어지는 words ".repeat(24));
    let mut h = split(
        temp.path(),
        [("left.txt", "left"), ("wrap.md", &text)],
        false,
    )?;
    click_source(&mut h, "wrap.md");
    h.state_mut().previews.insert("wrap.md".into());
    h.run_steps(3);
    let start = cursor(&h, "wrap.md", &text, 0, 6);
    let end = cursor(&h, "wrap.md", &text, 0, text.chars().count() - 4);
    assert!(end.y > start.y);
    h.input_mut().events.push(Event::PointerMoved(start));
    h.run_steps(3);
    add(&mut h);
    h.get_by_label("wrap.md:1");
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(saved(&h).is_empty());
    drag(&mut h, start, end);
    add(&mut h);
    h.get_by_label("wrap.md:1");
    type_text(&mut h, "하나의 줄");
    add(&mut h);
    let [note] = saved(&h) else {
        panic!("expected one wrapped quote")
    };
    assert_eq!(
        (note.start_line, note.line, note.selected_text.as_deref()),
        (None, 1, Some(text[6..text.len() - 4].trim()))
    );
    Ok(())
}
