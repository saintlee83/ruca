//! The colours of fenced code and the list of its languages, in what TextEdit drew.
use super::*;
use crate::workbench::text_layout::colors::STARTED;
use egui::{Color32, ImeEvent};
use egui_extras::syntax_highlighting::SyntectSettings;
use std::time::{Duration, Instant};

/// The colours of the parts of `line` as the message box shows them.
fn inks(h: &Harness<'_, Draft>, line: &str) -> Vec<Color32> {
    let text = &h.state().text;
    let at = text.find(line).expect("expected composer text");
    let shapes = h.output().shapes.iter();
    let mut galleys = shapes.filter_map(|shape| match &shape.shape {
        egui::Shape::Text(t) if t.galley.text() == text => Some(t.galley.job.clone()),
        _ => None,
    });
    let job = galleys.next().expect("composer galley");
    let mut inks: Vec<Color32> = vec![];
    for section in &job.sections {
        let range = &section.byte_range;
        if range.start < at + line.len() && range.end > at {
            inks.push(section.format.color);
        }
    }
    inks.dedup();
    inks
}

#[track_caller]
fn coloured(h: &mut Harness<'_, Draft>, line: &str) {
    let until = Instant::now() + Duration::from_secs(90);
    while inks(h, line).len() < 2 {
        assert!(Instant::now() < until, "no colours in {line}");
        std::thread::sleep(Duration::from_millis(5));
        h.step();
    }
    // Until nothing is read any more.
    std::thread::sleep(Duration::from_millis(30));
    h.run_steps(5);
}

fn place(h: &Harness<'_, Draft>, before: &str) {
    let at = h.state().text.find(before).unwrap();
    let at = CCursor::new(h.state().text[..at].chars().count());
    let mut state = egui::TextEdit::load_state(&h.ctx, field_id()).unwrap();
    state.cursor.set_char_range(Some(CCursorRange::one(at)));
    state.store(&h.ctx, field_id());
}

#[test]
fn code_has_the_colours_of_its_language_and_is_only_read_again_where_it_changed() {
    let text = "말 then\n```rust\nlet a = \"한글\"; // one\n```\n> ```python title\n> def b(): return 1\n> ```\n```\nplain let c = 1;\n```\n~~~js\nlet open = 1;";
    let mut h = editor(text);
    coloured(&mut h, "let a = \"한글\"; // one");
    coloured(&mut h, "def b(): return 1");
    assert_eq!(h.state().text, text);
    // Without a language, or before it is closed, code is plain.
    for plain in ["plain let c = 1;", "let open = 1;"] {
        assert_eq!(inks(&h, plain).len(), 1, "{plain}");
    }

    let started = || STARTED.get();
    let read = started();
    assert!(read >= 2);
    h.run_steps(10);
    // Words beside the code, and before all of it.
    place(&h, " then");
    h.input_mut().events.push(Event::Text("a".into()));
    h.run_steps(3);
    h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
    h.run_steps(3);
    h.input_mut().events.push(Event::Text("b".into()));
    h.run_steps(3);
    assert!(h.state().text.starts_with("말a\nb then\n```rust"));
    h.input_mut().events.extend([
        Event::Ime(ImeEvent::Enabled),
        Event::Ime(ImeEvent::Preedit("한".into())),
    ]);
    h.run_steps(3);
    assert!(inks(&h, "let a = \"한글\"; // one").len() > 1);
    h.input_mut()
        .events
        .push(Event::Ime(ImeEvent::Commit("한".into())));
    h.run_steps(4);
    assert_eq!(started(), read, "nothing changed in any code");
    assert!(inks(&h, "let a = \"한글\"; // one").len() > 1);

    // A character in one block reads that one alone, and no colour is gone meanwhile.
    let python = inks(&h, "def b(): return 1");
    place(&h, "; // one");
    h.input_mut().events.push(Event::Text("2".into()));
    h.step();
    assert!(inks(&h, "let a = \"한글\"2; // one").len() > 1);
    coloured(&mut h, "let a = \"한글\"2; // one");
    assert_eq!(started(), read + 1);
    assert_eq!(inks(&h, "def b(): return 1"), python);
    // One of the same language that is put before it takes none of its colours away.
    let new = "fn new() -> u8 { 1 }";
    let before = format!("```rust\n{new}\n```\n");
    h.state_mut().text.insert_str(0, &before);
    h.step();
    coloured(&mut h, new);
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(20));
        h.step();
    }
    assert_eq!(started(), read + 2);
}

#[test]
fn every_language_of_the_list_that_the_highlighter_has_is_found_by_its_name() {
    // The highlighter does not know the others.
    let plain = [
        "",
        "graphql",
        "kotlin",
        "mermaid",
        "powershell",
        "scss",
        "swift",
    ];
    let names = super::super::code::LANGUAGES.map(|(_, name)| name);
    let more = [
        "c++",
        "JavaScript",
        "tsx",
        "console",
        "zsh",
        "haskell",
        "perl",
    ];
    let known = SyntectSettings::default().ps;
    for name in names.into_iter().chain(more) {
        let language = crate::markdown::language(name);
        let found = known
            .find_syntax_by_name(language)
            .or_else(|| known.find_syntax_by_extension(language));
        assert_eq!(found.is_none(), plain.contains(&name), "{name}");
    }
}

#[test]
fn the_language_is_chosen_with_the_pointer_and_with_the_keys_and_one_undo_takes_it_back() {
    let before = "a\n```rs title=x\nlet a;\n```\n\n~~~\nb\n~~~";
    let mut h = editor(before);
    h.get_by_label("Code block language: Rust");
    h.get_by_label("Code block language: Plain text").click();
    h.run_steps(4);
    h.get_by_label("Go").click();
    h.run_steps(4);
    let go = "a\n```rs title=x\nlet a;\n```\n\n~~~go\nb\n~~~";
    assert_eq!(h.state().text, go);
    h.get_by_label("Code block language: Go");
    // The keyboard is in the text again.
    assert!(h.ctx.memory(|m| m.has_focus(field_id())));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(3);
    assert_eq!(h.state().text, before);

    place(&h, " a;");
    h.key_press_modifiers(Modifiers::ALT, Key::ArrowDown);
    h.run_steps(3);
    let focused = |h: &Harness<'_, Draft>, label: &str| h.get_by_label(label).is_focused();
    assert!(focused(&h, "Rust"));
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(
        h.state().text,
        "a\n```rust title=x\nlet a;\n```\n\n~~~\nb\n~~~"
    );
    // The caret stays where it was in the code, and nothing is sent.
    h.input_mut().events.push(Event::Text("!".into()));
    h.run_steps(3);
    assert_eq!(
        h.state().text,
        "a\n```rust title=x\nlet! a;\n```\n\n~~~\nb\n~~~"
    );
    assert!(h.state().sent.is_empty());

    // Beside the code the key is the text's own.
    place(&h, "a\n");
    h.key_press_modifiers(Modifiers::ALT, Key::ArrowDown);
    h.run_steps(3);
    assert!(h.query_by_label("GraphQL").is_none());
    // Plain text leaves the fence alone. Escape changes nothing.
    place(&h, "! a;");
    h.key_press_modifiers(Modifiers::ALT, Key::ArrowDown);
    h.run_steps(3);
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("GraphQL").is_none());
    h.get_by_label("Code block language: Rust").click();
    h.run_steps(4);
    // Its row is above those in view, which begin around the language of the code.
    h.get_by_label("Plain text").click_accesskit();
    h.run_steps(4);
    assert_eq!(h.state().text, "a\n```\nlet! a;\n```\n\n~~~\nb\n~~~");
}

#[test]
fn a_syllable_between_two_colours_of_code_keeps_the_letters_of_code() {
    let mut h = editor("```rs\nlet a; // 한\n```\n**b**");
    coloured(&mut h, "let a; // 한");
    let comment = *inks(&h, "// 한").last().unwrap();
    place(&h, "\n```\n");
    h.input_mut().events.extend([
        Event::Ime(ImeEvent::Enabled),
        Event::Ime(ImeEvent::Preedit("글".into())),
    ]);
    h.run_steps(2);
    assert_eq!(h.state().text, "```rs\nlet a; // 한글\n```\n**b**");
    let shapes = h.output().shapes.iter();
    let mut drawn = shapes.filter_map(|shape| match &shape.shape {
        egui::Shape::Text(t) if *t.galley.text() == h.state().text => Some(&t.galley.job),
        _ => None,
    });
    let job = drawn.next().unwrap();
    let at = h.state().text.find('글').unwrap();
    let section = job.sections.iter().find(|s| s.byte_range.contains(&at));
    let format = &section.unwrap().format;
    assert_eq!(format.font_id.family, egui::FontFamily::Monospace);
    assert_eq!(format.color, comment);
}

#[test]
fn a_path_behind_a_fence_does_not_cover_its_line_in_a_small_window() {
    let path = "12:34:src/components/a/long/way/down/to/the/File.tsx".repeat(3);
    let mut h = editor(&format!(
        "```{path}\nlet a;\n```\n```rust title=\"a\"\nb\n```"
    ));
    h.set_size(egui::vec2(320.0, 480.0));
    h.run_steps(3);
    let row = h
        .ctx
        .fonts(|f| f.row_height(&egui::FontId::proportional(14.0)));
    let field = h.ctx.read_response(field_id()).unwrap().rect;
    // A screen reader hears all of it.
    for label in [&*path, "Rust"] {
        let rect = h
            .get_by_label(&format!("Code block language: {label}"))
            .rect();
        assert!(field.contains_rect(rect), "{rect} in {field}");
        assert!(rect.width() < field.width() / 2.0, "{label}: {rect}");
        assert!(rect.height() < 1.5 * row, "{label}: {rect}");
    }
}
