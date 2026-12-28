//! `[[Note]]`: followed in the rendered document, and written with the list below the caret.
use super::{typing::*, *};
use crate::{
    controls::spoken::tests::heard,
    input_method_tests::{Mac, korean},
};
use egui::ImeEvent;
use egui_kittest::kittest::NodeT;
use std::time::{Duration, Instant};

const DOWN: Press = (NONE, Key::ArrowDown);
const UP: Press = (NONE, Key::ArrowUp);
const ESCAPE: Press = (NONE, Key::Escape);

/// A workspace with these notes besides, whose names are known.
fn workspace(root: &Path, name: &str, text: &str, notes: &[&str]) -> io::Result<Window> {
    for note in notes {
        let path = root.join("project").join(note);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, format!("# {note}\n"))?;
    }
    let mut h = open(root, name, text)?;
    list(&mut h);
    Ok(h)
}

/// Lists the notes anew and waits for them.
fn list(h: &mut Window) {
    let until = Instant::now() + Duration::from_secs(10);
    let root = h.state().workspace.clone().unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().note_index = Default::default();
    while h.state_mut().note_index.get(&ctx, &root).is_none() {
        assert!(Instant::now() < until, "the notes were never listed");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Goes on until the headings of a note are in the list.
fn headed(h: &mut Window) {
    let until = Instant::now() + Duration::from_secs(10);
    while !rows(h).iter().any(|row| row.contains(" (Heading ")) {
        assert!(Instant::now() < until, "the headings were never read");
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
}

/// The names in the list below the caret, the marked one with a `>`.
fn rows(h: &Window) -> Vec<String> {
    let rows = h.query_all_by_role(Role::Button);
    let rows = rows.filter_map(|node| {
        let label = node.accesskit_node().label()?;
        let (name, path) = label.split_once(", ")?;
        let heading = path.starts_with("Heading ");
        (heading || path.contains(".m")).then_some(())?;
        let marked = node.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True);
        let name = if heading {
            format!("{name} ({path})")
        } else {
            name.to_owned()
        };
        Some(format!("{}{name}", if marked { ">" } else { "" }))
    });
    rows.collect()
}

fn write(h: &mut Window, text: &str) {
    for c in text.chars() {
        type_text(h, &c.to_string());
    }
}

#[test]
fn a_link_opens_the_note_it_names_and_nothing_else() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    fs::write(temp.path().join("outside.md"), "no")?;
    let text = "[[Plan]] [[docs/Deep#Second Part|there]] [[Twice]] [[../outside]] \
        [[file:///etc/hosts]] `[[Plan]]`\n";
    let notes = ["Plan.md", "docs/Deep.md", "a/Twice.md", "b/Twice.md"];
    let mut h = workspace(temp.path(), "start.md", text, &notes)?;
    let folder = h.state().workspace.clone().unwrap();
    let deep = format!("# First\n\n{}# Second *part*\n", "A line.\n\n".repeat(60));
    fs::write(folder.join("docs/Deep.md"), &deep)?;
    let front = |h: &Window| {
        let explorer = h.state().explorer.as_ref().unwrap();
        explorer.documents[explorer.active].path.clone()
    };
    let render = |h: &mut Window| {
        // As a click on the other tab does.
        if let Some(field) = h.ctx.memory(|m| m.focused()) {
            h.ctx.memory_mut(|m| m.surrender_focus(field));
        }
        let tabs = h.state_mut().benches.get_mut(&folder).unwrap();
        let start = tabs.index_of(&Tab::File("start.md".into()).key()).unwrap();
        tabs.focus(start);
        h.state_mut().previews.insert("start.md".into());
        h.run_steps(4);
    };
    render(&mut h);
    h.get_by_label("[[Plan]]");
    for (label, why) in [
        ("Twice", "ambiguous"),
        ("../outside", "not found"),
        ("file:///etc/hosts", "not found"),
    ] {
        h.get_by_label(label).click();
        h.run_steps(4);
        let said = h.state_mut().error.take().unwrap_or_default();
        assert!(said.contains(label) && said.contains(why), "{said}");
        assert_eq!(front(&h), Path::new("start.md"));
    }
    h.get_by_label("Plan").click();
    h.run_steps(6);
    assert_eq!(front(&h), Path::new("Plan.md"));

    render(&mut h);
    h.get_by_label("there").click();
    h.run_steps(30);
    assert_eq!(h.state().error, None);
    assert_eq!(front(&h), Path::new("docs/Deep.md"));
    let id = editor_view::id(&folder, Path::new("docs/Deep.md")).with("source");
    let field = egui::TextEdit::load_state(&h.ctx, id).unwrap();
    let caret = field.cursor.char_range().unwrap().primary.index;
    assert_eq!(caret, deep.find("# Second").unwrap());

    // The file went away after the names were read.
    fs::remove_file(folder.join("Plan.md"))?;
    h.state_mut()
        .explorer
        .as_mut()
        .unwrap()
        .documents
        .retain(|d| d.path != Path::new("Plan.md"));
    render(&mut h);
    h.get_by_label("Plan").click();
    h.run_steps(6);
    assert_ne!(front(&h), Path::new("Plan.md"));
    Ok(())
}

#[test]
fn the_names_are_listed_while_one_is_typed() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let notes = ["Road.md", "docs/Road map.md", "docs/Road.md", "Other.md"];
    let mut h = workspace(temp.path(), "start.md", "", &notes)?;
    set(&mut h, "start.md", "See |\n");
    write(&mut h, "[[");
    assert_eq!(shown(&h, "start.md"), "See [[|]]\n");
    assert_eq!(rows(&h).len(), 5, "{:?}", rows(&h));
    write(&mut h, "ro");
    assert_eq!(rows(&h), [">Road", "Road", "Road map"]);
    press(&mut h, DOWN);
    press(&mut h, DOWN);
    press(&mut h, DOWN);
    assert_eq!(rows(&h), [">Road", "Road", "Road map"]);
    press(&mut h, UP);
    assert_eq!(rows(&h), ["Road", "Road", ">Road map"]);
    press(&mut h, UP);
    // Files that come and go leave the mark at its note.
    fs::write(h.state().workspace.as_ref().unwrap().join("Ro.md"), "")?;
    list(&mut h);
    h.run_steps(2);
    assert_eq!(rows(&h), ["Ro", "Road", ">Road", "Road map"]);
    press(&mut h, ENTER);
    // The name alone would mean the other one.
    assert_eq!(shown(&h, "start.md"), "See [[docs/Road]]|\n");
    assert_eq!(rows(&h), [""; 0]);
    assert!(source(&h, "start.md").has_focus());
    press(&mut h, UNDO);
    assert_eq!(shown(&h, "start.md"), "See [[ro|]]\n");
    assert_eq!(rows(&h), [""; 0], "nothing was typed");
    press(&mut h, REDO);
    assert_eq!(shown(&h, "start.md"), "See [[docs/Road]]|\n");
    press(&mut h, ENTER);
    assert_eq!(shown(&h, "start.md"), "See [[docs/Road]]\n|\n");

    // Tab takes one too. Escape closes the list, and only the next one is the editor's.
    write(&mut h, "[[oth");
    press(&mut h, TAB);
    assert_eq!(shown(&h, "start.md"), "See [[docs/Road]]\n[[Other]]|\n");
    write(&mut h, " [[o");
    press(&mut h, ESCAPE);
    assert_eq!(rows(&h), [""; 0]);
    assert!(source(&h, "start.md").has_focus());
    write(&mut h, "t");
    assert_eq!(rows(&h), [""; 0], "it was closed for this link");
    press(&mut h, ENTER);
    assert!(shown(&h, "start.md").contains("[[ot\n|"));
    write(&mut h, "[[o");
    assert_eq!(rows(&h).len(), 5);
    // Without an answer the keys are the editor's.
    write(&mut h, "zz");
    assert_eq!(rows(&h), [""; 0]);
    press(&mut h, UP);
    assert!(!shown(&h, "start.md").contains("[[ozz|"));
    press(&mut h, ESCAPE);
    assert!(!source(&h, "start.md").has_focus());
    Ok(())
}

#[test]
fn the_marked_note_is_said_and_that_there_are_more_than_shown() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let notes = ["Road.md", "docs/Road map.md"];
    let mut h = workspace(temp.path(), "start.md", "", &notes)?;
    set(&mut h, "start.md", "See |\n");
    write(&mut h, "[[");
    let said = heard(&mut h, 8);
    assert!(
        said.len() == 1 && said[0].starts_with("Road, Road.md, 1 of "),
        "{said:?}"
    );
    for text in ["roa", "d"] {
        h.input_mut().events.push(Event::Text(text.into()));
        assert_eq!(heard(&mut h, 8), [""; 0], "the mark did not move");
    }
    h.key_press(Key::ArrowDown);
    assert_eq!(heard(&mut h, 8), ["Road map, docs/Road map.md, 2 of 2"]);
    press(&mut h, ESCAPE);
    let folder = h.state().workspace.clone().unwrap();
    for at in 0..60 {
        fs::write(folder.join(format!("Many {at}.md")), "")?;
    }
    list(&mut h);
    write(&mut h, "]] [[");
    heard(&mut h, 8);
    h.input_mut().events.push(Event::Text("many".into()));
    let said = heard(&mut h, 8);
    assert!(
        said.iter().any(|said| said.ends_with(" of 60 notes")),
        "{said:?}"
    );
    Ok(())
}

#[test]
fn a_link_that_is_there_keeps_its_heading_and_other_text() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = workspace(temp.path(), "start.md", "", &["New.md"])?;
    for (before, after) in [
        ("[[|Old]] x", "[[New]]| x"),
        ("[[|Old#Part|text]] x", "[[New#Part|text]]| x"),
        ("[[|Old [[a]]", "[[New]]|Old [[a]]"),
        ("[[| x\n]]", "[[New]]| x\n]]"),
        ("\\\\[[|", "\\\\[[New]]|"),
    ] {
        // The second mark is a character of the text.
        let at = before.find('|').unwrap();
        let text = [&before[..at], &before[at + 1..]].concat();
        h.state_mut().explorer.as_mut().unwrap().documents[1].text = text.into();
        let caret = before[..at].chars().count();
        super::brackets::select(&mut h, "start.md", caret, caret);
        write(&mut h, "ne");
        press(&mut h, ENTER);
        let at = after.find("]]|").unwrap() + 2;
        let expected = [&after[..at], &after[at + 1..]].concat();
        assert_eq!(texts(&h)[1], expected, "{before}");
        let field = egui::TextEdit::load_state(&h.ctx, source(&h, "start.md").id).unwrap();
        let caret = field.cursor.char_range().unwrap().primary.index;
        assert_eq!(caret, at, "{before}");
    }
    Ok(())
}

#[test]
fn only_a_typed_link_of_the_text_lists_the_notes() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = workspace(temp.path(), "start.md", "", &["One.md"])?;
    for before in [
        "+++\n|\n+++\n",
        "```sh\nif | ]]; then\n```\n",
        "`|`",
        "    |",
        "\\|",
    ] {
        set(&mut h, "start.md", before);
        write(&mut h, "[[");
        assert_eq!(rows(&h), [""; 0], "{before}");
    }
    set(&mut h, "start.md", "|");
    h.input_mut().events.push(Event::Paste("[[On".into()));
    h.run_steps(3);
    assert_eq!(rows(&h), [""; 0]);
    write(&mut h, "e");
    assert_eq!(rows(&h), [">One"]);
    // The caret leaves the link.
    press(&mut h, (NONE, Key::Home));
    assert_eq!(rows(&h), [""; 0]);
    press(&mut h, (NONE, Key::End));
    assert_eq!(rows(&h), [""; 0]);
    write(&mut h, "|");
    assert_eq!(rows(&h), [""; 0]);
    // Another file has the keyboard.
    set(&mut h, "start.md", "|");
    write(&mut h, "[[");
    assert_eq!(rows(&h).len(), 2);
    click_source(&mut h, "left.txt");
    assert_eq!(rows(&h), [""; 0]);
    write(&mut h, "[[");
    assert_eq!(rows(&h), [""; 0], "no Markdown");
    Ok(())
}

#[test]
fn escape_closes_the_list_before_the_find_bar() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = workspace(temp.path(), "start.md", "", &["One.md"])?;
    press(&mut h, (COMMAND, Key::F));
    click_source(&mut h, "start.md");
    write(&mut h, "[[on");
    assert_eq!(rows(&h), [">One"]);
    press(&mut h, ESCAPE);
    assert_eq!(rows(&h), [""; 0]);
    assert!(h.state().find.is_some());
    assert!(source(&h, "start.md").has_focus());
    press(&mut h, ESCAPE);
    assert!(h.state().find.is_none());
    Ok(())
}

#[test]
fn a_list_out_of_view_takes_no_keys_and_keeps_its_mark() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let text = "line\n".repeat(200);
    let mut h = workspace(temp.path(), "start.md", "", &["One.md", "Two.md"])?;
    set(&mut h, "start.md", &format!("|\n{text}"));
    write(&mut h, "[[");
    press(&mut h, DOWN);
    let marked = rows(&h);
    assert!(marked[1].starts_with('>'), "{marked:?}");
    let scroll = |h: &mut Window, by: f32| {
        let pane = source(h, "start.md").interact_rect;
        let at = pane.right_bottom() - vec2(40., 40.);
        h.input_mut().events.push(Event::PointerMoved(at));
        h.input_mut().events.push(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0., by),
            modifiers: NONE,
        });
        h.run_steps(30);
    };
    scroll(&mut h, -1500.);
    assert_eq!(rows(&h), [""; 0]);
    scroll(&mut h, 3000.);
    assert_eq!(rows(&h), marked);
    scroll(&mut h, -1500.);
    press(&mut h, ENTER);
    assert!(texts(&h)[1].starts_with("[[\n"), "{:?}", &texts(&h)[1][..9]);
    Ok(())
}

fn click(h: &mut Window, at: egui::Pos2) {
    h.input_mut().events.push(Event::PointerMoved(at));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: NONE,
        });
        h.step();
    }
    h.run_steps(3);
}

#[test]
fn a_row_is_taken_with_the_pointer() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let notes: Vec<_> = (100..170).map(|n| format!("Note {n}.md")).collect();
    let notes: Vec<_> = notes.iter().map(String::as_str).collect();
    let mut h = workspace(temp.path(), "start.md", "", &notes)?;
    write(&mut h, "[[n");
    // Beside the rows the list stays, and so does the keyboard.
    let at = h.get_by_label("50 of 70 notes").rect().center();
    click(&mut h, at);
    assert_eq!(rows(&h).len(), 50);
    write(&mut h, "ote 11");
    assert_eq!(rows(&h).len(), 10);
    let at = h.get_by_label("Note 112, Note 112.md").rect().center();
    click(&mut h, at);
    assert_eq!(shown(&h, "start.md"), "[[Note 112]]|");
    assert!(source(&h, "start.md").has_focus());
    write(&mut h, "!");
    assert_eq!(shown(&h, "start.md"), "[[Note 112]]!|");
    Ok(())
}

#[test]
fn a_syllable_being_composed_keeps_its_keys() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = workspace(temp.path(), "start.md", "", &["회의.md", "회사.md"])?;
    write(&mut h, "[[");
    let ime = |event| Event::Ime(event);
    let compose = |text: &str| ime(ImeEvent::Preedit(text.into()));
    frame(&mut h, &[ime(ImeEvent::Enabled), compose("회")]);
    assert_eq!(rows(&h), [">회사", "회의"]);
    // Candidates of the input method are gone through with these.
    frame(&mut h, &[down(DOWN)]);
    assert_eq!(rows(&h), [">회사", "회의"]);
    assert_eq!(texts(&h)[1], "[[회]]");
    frame(&mut h, &[ime(ImeEvent::Commit("회".into())), compose("ㅇ")]);
    // No name has half a syllable. The list waits for the whole.
    assert_eq!(rows(&h), [">회사", "회의"]);
    frame(&mut h, &[compose("의")]);
    assert_eq!(rows(&h), [">회의"]);
    // Enter ends the syllable, and comes with it.
    frame(&mut h, &[ime(ImeEvent::Commit("의".into())), down(ENTER)]);
    assert_eq!(shown(&h, "start.md"), "[[회의]]|");
    Ok(())
}

#[test]
fn a_row_is_pressed_in_the_middle_of_a_syllable() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = workspace(temp.path(), "start.md", "", &["회의.md", "회사.md"])?;
    let row = |h: &Window| h.get_by_label("회의, 회의.md").rect().center();
    write(&mut h, "[[");
    let composed = Event::Ime(ImeEvent::Preedit("회".into()));
    frame(&mut h, &[Event::Ime(ImeEvent::Enabled), composed]);
    let at = row(&h);
    click(&mut h, at);
    assert_eq!(shown(&h, "start.md"), "[[회의]]|");
    // The input method learns of it late, and ends what is gone.
    frame(&mut h, &[Event::Ime(ImeEvent::Commit("회".into()))]);
    assert_eq!(shown(&h, "start.md"), "[[회의]]|");

    set(&mut h, "start.md", "|");
    let mut mac = Mac::new(&h.ctx);
    mac.types(&mut h, &korean("[[회"), 1);
    let at = row(&h);
    mac.click(&mut h, at);
    h.run_steps(3);
    assert_eq!(shown(&h, "start.md"), "[[회의]]|");
    mac.types(&mut h, &korean("가."), 1);
    assert_eq!(shown(&h, "start.md"), "[[회의]]가.|");
    Ok(())
}

#[test]
fn a_korean_name_is_found_as_it_is_typed_on_a_mac() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = workspace(temp.path(), "start.md", "", &["회의.md", "회사.md"])?;
    let mut mac = Mac::new(&h.ctx);
    for at_once in [1, 3] {
        set(&mut h, "start.md", "|");
        mac.types(&mut h, &korean("[[회"), at_once);
        assert_eq!(rows(&h), [">회사", "회의"], "{at_once}");
        mac.types(&mut h, &korean(" "), at_once);
        // winit keeps the Enter that ends a syllable to itself.
        set(&mut h, "start.md", "|");
        mac.types(&mut h, &korean("[[회의\n"), at_once);
        assert_eq!(texts(&h)[1], "[[회의]]", "{at_once}");
        assert_eq!(rows(&h), [">회의"], "{at_once}");
        mac.types(&mut h, &korean("\n"), at_once);
        assert_eq!(shown(&h, "start.md"), "[[회의]]|", "{at_once}");
    }
    // Backspace takes a syllable apart, and the list follows.
    set(&mut h, "start.md", "|");
    mac.types(&mut h, &korean("[[회의⌫⌫"), 1);
    assert_eq!(rows(&h), [">회사", "회의"]);
    Ok(())
}

#[test]
fn the_headings_of_a_note_are_listed_behind_its_name() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = workspace(temp.path(), "start.md", "", &["docs/Plan.md", "C# x.md"])?;
    let plan = "---\ntitle: x\n---\n# Part one\n\n## The *second* part\n\n```\n# code\n```\n\n# a_b *c* [d]\n";
    let folder = h.state().workspace.clone().unwrap();
    fs::write(folder.join("docs/Plan.md"), plan)?;
    set(&mut h, "start.md", "See |\n");
    write(&mut h, "[[plan#");
    headed(&mut h);
    let all = [
        ">Part one (Heading 1)",
        "The second part (Heading 2)",
        "a_b c [d] (Heading 1)",
    ];
    assert_eq!(rows(&h), all);
    write(&mut h, "part");
    assert_eq!(rows(&h), all[..2], "the first begins with it");
    press(&mut h, DOWN);
    press(&mut h, ENTER);
    // The name stays as it was written.
    assert_eq!(shown(&h, "start.md"), "See [[plan#The second part]]|\n");
    assert!(source(&h, "start.md").has_focus());
    press(&mut h, UNDO);
    assert_eq!(shown(&h, "start.md"), "See [[plan#part|]]\n");

    // Another heading takes the place of the old one, and the other text stays.
    for (before, typed, after) in [
        (
            "[[docs/Plan#|Old#x|text]]",
            "a_",
            "[[docs/Plan#a_b c d|text]]",
        ),
        (
            "|a|\n|-|\n|[[Plan#|\\|text]]|",
            "p",
            "|a|\n|-|\n|[[Plan#Part one\\|text]]|",
        ),
    ] {
        // The caret is behind the `#`.
        let at = before.find("#|").unwrap() + 1;
        let text = [&before[..at], &before[at + 1..]].concat();
        h.state_mut().explorer.as_mut().unwrap().documents[1].text = text.into();
        let caret = before[..at].chars().count();
        super::brackets::select(&mut h, "start.md", caret, caret);
        write(&mut h, typed);
        headed(&mut h);
        press(&mut h, ENTER);
        assert_eq!(texts(&h)[1], after);
    }

    // A `#` in the name of a note is one too, and the headings of a note that is gone are none.
    set(&mut h, "start.md", "|");
    write(&mut h, "[[C#");
    assert_eq!(rows(&h), [">C# x"]);
    press(&mut h, ENTER);
    assert_eq!(shown(&h, "start.md"), "[[C# x.md]]|");
    fs::remove_file(folder.join("docs/Plan.md"))?;
    set(&mut h, "start.md", "|");
    write(&mut h, "[[Plan#");
    h.run_steps(30);
    assert_eq!(rows(&h), [""; 0]);
    Ok(())
}

#[test]
fn the_headings_of_the_document_itself_are_listed_and_followed() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = workspace(temp.path(), "start.md", "", &["Other.md"])?;
    let long = "A line.\n\n".repeat(60);
    // Not saved yet.
    set(
        &mut h,
        "start.md",
        &format!("|\n\n# First\n\n{long}# 둘째 Part\n\nBelow it.\n\n{long}"),
    );
    write(&mut h, "[[#");
    headed(&mut h);
    assert_eq!(rows(&h), [">First (Heading 1)", "둘째 Part (Heading 1)"]);
    write(&mut h, "part");
    press(&mut h, ENTER);
    let text = texts(&h)[1].to_owned();
    assert!(
        text.starts_with("[[#둘째 Part]]\n"),
        "{:?}",
        text.lines().next()
    );

    if let Some(field) = h.ctx.memory(|m| m.focused()) {
        h.ctx.memory_mut(|m| m.surrender_focus(field));
    }
    h.state_mut().previews.insert("start.md".into());
    h.run_steps(4);
    h.get_by_label("#둘째 Part").click();
    h.run_steps(30);
    assert_eq!(h.state().error, None);
    let top = h.get_by_label("Below it.").rect().top();
    assert!((0.0..260.0).contains(&top), "it is drawn at {top}");
    Ok(())
}
