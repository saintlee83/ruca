use super::{
    brackets::{jump, select},
    *,
};

const CODE: &str = "top\nfn a() {\n    if b {\n        한글();\n    }\n    end();\n}\nlast\n";

fn open(root: &Path, code: &str) -> io::Result<Window> {
    let mut h = split(root, [("left.txt", "idle"), ("code.rs", code)], false)?;
    click_source(&mut h, "code.rs");
    Ok(h)
}

fn toggle(h: &mut Window, label: &str) {
    h.get_by_role_and_label(Role::Button, label).click();
    h.run_steps(4);
}

fn is_folded(h: &Window, line: usize) -> bool {
    h.query_by_role_and_label(Role::Button, &format!("Unfold line {line}"))
        .is_some()
}

fn caret(h: &Window) -> std::ops::Range<usize> {
    egui::TextEdit::load_state(&h.ctx, source(h, "code.rs").id)
        .unwrap()
        .cursor
        .char_range()
        .unwrap()
        .as_sorted_char_range()
}

/// The character offset of `part` in the open file.
fn at(h: &Window, part: &str) -> usize {
    let text = texts(h)[1];
    text[..text.find(part).unwrap()].chars().count()
}

/// The line numbers painted in this frame.
fn numbers(h: &Window) -> Vec<String> {
    let left = source(h, "code.rs").rect.left();
    h.output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if (left..left + 40.).contains(&text.pos.x) => {
                Some(text.galley.text().to_owned())
            }
            _ => None,
        })
        .filter(|text| text.parse::<usize>().is_ok())
        .collect()
}

#[test]
fn a_chevron_and_the_marker_fold_without_touching_text_undo_or_line_numbers() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), CODE)?;
    let all = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];
    assert_eq!(numbers(&h), all);
    select(&mut h, "code.rs", 0, 0);
    type_text(&mut h, "x");
    toggle(&mut h, "Fold line 2");
    assert_eq!(texts(&h)[1], format!("x{CODE}"));
    assert_eq!(caret(&h), 1..1);
    // The fold is no step of its own in the undo history.
    command(&mut h, Key::Z);
    assert_eq!(texts(&h)[1], CODE);
    assert!(!h.state().has_edits() && is_folded(&h, 2));
    toggle(&mut h, "Unfold line 2");

    // An inner fold is kept while the outer one hides it. The caret leaves the block.
    let inside = at(&h, "end");
    select(&mut h, "code.rs", inside, inside);
    toggle(&mut h, "Fold line 3");
    assert_eq!(numbers(&h), ["1", "2", "3", "5", "6", "7", "8", "9"]);
    assert_eq!(caret(&h), inside..inside);
    toggle(&mut h, "Fold line 2");
    assert_eq!(numbers(&h), ["1", "2", "7", "8", "9"]);
    let end = at(&h, "{") + 1;
    assert_eq!(caret(&h), end..end);
    assert!(source(&h, "code.rs").has_focus());
    toggle(&mut h, "Show lines hidden by line 2");
    assert_eq!(numbers(&h), ["1", "2", "3", "5", "6", "7", "8", "9"]);
    toggle(&mut h, "Unfold line 3");
    assert_eq!(numbers(&h), all);

    // Copying across a fold takes the hidden lines along.
    toggle(&mut h, "Fold line 2");
    command(&mut h, Key::A);
    h.input_mut().events.push(Event::Copy);
    h.step();
    assert!(
        h.output()
            .platform_output
            .commands
            .contains(&egui::OutputCommand::CopyText(CODE.into()))
    );
    assert!(is_folded(&h, 2));
    assert_eq!(texts(&h)[1], CODE);
    assert!(!h.state().has_edits());
    Ok(())
}

#[test]
fn arrow_keys_pass_over_a_fold_and_selecting_past_it_takes_it_whole() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), CODE)?;
    toggle(&mut h, "Fold line 2");
    let (head, end) = (at(&h, "fn a"), at(&h, "{") + 1);
    let close = at(&h, "}\nlast");
    for (key, from, to) in [
        (Key::ArrowDown, head, close),
        (Key::ArrowUp, close, head),
        (Key::ArrowRight, end, close),
        (Key::ArrowLeft, close, end),
    ] {
        select(&mut h, "code.rs", from, from);
        h.key_press(key);
        h.run_steps(3);
        assert_eq!(caret(&h), to..to, "{key:?}");
        assert!(is_folded(&h, 2), "{key:?}");
    }
    select(&mut h, "code.rs", head, head);
    h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowDown);
    h.run_steps(3);
    assert_eq!(caret(&h), head..close);
    assert!(is_folded(&h, 2));
    Ok(())
}

#[test]
fn a_fold_at_the_end_of_the_file_keeps_select_all_whole() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let code = "a:\n  b\n  c";
    let mut h = open(dir.path(), code)?;
    toggle(&mut h, "Fold line 1");
    // A click under the last line stays on what is shown.
    let pos = source(&h, "code.rs").interact_rect.center();
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerMoved(pos));
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(2);
    }
    assert_eq!(caret(&h), 2..2);
    assert!(is_folded(&h, 1));
    command(&mut h, Key::A);
    assert_eq!(caret(&h), 0..code.len());
    assert!(is_folded(&h, 1));
    Ok(())
}

#[test]
fn a_hidden_search_hit_line_or_bracket_unfolds_what_hides_it() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), CODE)?;
    let fold = |h: &mut Window| {
        toggle(h, "Fold line 3");
        toggle(h, "Fold line 2");
    };
    fold(&mut h);
    select(&mut h, "code.rs", 0, 0);
    command(&mut h, Key::F);
    type_text(&mut h, "한글");
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert!(!is_folded(&h, 2) && !is_folded(&h, 3));
    let hit = at(&h, "한글");
    assert_eq!(caret(&h), hit..hit + 2);
    h.key_press(Key::Escape);
    h.run_steps(3);

    // A line in the outer block alone leaves the inner one folded.
    fold(&mut h);
    h.state_mut().reveal_line = Some(("code.rs".into(), 6));
    h.run_steps(4);
    assert!(!is_folded(&h, 2) && is_folded(&h, 3));
    let line = at(&h, "    end");
    assert_eq!(caret(&h), line..line);
    // The kept line of a fold is no reason to open it.
    h.state_mut().reveal_line = Some(("code.rs".into(), 3));
    h.run_steps(4);
    assert!(is_folded(&h, 3));
    Ok(())
}

#[test]
fn a_bracket_jump_into_a_fold_opens_it_and_scrolls_there() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let code = format!("call(\n{}    end)\nlast(\n", "    value,\n".repeat(140));
    let mut h = open(dir.path(), &code)?;
    toggle(&mut h, "Fold line 1");
    select(&mut h, "code.rs", 4, 4);
    jump(&mut h);
    h.run_steps(24);
    assert!(!is_folded(&h, 1));
    let close = at(&h, ")");
    assert_eq!(caret(&h), close..close);
    assert!(numbers(&h).contains(&"142".to_owned()));
    Ok(())
}

#[test]
fn edits_move_a_fold_with_its_block_and_open_the_one_they_reach() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), CODE)?;
    toggle(&mut h, "Fold line 2");
    select(&mut h, "code.rs", 0, 0);
    h.input_mut().events.push(Event::Paste("one\ntwo\n".into()));
    h.run_steps(3);
    assert!(is_folded(&h, 4));
    assert_eq!(numbers(&h), ["1", "2", "3", "4", "9", "10", "11"]);
    command(&mut h, Key::Z);
    assert!(is_folded(&h, 2));
    assert_eq!(texts(&h)[1], CODE);

    // Typing on the kept line leaves the fold, but its newline is hidden text.
    let end = at(&h, "{") + 1;
    select(&mut h, "code.rs", end, end);
    type_text(&mut h, " ");
    assert!(is_folded(&h, 2));
    h.key_press(Key::Delete);
    h.run_steps(3);
    assert_eq!(texts(&h)[1], CODE.replacen("{\n", "{ ", 1));
    assert!(!is_folded(&h, 2));

    // The line after it can join the block. The fold did not hide that one.
    let mut h = open(&dir.path().join("joined"), "a:\n  b\nc\n")?;
    toggle(&mut h, "Fold line 1");
    select(&mut h, "code.rs", 7, 7);
    assert!(is_folded(&h, 1));
    type_text(&mut h, " ");
    assert!(!is_folded(&h, 1));

    for (key, part, offset) in [(Key::Enter, "{", 1), (Key::Backspace, "}\nlast", 0)] {
        let mut h = open(&dir.path().join(key.name()), CODE)?;
        toggle(&mut h, "Fold line 2");
        let place = at(&h, part) + offset;
        select(&mut h, "code.rs", place, place);
        h.key_press(key);
        h.run_steps(3);
        assert_ne!(texts(&h)[1], CODE);
        assert!(!is_folded(&h, 2), "{key:?}");
    }
    Ok(())
}

#[test]
fn undo_of_a_hidden_edit_opens_the_fold() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), CODE)?;
    let inside = at(&h, "end");
    select(&mut h, "code.rs", inside, inside);
    type_text(&mut h, "the_");
    toggle(&mut h, "Fold line 2");
    assert!(is_folded(&h, 2));
    command(&mut h, Key::Z);
    h.run_steps(3);
    assert_eq!(texts(&h)[1], CODE);
    assert!(!is_folded(&h, 2));
    Ok(())
}
