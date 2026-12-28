//! The keys of the source editor, pressed in the real window. In the texts `|` is the caret,
//! and `^` is where a selection began.
use super::{brackets::select, *};
use egui::{ImeEvent, text::CCursorRange};
use egui_kittest::kittest::NodeT;

pub(super) const NONE: Modifiers = Modifiers::NONE;
pub(super) const SHIFT: Modifiers = Modifiers::SHIFT;
pub(super) const COMMAND: Modifiers = Modifiers::COMMAND;

pub(super) type Press = (Modifiers, Key);
pub(super) const ENTER: Press = (NONE, Key::Enter);
pub(super) const TAB: Press = (NONE, Key::Tab);
const OUTDENT: Press = (SHIFT, Key::Tab);
const COMMENT: Press = (COMMAND, Key::Slash);
const UP: Press = (Modifiers::ALT, Key::ArrowUp);
const DOWN: Press = (Modifiers::ALT, Key::ArrowDown);
const DUPLICATE_UP: Press = (Modifiers::ALT.plus(SHIFT), Key::ArrowUp);
const DUPLICATE_DOWN: Press = (Modifiers::ALT.plus(SHIFT), Key::ArrowDown);
const DELETE: Press = (COMMAND.plus(SHIFT), Key::K);
pub(super) const UNDO: Press = (COMMAND, Key::Z);
pub(super) const REDO: Press = (COMMAND.plus(SHIFT), Key::Z);

pub(super) fn open(root: &Path, name: &str, text: &str) -> io::Result<Window> {
    let mut h = split(root, [("left.txt", "idle"), (name, text)], false)?;
    click_source(&mut h, name);
    Ok(h)
}

/// Puts `marked` into the file, as another program could.
pub(super) fn set(h: &mut Window, name: &str, marked: &str) {
    let text = marked.replace(['^', '|'], "");
    let head = marked
        .replace('^', "")
        .split('|')
        .next()
        .unwrap()
        .chars()
        .count();
    let anchor = marked.replace('|', "");
    let anchor = anchor
        .split_once('^')
        .map(|(before, _)| before.chars().count());
    h.state_mut().explorer.as_mut().unwrap().documents[1].text = text.into();
    select(h, name, anchor.unwrap_or(head), head);
}

fn caret(h: &Window, name: &str) -> CCursorRange {
    let field = egui::TextEdit::load_state(&h.ctx, source(h, name).id).unwrap();
    field.cursor.char_range().unwrap()
}

pub(super) fn shown(h: &Window, name: &str) -> String {
    let range = caret(h, name);
    let mut text: Vec<char> = texts(h)[1].chars().collect();
    let [head, anchor] = [range.primary.index, range.secondary.index];
    text.insert(head, '|');
    if anchor != head {
        text.insert(anchor + usize::from(anchor > head), '^');
    }
    text.into_iter().collect()
}

pub(super) fn press(h: &mut Window, (modifiers, key): Press) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(2);
}

/// One frame with all of these. The keys go up in the next one.
pub(super) fn frame(h: &mut Window, events: &[Event]) {
    h.input_mut().events.extend(events.iter().cloned());
    h.step();
    for event in events {
        if let Event::Key { key, .. } = event {
            h.key_up(*key);
        }
    }
    h.run_steps(3);
}

pub(super) fn down((modifiers, key): Press) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

/// Does each of these to a file of that name, then undoes and repeats it in one step.
#[track_caller]
pub(super) fn table(name: &str, cases: &[(Press, &str, &str)]) -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), name, "")?;
    for (keys, before, after) in cases {
        set(&mut h, name, before);
        let before = shown(&h, name);
        press(&mut h, *keys);
        assert_eq!(shown(&h, name), *after, "{keys:?} in {name}: {before:?}");
        assert!(source(&h, name).has_focus());
        if before.replace(['^', '|'], "") != after.replace(['^', '|'], "") {
            for (keys, text) in [(UNDO, before.as_str()), (REDO, *after)] {
                press(&mut h, keys);
                assert_eq!(shown(&h, name), text, "{keys:?} in {name}: {before:?}");
            }
        }
    }
    Ok(())
}

#[test]
fn enter_keeps_the_indentation_and_opens_a_block() -> io::Result<()> {
    table(
        "code.rs",
        &[
            (ENTER, "|", "\n|"),
            (ENTER, "    a;|", "    a;\n    |"),
            (ENTER, "    a|b", "    a\n    |b"),
            (ENTER, "  |  a", "  \n  |  a"),
            (ENTER, "|    a", "\n|    a"),
            (ENTER, "fn a() {|", "fn a() {\n    |"),
            (ENTER, "fn a() {|}\n", "fn a() {\n    |\n}\n"),
            (
                ENTER,
                "    한(글, [|  ])",
                "    한(글, [\n        |\n    ])",
            ),
            (ENTER, "(|]", "(\n    |]"),
            // One line indented with a tab goes on with tabs.
            (ENTER, "\ta(|)", "\ta(\n\t\t|\n\t)"),
            (ENTER, "    a^bc|d", "    a\n    |d"),
            (ENTER, "    a|b\n  c^d", "    a\n    |d"),
            // The line break is the line's own.
            (ENTER, "  a {|\r\nb\n", "  a {\r\n    |\r\nb\n"),
            (ENTER, "a\r\n  b|", "a\r\n  b\r\n  |"),
            (ENTER, "a\r\nb|\nc", "a\r\nb\n|\nc"),
            ((SHIFT, Key::Enter), "  a|", "  a\n  |"),
        ],
    )?;
    table(
        "code.py",
        &[
            (ENTER, "def a():|", "def a():\n    |"),
            (ENTER, "  if b:  |\n  c", "  if b:  \n    |\n  c"),
            (ENTER, "a = {1:|", "a = {1:\n|"),
            (ENTER, "classify:|", "classify:\n|"),
            (ENTER, "a(|)", "a(\n    |\n)"),
        ],
    )?;
    table("data.yaml", &[(ENTER, "a:|", "a:\n  |")])?;
    table("main.go", &[(ENTER, "func a() {|}", "func a() {\n\t|\n}")])?;
    table(
        "Makefile",
        &[
            (ENTER, "all:|", "all:\n|"),
            (ENTER, "\tcc|", "\tcc\n\t|"),
            (TAB, "all:\n|cc", "all:\n\t|cc"),
        ],
    )?;
    table("note.txt", &[(ENTER, "  one|", "  one\n  |")])
}

#[test]
fn enter_leaves_no_indentation_of_its_own_on_an_empty_line() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "code.rs", "")?;
    set(&mut h, "code.rs", "  a|\n  b");
    press(&mut h, ENTER);
    press(&mut h, ENTER);
    assert_eq!(shown(&h, "code.rs"), "  a\n\n  |\n  b");
    press(&mut h, UNDO);
    assert_eq!(shown(&h, "code.rs"), "  a\n  |\n  b");
    // Indentation someone typed stays.
    set(&mut h, "code.rs", "  a\n  |\n  b");
    press(&mut h, ENTER);
    assert_eq!(shown(&h, "code.rs"), "  a\n  \n  |\n  b");
    type_text(&mut h, " ");
    press(&mut h, (NONE, Key::Backspace));
    press(&mut h, ENTER);
    assert_eq!(shown(&h, "code.rs"), "  a\n  \n  \n  |\n  b");
    Ok(())
}

#[test]
fn tab_moves_the_selected_lines_and_never_takes_text_away() -> io::Result<()> {
    table(
        "code.rs",
        &[
            (TAB, "|", "    |"),
            (TAB, "a|b", "a   |b"),
            (TAB, "한글|", "한글  |"),
            (TAB, "a^b|c", "    a^b|c"),
            (TAB, "^a\nb|", "^    a\n    b|"),
            (TAB, "|a\nb^", "|    a\n    b^"),
            // Not the line at whose beginning the selection ends, and no empty line.
            (TAB, "a\n^b\n\nc\n|d", "a\n^    b\n\n    c\n|d"),
            (TAB, "^a\r\n\r\nb|", "^    a\r\n\r\n    b|"),
            (TAB, "^\n\n|", "^\n\n|"),
            // Lines in between two steps go to the next one, and a line with tabs gets a tab.
            (TAB, "^    x\n   a\n\tb|", "^        x\n    a\n\t\tb|"),
            (TAB, "  ^  a\tb|", "  ^      a\tb|"),
            (OUTDENT, "    a|", "a|"),
            (OUTDENT, "  |  a", "|a"),
            (OUTDENT, "a|", "a|"),
            (
                OUTDENT,
                "a\n    b\na\n    b\n^        a\n      b\n\tc\n  \td\n\ne|",
                "a\n    b\na\n    b\n^    a\n    b\nc\nd\n\ne|",
            ),
            (OUTDENT, "      ^  a\n    b|", "  ^  a\nb|"),
            (OUTDENT, "    ^a|b", "^a|b"),
        ],
    )?;
    // The step is what the file has.
    table(
        "code.rs",
        &[
            (
                TAB,
                "a {\n  b {\n    c\n  }\n}\n|",
                "a {\n  b {\n    c\n  }\n}\n  |",
            ),
            (TAB, "a {\n\tb\n}\n|", "a {\n\tb\n}\n\t|"),
            (
                TAB,
                "a\n   b\n      c\na\n   b\n^c|",
                "a\n   b\n      c\na\n   b\n^   c|",
            ),
        ],
    )?;
    table(
        "main.go",
        &[
            (TAB, "^a\n\tb|", "^\ta\n\t\tb|"),
            (OUTDENT, "^a\n\t\tb|", "^a\n\tb|"),
            (OUTDENT, "^        a|", "^    a|"),
        ],
    )?;
    table("page.ts", &[(TAB, "|", "  |"), (TAB, "\t|a", "\t\t|a")])
}

#[test]
fn the_comment_key_uses_what_the_language_has() -> io::Result<()> {
    table(
        "code.rs",
        &[
            (COMMENT, "a|", "// a|"),
            // Where `/` is typed with Shift, as on a German keyboard.
            ((COMMAND.plus(SHIFT), Key::Slash), "a|", "// a|"),
            (COMMENT, "  a|b", "  // a|b"),
            (COMMENT, "  // a|b", "  a|b"),
            (COMMENT, "//a|", "a|"),
            (COMMENT, "/|/ a", "|a"),
            (COMMENT, "  |a", "  // |a"),
            (COMMENT, "|", "// |"),
            (COMMENT, "// |", "|"),
            (COMMENT, "^  a\n\n    b\n|c", "^  // a\n\n  //   b\n|c"),
            (COMMENT, "^  // a\n\n  //   b\n|c", "^  a\n\n    b\n|c"),
            // Lines of which one is a comment already become comments, that one twice.
            (COMMENT, "^// a\r\nb|", "^// // a\r\n// b|"),
        ],
    )?;
    table("code.py", &[(COMMENT, "\t값|", "\t# 값|")])?;
    table("Dockerfile", &[(COMMENT, "RUN a|", "# RUN a|")])?;
    table("query.sql", &[(COMMENT, "select 1|", "-- select 1|")])?;
    table(
        "run.bat",
        &[
            (COMMENT, "REM a|", "a|"),
            (COMMENT, "REMOTE|", "REM REMOTE|"),
        ],
    )?;
    table(
        "page.html",
        &[
            (COMMENT, "  <a>|</a>", "  <!-- <a>|</a> -->"),
            (COMMENT, "  <!-- <a>|</a> -->", "  <a>|</a>"),
            (COMMENT, "|", "<!-- | -->"),
            (COMMENT, "<!-- | -->", "|"),
            (COMMENT, "<!---->|", "|"),
            (COMMENT, "^<a>\n  <b>|", "<!-- ^<a>\n  <b>| -->"),
            (
                COMMENT,
                "<!-- a --> b <!-- c -->|",
                "<!-- <!-- a --> b <!-- c -->| -->",
            ),
            (
                COMMENT,
                "<!-- <!-- a --> b <!-- c --> -->|",
                "<!-- a --> b <!-- c -->|",
            ),
        ],
    )?;
    table(
        "style.css",
        &[
            (COMMENT, "a {}|", "/* a {}| */"),
            (COMMENT, "/*a {}*/|", "a {}|"),
        ],
    )?;
    table("note.txt", &[(COMMENT, "^a|", "^a|")])
}

#[test]
fn lines_are_moved_duplicated_and_deleted() -> io::Result<()> {
    table(
        "code.rs",
        &[
            (UP, "a\n  b|\nc", "  b|\na\nc"),
            (UP, "a|\nb", "a|\nb"),
            (DOWN, "a|\nb", "b\na|"),
            (DOWN, "a\nb|", "a\nb|"),
            (DOWN, "a|\n", "\na|"),
            (DOWN, "a|\na\n", "a\na|\n"),
            (DOWN, "^a\nb\n|c\nd", "c\n^a\nb\n|d"),
            (DOWN, "^a\n|b", "b\n^a|"),
            (UP, "a\n|한\n글\n^c", "|한\n글\n^a\nc"),
            (UP, "a\r\nb|", "b|\r\na"),
            (DOWN, "a|\r\nb\nc", "b\r\na|\nc"),
            (UP, "a\r\n^b\n|c", "^b\r\n|a\nc"),
            (DUPLICATE_DOWN, "a\nb|c\nd", "a\nbc\nb|c\nd"),
            (DUPLICATE_UP, "a\nb|c\nd", "a\nb|c\nbc\nd"),
            (DUPLICATE_DOWN, "b|", "b\nb|"),
            (DUPLICATE_DOWN, "x\r\ny|", "x\r\ny\r\ny|"),
            (DUPLICATE_DOWN, "^a\n|b", "a\n^a\n|b"),
            (DUPLICATE_UP, "^a\n|b", "^a\n|a\nb"),
            (DUPLICATE_DOWN, "|", "\n|"),
            (DELETE, "a\nb|c\nde\n", "a\nd|e\n"),
            (DELETE, "a\nb|", "a|"),
            (DELETE, "a\r\nb|", "a|"),
            (DELETE, "a\n|", "|a"),
            (DELETE, "^a\nb\n|c", "|c"),
            (DELETE, "a\n한^글\nb|c\nx한\nd", "a\nx|한\nd"),
            (DELETE, "a|", "|"),
            (DELETE, "|", "|"),
        ],
    )
}

/// Types into a file of that name. `<` is Backspace.
#[track_caller]
fn typed(name: &str, cases: &[(&str, &str, &str)]) -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), name, "")?;
    for (keys, before, after) in cases {
        set(&mut h, name, before);
        // A pause, as egui takes letters typed at once for one step.
        h.run_steps(6);
        for key in keys.chars() {
            if key == '<' {
                press(&mut h, (NONE, Key::Backspace));
            } else {
                type_text(&mut h, &key.to_string());
            }
        }
        assert_eq!(shown(&h, name), *after, "{keys} in {name}: {before:?}");
        // What was before the only key is one step away, with the selection.
        if keys.chars().count() == 1 {
            press(&mut h, UNDO);
            assert_eq!(shown(&h, name), *before, "{keys} in {name}");
            press(&mut h, REDO);
            assert_eq!(shown(&h, name), *after, "{keys} in {name}");
        }
    }
    Ok(())
}

#[test]
fn brackets_and_quotes_close_themselves_where_that_helps() -> io::Result<()> {
    typed(
        "code.rs",
        &[
            ("(", "a|", "a(|)"),
            ("(", "|a", "(|a"),
            ("(", "|\"a\"", "(|)\"a\""),
            ("[{", "|;", "[{|}];"),
            ("(1)", "a|", "a(1)|"),
            ("(()", "|", "(()|)"),
            ("())", "|", "())|"),
            // Only what was put in here is stepped over, or goes with its opener.
            (")", "(|)", "()|)"),
            ("<", "(|)", "|)"),
            ("(<", "a|b", "a|b"),
            ("(<", "a|", "a|"),
            ("(1<<", "a|", "a|"),
            ("(<", "a|\r\n", "a|\r\n"),
            ("\"", "let a = |;", "let a = \"|\";"),
            ("\"한\"", "|", "\"한\"|"),
            ("\"\\\"\"", "|", "\"\\\"\"|"),
            ("\"", "a|", "a\"|"),
            ("\"", "\"a b| c\"", "\"a b\"| c\""),
            ("\"", "\"a |", "\"a \"|"),
            ("\"", "// a |", "// a \"|"),
            ("\"", "/* a\n |\n*/", "/* a\n \"|\n*/"),
            // A lifetime.
            ("'", "&|", "&'|"),
            ("(", "a ^b|", "a (^b|)"),
            ("{", "|한\n글^", "{|한\n글^}"),
            ("'", "^a|", "'^a|'"),
            ("\"", "^'|a'", "\"|a'"),
            ("(", "^  |a", "(|a"),
            (")", "^a|", ")|"),
        ],
    )?;
    typed(
        "code.ts",
        &[
            ("`", "a = |", "a = `|`"),
            ("'", "// don|", "// don'|"),
            ("\"", "`a ${|}`", "`a ${\"|\"}`"),
            ("\"", "`a |`", "`a \"|`"),
        ],
    )?;
    typed(
        "code.py",
        &[("\"\"\"", "|", "\"\"\"|"), ("'", "# it |", "# it '|")],
    )?;
    typed("data.json", &[("\"", "{|}", "{\"|\"}"), ("'", "|", "'|")])?;
    // The rules for other files are not known here, but the line tells enough.
    typed(
        "page.tsx",
        &[
            ("\"", "<a b=|>", "<a b=\"|\">"),
            ("\"", "<a b=\"c |>", "<a b=\"c \"|>"),
            ("'", "a // it |", "a // it '|"),
        ],
    )?;
    typed(
        "note.md",
        &[
            ("\"", "|", "\"|"),
            ("(", "a |", "a (|)"),
            ("`", "^a|", "`^a|`"),
            ("\"", "^a|", "\"|"),
        ],
    )
}

#[test]
fn a_closer_is_stepped_over_until_the_caret_leaves() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "code.rs", "")?;
    // A syllable is composed between the two.
    type_text(&mut h, "(");
    let compose = |event| Event::Ime(event);
    frame(
        &mut h,
        &[
            compose(ImeEvent::Enabled),
            compose(ImeEvent::Preedit("한".into())),
        ],
    );
    frame(&mut h, &[compose(ImeEvent::Commit("한".into()))]);
    type_text(&mut h, ")");
    assert_eq!(shown(&h, "code.rs"), "(한)|");
    // Enter puts it on a line of its own.
    set(&mut h, "code.rs", "|");
    type_text(&mut h, "{");
    press(&mut h, ENTER);
    assert_eq!(shown(&h, "code.rs"), "{\n    |\n}");
    press(&mut h, OUTDENT);
    press(&mut h, (NONE, Key::ArrowDown));
    type_text(&mut h, "}");
    assert_eq!(shown(&h, "code.rs"), "{\n\n}|");
    set(&mut h, "code.rs", "a|");
    type_text(&mut h, "(");
    for key in [Key::ArrowLeft, Key::ArrowRight] {
        press(&mut h, (NONE, key));
    }
    type_text(&mut h, ")");
    assert_eq!(shown(&h, "code.rs"), "a()|)");
    // In a file with several kinds of line breaks, End goes behind a `\r`.
    set(&mut h, "code.rs", "a\r|\nb\n");
    type_text(&mut h, "(");
    type_text(&mut h, ")");
    assert_eq!(shown(&h, "code.rs"), "a()|\r\nb\n");
    // Another program writes the file meanwhile.
    set(&mut h, "code.rs", "|");
    type_text(&mut h, "(");
    h.state_mut().explorer.as_mut().unwrap().documents[1].text = "한글".into();
    press(&mut h, (NONE, Key::Backspace));
    assert_eq!(shown(&h, "code.rs"), "|글");
    // All in one frame.
    set(&mut h, "code.rs", "|");
    let text = |text: &str| Event::Text(text.into());
    frame(&mut h, &["(", "[", "1", "]", ")", ";"].map(text));
    h.run_steps(5);
    assert_eq!(shown(&h, "code.rs"), "([1]);|");
    Ok(())
}

#[test]
fn composed_and_pasted_text_is_taken_as_it_is() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "code.rs", "")?;
    let preedit = |text: &str| Event::Ime(ImeEvent::Preedit(text.into()));
    let commit = |text: &str| Event::Ime(ImeEvent::Commit(text.into()));
    // An Enter from before the commit belongs to the input method.
    for (end, text) in [
        (vec![commit("한"), down(ENTER)], "  {한\n  |}"),
        (vec![down(ENTER), commit("한")], "  {한\n|}"),
    ] {
        set(&mut h, "code.rs", "  {|}");
        frame(&mut h, &[Event::Ime(ImeEvent::Enabled), preedit("하")]);
        frame(&mut h, &[preedit("한")]);
        assert_eq!(shown(&h, "code.rs"), "  {^한|}");
        frame(&mut h, &end);
        assert_eq!(shown(&h, "code.rs"), text);
    }
    // The next one is an ordinary key again.
    set(&mut h, "code.rs", "  a|");
    frame(&mut h, &[Event::Ime(ImeEvent::Enabled), preedit("ㅎ")]);
    frame(&mut h, &[preedit(""), Event::Ime(ImeEvent::Disabled)]);
    press(&mut h, ENTER);
    assert_eq!(shown(&h, "code.rs"), "  a\n  |");

    // An input method that is switched on but composes nothing is in nobody's way.
    set(&mut h, "code.rs", "|");
    type_text(&mut h, "(");
    frame(&mut h, &[Event::Ime(ImeEvent::Enabled)]);
    type_text(&mut h, ")");
    assert_eq!(shown(&h, "code.rs"), "()|");
    frame(&mut h, &[Event::Ime(ImeEvent::Disabled)]);

    // An input method can end a composition without a word, and egui keeps the text. The next
    // character replaces it, and does not go around it.
    set(&mut h, "code.rs", "|");
    frame(&mut h, &[Event::Ime(ImeEvent::Enabled), preedit("ㅎ")]);
    frame(&mut h, &[Event::Ime(ImeEvent::Disabled)]);
    assert_eq!(shown(&h, "code.rs"), "^ㅎ|");
    type_text(&mut h, "(");
    assert_eq!(shown(&h, "code.rs"), "(|");
    type_text(&mut h, "(");
    assert_eq!(shown(&h, "code.rs"), "((|)");

    for text in ["(", "\"", "{\n\t(x\n"] {
        let composed = vec![Event::Ime(ImeEvent::Enabled), commit(text)];
        for events in [vec![Event::Paste(text.into())], composed] {
            set(&mut h, "code.rs", "  a |");
            frame(&mut h, &events);
            assert_eq!(shown(&h, "code.rs"), format!("  a {text}|"));
        }
    }
    Ok(())
}

/// What egui-winit makes of a syllable that ends with the next key: macOS commits the character
/// that is typed, too. Elsewhere the key itself comes after the commit.
fn end_syllable(syllable: &str, key: &Event) -> [Vec<Event>; 2] {
    let ime = |event| Event::Ime(event);
    let commit = |text: &str| {
        let commit = ime(ImeEvent::Commit(text.into()));
        vec![ime(ImeEvent::Disabled), commit, ime(ImeEvent::Disabled)]
    };
    let mut mac = commit(syllable);
    match key {
        Event::Text(text) => {
            mac.extend([ime(ImeEvent::Disabled), ime(ImeEvent::Enabled)]);
            mac.extend(commit(text).split_off(1));
        }
        key => mac.push(key.clone()),
    }
    let mut other = commit(syllable);
    other.extend([ime(ImeEvent::Disabled), key.clone()]);
    [mac, other]
}

pub(super) fn compose(h: &mut Window, syllable: &str) {
    let preedit = Event::Ime(ImeEvent::Preedit(syllable.into()));
    frame(h, &[Event::Ime(ImeEvent::Enabled), preedit]);
}

#[test]
fn a_key_that_ends_a_syllable_does_what_it_does_elsewhere() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "code.rs", "")?;
    let text = |text: &str| Event::Text(text.into());
    for (before, key, after) in [
        ("(|", text(")"), "(한)|"),
        ("\"|", text("\""), "\"한\"|"),
        ("|", text("("), "한(|)"),
        ("|", text("\""), "한\"|"),
        ("|", text(" "), "한 |"),
        ("|", text("."), "한.|"),
        ("  |", down(ENTER), "  한\n  |"),
        ("|", down(TAB), "한   |"),
        ("  |", down(OUTDENT), "한|"),
        ("|", down(COMMENT), "// 한|"),
        ("a\n|", down(UP), "한|\na"),
        ("|", down((COMMAND, Key::Enter)), "한\n|"),
        ("a\n|", down((COMMAND.plus(SHIFT), Key::Enter)), "a\n|\n한"),
        ("|", down((COMMAND, Key::CloseBracket)), "    한|"),
        ("  |", down((COMMAND, Key::OpenBracket)), "한|"),
        ("a\n|", Event::Cut, "a|"),
        ("(|", down((NONE, Key::Backspace)), "(|)"),
        ("|", down((NONE, Key::ArrowLeft)), "|한"),
    ] {
        for way in [0, 1] {
            // The opening one closes itself.
            let opener = before.strip_suffix('|').unwrap();
            let opener = opener.strip_prefix(['(', '"']).map(|_| opener);
            let empty = opener.map_or(before, |_| "|");
            set(&mut h, "code.rs", empty);
            if let Some(opener) = opener {
                type_text(&mut h, opener);
            }
            compose(&mut h, "한");
            frame(&mut h, &end_syllable("한", &key)[way]);
            h.run_steps(2);
            assert_eq!(shown(&h, "code.rs"), after, "{key:?} {way}");
        }
    }
    // What was composed in another field and is committed here has no place in the text.
    set(&mut h, "code.rs", "one|");
    frame(&mut h, &end_syllable("한", &text(" "))[0]);
    assert_eq!(shown(&h, "code.rs"), "one |");
    Ok(())
}

#[test]
fn hangul_between_brackets_comes_out_as_it_was_typed() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "code.ts", "")?;
    let ime = |event| Event::Ime(event);
    let typed = [
        "f(\"한글\", [값, {키: '가'}]); // (둘 다) 됨.",
        "값[(가)(나)] = {나: `라 ${마}`, 바};",
    ];
    let mut dice = Dice(11);
    for (round, typed) in (0..24).zip(typed.iter().cycle()) {
        set(&mut h, "code.ts", "|");
        // The keys one after another, some of them in one frame.
        let (mut keys, mut open) = (vec![], None::<String>);
        for c in typed.chars() {
            let key = Event::Text(c.into());
            if !('가'..='힣').contains(&c) {
                keys.push(match open.take() {
                    Some(syllable) => end_syllable(&syllable, &key)[round / 2 % 2].clone(),
                    None => vec![key],
                });
                continue;
            }
            let mut first = vec![];
            if let Some(syllable) = open.replace(c.into()) {
                let commit = ime(ImeEvent::Commit(syllable));
                first.extend([ime(ImeEvent::Disabled), commit, ime(ImeEvent::Disabled)]);
            }
            first.extend([ime(ImeEvent::Enabled), ime(ImeEvent::Preedit("ㄱ".into()))]);
            keys.extend([first, vec![ime(ImeEvent::Preedit(c.into()))]]);
        }
        let mut keys = keys.into_iter();
        while let Some(mut events) = keys.next() {
            for _ in 0..dice.below(4) {
                events.extend(keys.next().unwrap_or_default());
            }
            h.input_mut().events.extend(events);
            h.step();
        }
        h.run_steps(30);
        assert_eq!(shown(&h, "code.ts"), format!("{typed}|"), "{round}");
    }
    Ok(())
}

#[test]
fn korean_on_macos_closes_brackets_and_leaves_no_letter_behind() -> io::Result<()> {
    use crate::input_method_tests::{Mac, korean};
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "code.ts", "")?;
    let mut mac = Mac::new(&h.ctx);
    for (typed, after) in [
        ("f(한글)", "f(한글)|"),
        ("[가(나)] 다.", "[가(나)] 다.|"),
        ("ㅎ⌫(가", "(^가|)"),
        ("한 ㄱ.", "한 ㄱ.|"),
        ("가ㅎ⌫)", "가)|"),
    ] {
        for at_once in 1..=3 {
            set(&mut h, "code.ts", "|");
            mac.types(&mut h, &korean(typed), at_once);
            assert_eq!(shown(&h, "code.ts"), after, "{at_once}");
            mac.types(&mut h, &korean("\n"), 1);
        }
    }
    Ok(())
}

#[test]
fn keys_of_one_frame_keep_their_order() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "code.rs", "")?;
    let text = |text: &str| Event::Text(text.into());
    set(&mut h, "code.rs", "  |\n");
    frame(
        &mut h,
        &[
            text("a"),
            down(ENTER),
            text("b"),
            down((NONE, Key::ArrowLeft)),
            down(TAB),
            down(COMMENT),
            text("c"),
        ],
    );
    h.run_steps(4);
    assert_eq!(shown(&h, "code.rs"), "  a\n    // c|b\n");
    // What was still to come is not typed into another field.
    set(&mut h, "code.rs", "|");
    h.input_mut()
        .events
        .extend([text("a"), down(ENTER), text("b")]);
    h.step();
    let left = source(&h, "left.txt").id;
    h.ctx.memory_mut(|m| m.request_focus(left));
    h.run_steps(3);
    assert_eq!(texts(&h), ["idle", "a"]);
    Ok(())
}

#[test]
fn only_an_editable_file_with_the_keyboard_takes_the_keys() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "code.rs", "")?;
    set(&mut h, "code.rs", "^a {|\nb");
    let document = |h: &mut Window, read_only| {
        let explorer = h.state_mut().explorer.as_mut().unwrap();
        explorer.documents[1].read_only = read_only;
    };
    document(&mut h, true);
    let lines = [UP, DOWN, DUPLICATE_UP, DUPLICATE_DOWN, DELETE];
    for keys in [ENTER, TAB, OUTDENT, COMMENT].into_iter().chain(lines) {
        press(&mut h, keys);
        assert_eq!(texts(&h)[1], "a {\nb");
    }
    document(&mut h, false);
    // Find has the keyboard.
    command(&mut h, Key::F);
    press(&mut h, COMMENT);
    press(&mut h, ENTER);
    assert_eq!(texts(&h)[1], "a {\nb");
    h.key_press(Key::Escape);
    h.run_steps(3);
    // Escape lets go of the keyboard, and Tab then goes on to the next control. A screen reader
    // says so.
    click_source(&mut h, "code.rs");
    let said = h.get_by_role_and_label(Role::MultilineTextInput, "code.rs");
    let said = said.accesskit_node().description();
    assert_eq!(
        said.as_deref(),
        Some("To leave the editor, press Escape, then Tab.")
    );
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert!(!source(&h, "code.rs").has_focus());
    press(&mut h, TAB);
    assert_eq!(texts(&h)[1], "a {\nb");
    assert!(h.ctx.memory(|m| m.focused()).is_some());

    // Keys that belong to a command are the command's.
    let toggle = Command::ToggleSidebar;
    let chord = crate::shortcuts::Chord::of(toggle, COMMAND, Key::Slash).unwrap();
    let chords = &mut h.state_mut().settings.shortcuts;
    chords.insert(shortcuts::name(toggle), chord.into());
    click_source(&mut h, "code.rs");
    let open = h.state().sidebar_open;
    press(&mut h, COMMENT);
    assert_ne!(h.state().sidebar_open, open);
    assert_eq!(texts(&h)[1], "a {\nb");
    Ok(())
}

#[test]
fn an_edit_of_many_lines_is_shown_saved_and_moves_the_folds() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "code.rs", "")?;
    for wrap in [true, false] {
        h.state_mut().settings.word_wrap = wrap;
        let body = "    x;\n".repeat(80);
        let text = format!("|fn a() {{\n{body}}}\nfn b() {{\n    y;\n}}\n");
        set(&mut h, "code.rs", &text);
        h.run_steps(3);
        // The caret stays in view, line after line.
        for _ in 0..60 {
            h.input_mut().events.push(down(ENTER));
            h.step();
        }
        h.run_steps(20);
        let view = source(&h, "code.rs");
        let state = egui::TextEdit::load_state(&h.ctx, view.id).unwrap();
        let row = state.cursor.char_range().unwrap().primary.index as f32;
        assert_eq!(row, 60.);
        let rows = texts(&h)[1].split('\n').count() as f32;
        let y = view.rect.top() + view.rect.height() * (row + 0.5) / rows;
        assert!(view.interact_rect.y_range().contains(y), "{y} with {wrap}");
    }
    let path = h.state().workspace.clone().unwrap().join("code.rs");
    set(&mut h, "code.rs", "|\nfn b() {\n    y;\n}\n");
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Fold line 2").click();
    h.run_steps(4);
    press(&mut h, ENTER);
    h.get_by_role_and_label(Role::Button, "Unfold line 3");
    command(&mut h, Key::S);
    assert_eq!(fs::read_to_string(path)?, "\n\nfn b() {\n    y;\n}\n");
    assert!(!h.state().has_edits());
    Ok(())
}

#[test]
fn find_and_autosave_learn_of_the_edit() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "code.rs", "one\ntwo")?;
    command(&mut h, Key::F);
    type_text(&mut h, "one");
    h.get_by_label("1 found");
    click_source(&mut h, "code.rs");
    select(&mut h, "code.rs", 0, 0);
    h.state_mut().edited_at = None;
    press(&mut h, DELETE);
    assert_eq!(shown(&h, "code.rs"), "|two");
    h.get_by_label("No results");
    assert!(h.state().edited_at.is_some() && h.state().has_edits());
    // Nothing was changed by this one.
    h.state_mut().edited_at = None;
    press(&mut h, UP);
    assert!(h.state().edited_at.is_none());
    Ok(())
}

/// Numbers that are the same in each run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize % limit
    }
}

#[test]
fn any_row_of_keys_is_undone_to_the_first_text() -> io::Result<()> {
    let text = "fn 한() {\n\tif a {\n    b(\"c\", 'd');\n\n  }\n}\n\n// 👩‍👩‍👧 end";
    // The second one keeps its mixed line breaks.
    let mixed = text.replacen('\n', "\r\n", 3);
    let mut dice = Dice(7);
    for (name, text) in [
        ("code.rs", text),
        ("code.py", &mixed),
        ("page.html", text),
        ("main.go", text),
    ] {
        let dir = tempfile::tempdir()?;
        let mut h = open(dir.path(), name, text)?;
        assert_eq!(texts(&h)[1], text);
        let ink = |h: &Window| {
            let mut ink: Vec<char> = texts(h)[1].chars().collect();
            ink.retain(|c| !c.is_whitespace());
            ink.sort_unstable();
            ink
        };
        // egui keeps a hundred steps.
        for _ in 0..40 {
            let length = texts(&h)[1].chars().count() + 1;
            let [anchor, head] = [(); 2].map(|()| dice.below(length));
            let selected = dice.below(2) == 0;
            select(&mut h, name, if selected { anchor } else { head }, head);
            let (before, at) = (ink(&h), shown(&h, name));
            let keys = [
                ENTER,
                TAB,
                OUTDENT,
                COMMENT,
                UP,
                DOWN,
                DUPLICATE_UP,
                DUPLICATE_DOWN,
                DELETE,
            ];
            let Some(keys) = keys.get(dice.below(keys.len() + 3)) else {
                let text = ["글", "(", ")", "{", "\"", "'", "\u{8}"][dice.below(7)];
                if text == "\u{8}" {
                    press(&mut h, (NONE, Key::Backspace));
                } else {
                    type_text(&mut h, text);
                }
                continue;
            };
            press(&mut h, *keys);
            let same = [TAB, OUTDENT, UP, DOWN].contains(keys);
            if same || *keys == ENTER && !selected {
                assert_eq!(ink(&h), before, "{keys:?} in {name}: {at:?}");
            }
        }
        let last = texts(&h)[1].to_owned();
        assert_ne!(last, text);
        for (keys, end) in [(UNDO, text), (REDO, &last)] {
            for _ in 0..120 {
                h.input_mut().events.push(down(keys));
                h.step();
            }
            assert_eq!(texts(&h)[1], end, "{name}");
        }
    }
    Ok(())
}
