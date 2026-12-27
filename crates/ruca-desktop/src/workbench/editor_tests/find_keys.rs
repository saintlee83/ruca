//! Find, Replace, Word Wrap and Copy Context by their keys, and the lines the gutter copies.
use super::{
    brackets::select,
    changes_mode, preview_find,
    word_wrap::{NAME, number, open},
    *,
};
use crate::shortcuts::Chord;

/// What Option+Z types beside its key press, or Alt+Z elsewhere.
const WRITES: &str = if cfg!(target_os = "macos") { "Ω" } else { "z" };
const COPY: (Modifiers, Key) = (Modifiers::COMMAND.plus(Modifiers::ALT), Key::C);
const REPLACE: (Modifiers, Key) = if cfg!(target_os = "macos") {
    (Modifiers::COMMAND.plus(Modifiers::ALT), Key::F)
} else {
    (Modifiers::COMMAND, Key::H)
};

/// Presses a key that types `text`, and tells what that copied.
fn press(h: &mut Window, (modifiers, key): (Modifiers, Key), text: &str) -> Option<String> {
    let event = |pressed| Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    };
    h.input_mut().events.push(event(true));
    if !text.is_empty() {
        h.input_mut().events.push(Event::Text(text.into()));
    }
    h.step();
    let copied = copied(h);
    h.input_mut().events.push(event(false));
    h.run_steps(3);
    copied
}

pub(super) fn copied(h: &Window) -> Option<String> {
    let commands = &h.output().platform_output.commands;
    commands.iter().find_map(|command| match command {
        egui::OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    })
}

fn f3(h: &mut Window, back: bool) {
    let modifiers = if back {
        Modifiers::SHIFT
    } else {
        Modifiers::NONE
    };
    press(h, (modifiers, Key::F3), "");
}

fn selected(h: &Window) -> std::ops::Range<usize> {
    let state = egui::TextEdit::load_state(&h.ctx, source(h, NAME).id).unwrap();
    state.cursor.char_range().unwrap().as_sorted_char_range()
}

/// Gives the text the keyboard, and leaves its cursor where it is.
fn write_in(h: &mut Window) {
    let id = source(h, NAME).id;
    h.ctx.memory_mut(|m| m.request_focus(id));
}

fn query(h: &Window) -> &str {
    &h.state().find.as_ref().unwrap().query
}

fn text(h: &Window) -> &str {
    texts(h)[1]
}

#[test]
fn find_takes_what_is_selected_in_one_line() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "one two\none [x] one\n포트 :80\n", true)?;
    select(&mut h, NAME, 8, 11);
    command(&mut h, Key::F);
    assert_eq!(query(&h), "one");
    h.get_by_label("2 of 3");
    // It is all selected, for something else to be typed over it. That is no selection of the
    // text, which the same key would take again.
    command(&mut h, Key::F);
    type_text(&mut h, "tw");
    command(&mut h, Key::F);
    assert_eq!(query(&h), "tw");

    // More than a line is not what one looks for.
    write_in(&mut h);
    select(&mut h, NAME, 4, 11);
    command(&mut h, Key::F);
    assert_eq!(query(&h), "tw");
    // A regular expression finds the same text, and a line's number is one only when typed.
    h.state_mut().find.as_mut().unwrap().regex = true;
    write_in(&mut h);
    select(&mut h, NAME, 12, 15);
    command(&mut h, Key::F);
    assert_eq!(query(&h), r"\[x\]");
    h.get_by_label("1 of 1");
    h.state_mut().find.as_mut().unwrap().regex = false;
    write_in(&mut h);
    select(&mut h, NAME, 23, 26);
    command(&mut h, Key::F);
    assert_eq!(query(&h), ":80");
    h.get_by_label("1 of 1");

    // The bar opens again with it. A syllable that is composed is selected, too, but not taken.
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.state().find.is_none() && source(&h, NAME).has_focus());
    use egui::ImeEvent::{Enabled, Preedit};
    for event in [Enabled, Preedit("ㅎ".into())] {
        h.input_mut().events.push(Event::Ime(event));
    }
    h.run_steps(2);
    command(&mut h, Key::F);
    assert_eq!(query(&h), ":80");
    Ok(())
}

#[test]
fn the_keys_step_from_the_cursor_with_the_bar_open_or_closed() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "one 1\none 2\none 3\none 4\n", true)?;
    // Nothing to look for yet: it is asked for.
    select(&mut h, NAME, 6, 6);
    f3(&mut h, false);
    assert_eq!(query(&h), "");
    type_text(&mut h, "one");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.state().find.is_none());

    // The text keeps the keyboard, and the bar shows where one is.
    f3(&mut h, false);
    assert_eq!(selected(&h), 6..9);
    assert!(source(&h, NAME).has_focus());
    h.get_by_label("2 of 4");
    f3(&mut h, false);
    assert_eq!(selected(&h), 12..15);
    // Two presses in one frame are two steps.
    let press_f3 = Event::Key {
        key: Key::F3,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    h.input_mut().events.extend([press_f3.clone(), press_f3]);
    h.run_steps(3);
    assert_eq!(selected(&h), 0..3);
    f3(&mut h, true);
    assert_eq!(selected(&h), 18..21);
    // From where the cursor is put meanwhile, not from the match before.
    select(&mut h, NAME, 10, 10);
    h.get_by_label("4 found");
    f3(&mut h, true);
    assert_eq!(selected(&h), 6..9);

    // Also with the keyboard in the bar, which keeps it.
    command(&mut h, Key::F);
    f3(&mut h, false);
    assert_eq!(selected(&h), 12..15);
    assert!(!source(&h, NAME).has_focus());
    // The selection is looked for when nothing was before, here in the other file.
    h.key_press(Key::Escape);
    h.run_steps(3);
    click_source(&mut h, "left.txt");
    assert!(h.state().find.is_none());
    select(&mut h, "left.txt", 0, 2);
    f3(&mut h, false);
    assert_eq!(query(&h), "id");
    assert_eq!(selected(&h), 12..15);
    assert!(!h.state().has_edits());
    Ok(())
}

#[test]
fn keys_a_command_has_are_not_the_search_s() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "one one one", true)?;
    let next = (Modifiers::COMMAND, Key::G);
    let previous = (Modifiers::COMMAND | Modifiers::SHIFT, Key::G);
    select(&mut h, NAME, 0, 3);
    if cfg!(target_os = "macos") {
        press(&mut h, next, "");
        assert_eq!(selected(&h), 4..7);
        // It is the search's only while that is open. Otherwise it shows Source Control.
        press(&mut h, previous, "");
        assert_eq!(selected(&h), 0..3);
        h.key_press(Key::Escape);
        h.run_steps(3);
        press(&mut h, previous, "");
        assert!(h.state().find.is_none());
        assert_eq!(selected(&h), 0..3);
    } else {
        press(&mut h, next, "");
        assert!(h.state_mut().quick_open.take().is_some());
        h.run_steps(3);
        write_in(&mut h);
        h.run_steps(2);
    }
    let sidebar = Command::ToggleSidebar;
    let chord = Chord::of(sidebar, Modifiers::NONE, Key::F3).unwrap();
    let keys = &mut h.state_mut().settings.shortcuts;
    keys.insert(shortcuts::name(sidebar), chord.into());
    f3(&mut h, false);
    assert!(h.state().sidebar_open && h.state().find.is_none());
    assert_eq!(selected(&h), 0..3);
    f3(&mut h, true);
    assert_eq!(selected(&h), 8..11);
    Ok(())
}

#[test]
fn a_field_or_dialog_in_front_keeps_the_keys_of_the_editor() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "one one", true)?;
    select(&mut h, NAME, 0, 3);
    let wrap = (Modifiers::ALT, Key::Z);
    let all = |h: &mut Window| {
        press(h, wrap, WRITES);
        f3(h, false);
        press(h, REPLACE, "");
        assert_eq!(press(h, COPY, ""), None);
        assert!(h.state().settings.word_wrap && h.state().find.is_none());
        assert_eq!((text(h), selected(h)), ("one one", 0..3));
    };
    h.state_mut().palette = Some(String::new());
    h.run_steps(3);
    all(&mut h);
    assert_eq!(h.state().palette.as_deref(), Some(WRITES));
    h.state_mut().palette = None;
    h.run_steps(3);
    // The Explorer's field.
    press(&mut h, (Modifiers::COMMAND | Modifiers::SHIFT, Key::F), "");
    assert!(h.state().search.owns_focus(&h.ctx));
    let before = h.state().search.draft.query.clone();
    all(&mut h);
    assert_ne!(h.state().search.draft.query, before);
    Ok(())
}

#[test]
fn option_z_wraps_lines_and_writes_nothing() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "one", true)?;
    let wrap = (Modifiers::ALT, Key::Z);
    // Held down, it is one press.
    let held_down = Event::Key {
        key: Key::Z,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::ALT,
    };
    for _ in 0..3 {
        let events = [held_down.clone(), Event::Text(WRITES.into())];
        h.input_mut().events.extend(events);
        h.step();
    }
    assert!(!h.state().settings.word_wrap);
    press(&mut h, wrap, WRITES);
    // egui took it for one more repeat, as the key was never let go.
    press(&mut h, wrap, WRITES);
    assert!(h.state().settings.word_wrap);
    // In a preview there is nothing to wrap, and in the bar it is as in the text.
    command(&mut h, Key::F);
    press(&mut h, wrap, WRITES);
    assert!(!h.state().settings.word_wrap);
    assert_eq!((query(&h), text(&h)), ("", "one"));
    // What an input method composes gets its keys itself.
    h.key_press(Key::Escape);
    h.run_steps(3);
    use egui::ImeEvent::{Enabled, Preedit};
    for event in [Enabled, Preedit("ㅎ".into())] {
        h.input_mut().events.push(Event::Ime(event));
    }
    h.run_steps(2);
    press(&mut h, wrap, "");
    assert!(!h.state().settings.word_wrap);
    assert!(!h.state().settings.diff_word_wrap);
    Ok(())
}

#[test]
fn in_a_comparison_the_key_wraps_the_lines_of_diffs() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = changes_mode::fixture(dir.path())?;
    let wrap = (Modifiers::ALT, Key::Z);
    let wraps = |h: &Window| {
        (
            h.state().settings.word_wrap,
            h.state().settings.diff_word_wrap,
        )
    };
    click_source(&mut h, "right.txt");
    let root = h.state().workspace.clone().unwrap();
    let tabs = h.state_mut().benches.get_mut(&root).unwrap();
    crate::workbench::changes_mode::switch(tabs, Path::new("right.txt"), true);
    h.run_steps(3);
    let before = wraps(&h);
    press(&mut h, wrap, WRITES);
    assert_eq!(wraps(&h), (before.0, !before.1));
    // A diff in a tab of its own, which has no text field.
    h.state_mut()
        .benches
        .get_mut(&root)
        .unwrap()
        .reveal(Tab::Changes);
    h.run_steps(4);
    h.ctx.memory_mut(|m| m.stop_text_input());
    h.run_steps(1);
    press(&mut h, wrap, WRITES);
    assert_eq!(wraps(&h), before);
    assert_eq!(texts(&h)[1], "disk only\n");
    Ok(())
}

#[test]
fn each_replacement_is_undone_by_one_step() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let code = "one 둘 one 둘 one";
    let mut h = open(dir.path(), code, true)?;
    // With nothing to look for, the query is asked for first.
    press(&mut h, REPLACE, "");
    type_text(&mut h, "on");
    assert_eq!(query(&h), "on");
    h.key_press(Key::Escape);
    h.run_steps(3);
    select(&mut h, NAME, 0, 3);
    press(&mut h, REPLACE, "");
    type_text(&mut h, "1");
    let find = h.state().find.as_ref().unwrap();
    assert_eq!(
        (find.query.as_str(), find.replacement.as_str()),
        ("one", "1")
    );
    for (after, next) in [("1 둘 one 둘 one", 4..7), ("1 둘 1 둘 one", 8..11)] {
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert_eq!((text(&h), selected(&h)), (after, next));
    }
    h.key_press(Key::Escape);
    h.run_steps(3);
    command(&mut h, Key::Z);
    assert_eq!(text(&h), "1 둘 one 둘 one");
    command(&mut h, Key::Z);
    assert_eq!((text(&h), selected(&h)), (code, 0..3));

    command(&mut h, Key::F);
    h.get_by_role_and_label(Role::Button, "Replace all").click();
    h.run_steps(3);
    assert_eq!(text(&h), "1 둘 1 둘 1");
    h.key_press(Key::Escape);
    h.run_steps(3);
    command(&mut h, Key::Z);
    assert_eq!(text(&h), code);
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    h.run_steps(2);
    assert_eq!(text(&h), "1 둘 1 둘 1");
    Ok(())
}

#[test]
fn a_line_break_of_two_characters_can_be_replaced_by_half() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    // The editor keeps a `\r` only in a file with several kinds of line breaks.
    let mut h = open(dir.path(), "a\r\nb\n", true)?;
    command(&mut h, Key::F);
    type_text(&mut h, "\\n");
    let find = h.state_mut().find.as_mut().unwrap();
    (find.regex, find.replacement) = (true, "\n\n".into());
    h.run_steps(2);
    // The first press only shows it.
    for after in ["a\r\nb\n", "a\r\n\nb\n", "a\r\n\nb\n\n"] {
        h.get_by_role_and_label(Role::Button, "Replace").click();
        h.run_steps(3);
        assert_eq!(text(&h), after);
    }
    Ok(())
}

#[test]
fn what_was_typed_before_a_key_goes_in_first() -> io::Result<()> {
    use egui::ImeEvent::{Commit, Enabled, Preedit};
    let begin = |h: &mut Window| {
        for event in [Enabled, Preedit("한".into())] {
            h.input_mut().events.push(Event::Ime(event));
        }
        h.run_steps(2);
    };
    // Outside macOS the key arrives together with the syllable it ends.
    let end = || {
        vec![
            Event::Ime(Preedit(String::new())),
            Event::Ime(Commit("한".into())),
        ]
    };
    let press = |h: &mut Window, before: Vec<Event>, (modifiers, key)| {
        h.input_mut().events.extend(before);
        for pressed in [true, false] {
            h.input_mut().events.push(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            });
            for _ in 0..3 {
                h.step();
                assert_eq!(copied(h), None);
            }
        }
    };
    for key in [(Modifiers::COMMAND, Key::F), REPLACE, COPY] {
        let dir = tempfile::tempdir()?;
        let mut h = open(dir.path(), "one", true)?;
        select(&mut h, NAME, 3, 3);
        begin(&mut h);
        press(&mut h, end(), key);
        assert_eq!(text(&h), "one한");
        if key != COPY {
            assert_eq!(query(&h), "");
        }
    }
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "one one", true)?;
    command(&mut h, Key::F);
    begin(&mut h);
    press(&mut h, end(), REPLACE);
    assert_eq!(query(&h), "한");
    command(&mut h, Key::F);
    press(&mut h, vec![Event::Text("on".into())], REPLACE);
    command(&mut h, Key::F);
    h.key_press(Key::End);
    h.run_steps(2);
    press(&mut h, vec![Event::Text("e".into())], REPLACE);
    assert_eq!(query(&h), "one");
    assert_eq!(h.state().find.as_ref().unwrap().replacement, "");
    type_text(&mut h, "1");
    assert_eq!(h.state().find.as_ref().unwrap().replacement, "1");

    // The matches move by what is typed.
    write_in(&mut h);
    select(&mut h, NAME, 0, 0);
    h.input_mut().events.push(Event::Text("x".into()));
    f3(&mut h, false);
    assert_eq!((text(&h), selected(&h)), ("xone one", 1..4));
    Ok(())
}

#[test]
fn nothing_but_a_selected_match_is_replaced() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "one one", true)?;
    select(&mut h, NAME, 0, 3);
    press(&mut h, REPLACE, "");
    // By itself: the text stays as it was saved.
    type_text(&mut h, "one");
    h.get_by_role_and_label(Role::Button, "Replace all").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Replace").click();
    h.run_steps(3);
    assert!(!h.state().has_edits());
    assert_eq!(selected(&h), 4..7);
    // Another program wrote the file, and something else is there now.
    h.state_mut().find.as_mut().unwrap().replacement = "1".into();
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.documents[1].text = "one two".into();
    h.get_by_role_and_label(Role::Button, "Replace").click();
    h.run_steps(3);
    assert_eq!((text(&h), selected(&h)), ("one two", 0..3));

    // A file opened anyway can be searched, and no more.
    h.key_press(Key::Escape);
    h.run_steps(3);
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.documents[1].read_only = true;
    press(&mut h, REPLACE, "");
    assert!(h.state().find.is_none());
    f3(&mut h, false);
    assert_eq!(query(&h), "one");
    assert_eq!(text(&h), "one two");
    Ok(())
}

#[test]
fn copy_context_takes_the_text_as_it_is_in_the_editor() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "fn a() {}\r\nfn b() {}", true)?;
    // It reaches the window as a key press, and not as the Copy command.
    let (modifiers, key) = COPY;
    assert_eq!(
        egui_winit::clipboard::copy_cut_event(&h.ctx, key, None, modifiers, false),
        None
    );
    assert_eq!(press(&mut h, COPY, ""), None);
    h.get_by_label("Select the code to copy first.");
    select(&mut h, NAME, 0, 0);
    type_text(&mut h, "// new\n");
    select(&mut h, NAME, 7, 26);
    let context = "File: code.rs\nLines: 2-3\n\n```rs\nfn a() {}\nfn b() {}\n```";
    assert_eq!(press(&mut h, COPY, "").as_deref(), Some(context));
    // Also from the bar, whose own text is not meant.
    command(&mut h, Key::F);
    assert_eq!(press(&mut h, COPY, "").as_deref(), Some(context));
    assert_eq!(text(&h), "// new\nfn a() {}\nfn b() {}");
    Ok(())
}

#[test]
fn the_gutter_copies_all_selected_lines() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "1\n2\n3\n4\n5\n", true)?;
    // From the middle of line 2 to the beginning of line 5.
    select(&mut h, NAME, 3, 8);
    let choose = |h: &mut Window, line, label: &str| {
        let pointer = |h: &mut Window, pos, button, pressed| {
            h.input_mut().events.push(Event::PointerMoved(pos));
            h.input_mut().events.push(Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Default::default(),
            });
            h.step();
        };
        let at = number(h, line).center();
        for pressed in [true, false] {
            pointer(h, at, egui::PointerButton::Secondary, pressed);
        }
        h.run_steps(3);
        let row = h.get_by_label(label).rect().center();
        pointer(h, row, egui::PointerButton::Primary, true);
        pointer(h, row, egui::PointerButton::Primary, false);
    };
    for (line, label, wanted) in [
        (3, "Copy Rel. Path to Lines 2-4", "code.rs:2-4"),
        (4, "Copy Rel. Path to Lines 2-4", "code.rs:2-4"),
        (5, "Copy Rel. Path to Line", "code.rs:5"),
    ] {
        choose(&mut h, line, label);
        assert_eq!(copied(&h).as_deref(), Some(wanted));
        h.run_steps(3);
        assert_eq!(selected(&h), 3..8);
    }

    // Git looks for the address meanwhile. Who may log in is no part of it.
    let git = |args: &[&str]| changes_mode::git(&dir.path().join("project"), args);
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "first"]);
    let origin = "https://me:secret@github.com/owner/repo.git";
    git(&["remote", "add", "origin", origin]);
    git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let page = format!(
        "https://github.com/owner/repo/blob/{}/code.rs#L2-L4",
        git(&["rev-parse", "HEAD"])
    );
    choose(&mut h, 3, "Copy Remote URL");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while copied(&h).is_none() {
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.step();
    }
    assert_eq!(copied(&h), Some(page));
    Ok(())
}

#[test]
fn a_remote_address_leads_to_what_was_pushed() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let git = |args: &[&str]| changes_mode::git(dir.path(), args);
    let page = || crate::workbench::remote_url(dir.path(), "src/a b.rs", &(3..=5));
    assert!(page().is_err());
    git(&["init", "-q", "-b", "trunk"]);
    git(&["commit", "-q", "--allow-empty", "-m", "first"]);
    assert!(page().is_err());
    let origin = "https://me:secret@github.com/owner/repo.git";
    git(&["remote", "add", "origin", origin]);
    assert!(page().is_err());
    git(&["update-ref", "refs/remotes/origin/fix/keys", "HEAD"]);
    git(&["branch", "-q", "--set-upstream-to=origin/fix/keys"]);
    let at = |server: &str, reference: &str| {
        format!("https://{server}/owner/repo/blob/{reference}/src/a%20b.rs#L3-L5")
    };
    let pushed = git(&["rev-parse", "HEAD"]);
    assert_eq!(page()?, at("github.com", &pushed));
    git(&["commit", "-q", "--allow-empty", "-m", "second"]);
    assert_eq!(page()?, at("github.com", "fix%2Fkeys"));
    // A server that Ruca does not know is not asked what it has.
    let origin = "https://me:secret@git.example.invalid/owner/repo.git";
    git(&["remote", "set-url", "origin", origin]);
    let commit = git(&["rev-parse", "HEAD"]);
    assert_eq!(page()?, at("git.example.invalid", &commit));
    if cfg!(not(target_os = "linux")) {
        // The page has the name that Git has, and the disk finds the file in any letter case.
        fs::create_dir(dir.path().join("src"))?;
        fs::write(dir.path().join("src/a b.rs"), "")?;
        git(&["add", "."]);
        let named = crate::workbench::remote_url(dir.path(), "SRC/A B.rs", &(3..=5))?;
        assert_eq!(named, page()?);
    }
    Ok(())
}

#[test]
fn the_keys_of_the_source_beside_a_preview_that_has_the_keyboard() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = split(
        dir.path(),
        [("left.txt", "idle"), ("note.md", "one one")],
        false,
    )?;
    click_source(&mut h, "note.md");
    select(&mut h, "note.md", 0, 3);
    h.state_mut().side_previews.insert("note.md".into());
    h.run_steps(3);
    let id = editor_view::id(h.state().workspace.as_ref().unwrap(), Path::new("note.md"));
    let body = crate::workbench::preview_find::body(id);
    h.ctx.memory_mut(|m| m.request_focus(body));
    h.run_steps(2);
    // What is selected in the source is not shown there now.
    assert_eq!(press(&mut h, COPY, ""), None);
    press(&mut h, REPLACE, "");
    assert_eq!(query(&h), "one");
    type_text(&mut h, "1");
    assert_eq!(h.state().find.as_ref().unwrap().replacement, "1");
    Ok(())
}

#[test]
fn the_keys_step_in_an_open_preview_search_only() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let note = "# Needle\n\nneedle and needle\n";
    let mut h = split(dir.path(), [("left.txt", "idle"), ("note.md", note)], false)?;
    click_source(&mut h, "note.md");
    preview_find::toggle(&mut h);
    f3(&mut h, false);
    press(&mut h, REPLACE, "");
    press(&mut h, (Modifiers::ALT, Key::Z), "");
    assert_eq!(press(&mut h, COPY, ""), None);
    assert!(h.state().find.is_none() && h.state().settings.word_wrap);
    preview_find::text_query(&mut h, "needle");
    h.get_by_label("1/3");
    f3(&mut h, false);
    h.get_by_label("2/3");
    f3(&mut h, true);
    f3(&mut h, true);
    h.get_by_label("3/3");
    assert!(h.state().find.is_none());
    Ok(())
}
