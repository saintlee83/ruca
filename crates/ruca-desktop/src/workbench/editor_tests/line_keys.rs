//! The keys that act on whole lines, wherever in them the caret is.
use super::{
    brackets::select,
    find_keys::copied,
    typing::{COMMAND, NONE, Press, SHIFT, UNDO, compose, open, press, set, shown, table},
    word_wrap, *,
};
use crate::shortcuts::{Bound, Chord};

const BELOW: Press = (COMMAND, Key::Enter);
const ABOVE: Press = (COMMAND.plus(SHIFT), Key::Enter);
const INDENT: Press = (COMMAND, Key::CloseBracket);
const OUTDENT: Press = (COMMAND, Key::OpenBracket);
const SELECT: Press = (COMMAND, Key::L);

/// Sends what the system makes of a copy, cut or paste, and tells what is copied then.
fn clip(h: &mut Window, event: Event) -> Option<String> {
    h.input_mut().events.push(event);
    h.step();
    let copied = copied(h);
    h.run_steps(2);
    copied
}

fn read_only(h: &mut Window, on: bool) {
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.documents[1].read_only = on;
}

/// Cmd/Ctrl+L usually shows the right sidebar, as in Orca.
fn give_up_sidebar_key(h: &mut Window) {
    let keys = &mut h.state_mut().settings.shortcuts;
    let sidebar = shortcuts::name(Command::ToggleRightSidebar);
    keys.insert(sidebar, Bound::Many(vec![]));
}

#[test]
fn lines_are_added_and_indented_wherever_the_caret_is() -> io::Result<()> {
    table(
        "code.rs",
        &[
            (BELOW, "  a|b\nc", "  ab\n  |\nc"),
            (BELOW, "fn a|() {\n}", "fn a() {\n    |\n}"),
            (BELOW, "a^b\nc|d", "ab\ncd\n|"),
            (BELOW, "a|b\r\nc", "ab\r\n|\r\nc"),
            (BELOW, "|", "\n|"),
            // The usual keys of a command for panes, which a file has none of.
            (ABOVE, "  a\nb|c\nd", "  a\n  |\nbc\nd"),
            (ABOVE, "  a|b\nc", "|\n  ab\nc"),
            (ABOVE, "a\r\n|b", "a\r\n|\r\nb"),
            (INDENT, "a|b\nc", "    a|b\nc"),
            (INDENT, "|", "    |"),
            (INDENT, "a^b\n\nc|d", "    a^b\n\n    c|d"),
            (OUTDENT, "        a|b\n    c", "    a|b\n    c"),
            (OUTDENT, "    a^b\n    c|d", "a^b\nc|d"),
            (OUTDENT, "a|", "a|"),
        ],
    )?;
    table("Makefile", &[(INDENT, "a:\nb|", "a:\n\tb|")])
}

#[test]
fn a_line_is_copied_cut_and_pasted_without_a_selection() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "code.rs", "")?;
    let line = || Some("  둘\n".to_owned());
    let paste = || Event::Paste("  둘\n".into());

    set(&mut h, "code.rs", "one\n  |둘\nthree");
    let stamp = |h: &Window| {
        h.state().explorer.as_ref().unwrap().documents[1]
            .text
            .stamp()
    };
    let before = stamp(&h);
    assert_eq!(clip(&mut h, Event::Copy), line());
    assert_eq!(shown(&h, "code.rs"), "one\n  |둘\nthree");
    assert_eq!(stamp(&h), before, "nothing changed the text");
    assert_eq!(clip(&mut h, paste()), None);
    assert_eq!(shown(&h, "code.rs"), "one\n  둘\n  |둘\nthree");
    press(&mut h, UNDO);
    assert_eq!(shown(&h, "code.rs"), "one\n  |둘\nthree");

    // Nor does a key that finds nothing to change.
    set(&mut h, "code.rs", "on|e");
    let before = stamp(&h);
    press(&mut h, OUTDENT);
    assert_eq!(shown(&h, "code.rs"), "on|e");
    assert_eq!(stamp(&h), before, "nothing changed the text");

    for (before, copied, after) in [
        ("one\n  둘|\nthree", "  둘\n", "one\n|three"),
        ("one\nt|wo", "two\n", "one|"),
        ("one\r\nt|wo\r\n", "two\n", "one\r\n|"),
        ("on|e", "one\n", "|"),
        ("one\n|\ntwo", "\n", "one\n|two"),
    ] {
        set(&mut h, "code.rs", before);
        assert_eq!(clip(&mut h, Event::Cut).as_deref(), Some(copied));
        assert_eq!(shown(&h, "code.rs"), after);
        press(&mut h, UNDO);
        assert_eq!(shown(&h, "code.rs"), before);
    }

    // The line breaks of the file it comes into, and a last line that has none.
    set(&mut h, "code.rs", "|  둘");
    clip(&mut h, Event::Copy);
    set(&mut h, "code.rs", "one\r\ntw|o");
    clip(&mut h, paste());
    assert_eq!(shown(&h, "code.rs"), "one\r\n  둘\r\ntw|o");
    // Over a selection it is text like any other, and so is another one.
    set(&mut h, "code.rs", "o^n|e");
    clip(&mut h, paste());
    assert_eq!(shown(&h, "code.rs"), "o  둘\n|e");
    set(&mut h, "code.rs", "o|ne");
    clip(&mut h, Event::Paste("two\n".into()));
    assert_eq!(shown(&h, "code.rs"), "otwo\n|ne");
    // The same text, copied as a selection.
    set(&mut h, "code.rs", "^  둘\n|three");
    assert_eq!(clip(&mut h, Event::Copy), line());
    set(&mut h, "code.rs", "o|ne");
    clip(&mut h, paste());
    assert_eq!(shown(&h, "code.rs"), "o  둘\n|ne");

    // A file that cannot be changed is still copied from.
    set(&mut h, "code.rs", "one\n  |둘");
    read_only(&mut h, true);
    for event in [Event::Copy, Event::Cut] {
        assert_eq!(clip(&mut h, event), line());
        assert_eq!(shown(&h, "code.rs"), "one\n  |둘");
    }
    clip(&mut h, paste());
    for keys in [BELOW, ABOVE, INDENT, OUTDENT] {
        press(&mut h, keys);
    }
    assert_eq!(shown(&h, "code.rs"), "one\n  |둘");
    Ok(())
}

#[test]
fn the_keys_wait_for_an_input_method_and_give_way_to_commands() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = open(dir.path(), "code.rs", "")?;
    for keys in [BELOW, ABOVE, INDENT, OUTDENT] {
        set(&mut h, "code.rs", "  |");
        compose(&mut h, "하");
        press(&mut h, keys);
        assert_eq!(texts(&h)[1], "  하", "{keys:?}");
        h.input_mut()
            .events
            .push(Event::Ime(egui::ImeEvent::Commit("한".into())));
        h.run_steps(3);
        assert_eq!(shown(&h, "code.rs"), "  한|", "{keys:?}");
    }

    // As in Orca, this key shows the right sidebar, unless that is given up.
    set(&mut h, "code.rs", "one\nt|wo\nthree\n");
    press(&mut h, SELECT);
    assert!(h.state().right_sidebar_open);
    assert_eq!(shown(&h, "code.rs"), "one\nt|wo\nthree\n");
    give_up_sidebar_key(&mut h);
    for read in [true, false] {
        read_only(&mut h, read);
        for (before, after) in [
            ("one\nt|wo\nthree\n", "one\n^two\n|three\n"),
            ("one\n^two\n|three\n", "one\n^two\nthree\n|"),
            ("o|n^e\ntwo", "^one\n|two"),
            ("one\ntw|o", "one\n^two|"),
        ] {
            set(&mut h, "code.rs", before);
            press(&mut h, SELECT);
            assert_eq!(shown(&h, "code.rs"), after);
        }
    }
    assert!(h.state().right_sidebar_open);

    // A command that was given one of the others has it here, too.
    let toggle = Command::ToggleSidebar;
    let chord = Chord::of(toggle, COMMAND, Key::CloseBracket).unwrap();
    let keys = &mut h.state_mut().settings.shortcuts;
    keys.insert(shortcuts::name(toggle), chord.into());
    let open = h.state().sidebar_open;
    press(&mut h, INDENT);
    assert_ne!(h.state().sidebar_open, open);
    assert_eq!(shown(&h, "code.rs"), "one\n^two|");

    // Find's own field is not the text.
    command(&mut h, Key::F);
    press(&mut h, BELOW);
    assert_ne!(clip(&mut h, Event::Cut).as_deref(), Some("two\n"));
    assert_eq!(texts(&h)[1], "one\ntwo");
    press(&mut h, (NONE, Key::Escape));
    Ok(())
}

#[test]
fn the_view_goes_along_as_lines_are_selected() -> io::Result<()> {
    for wrap in [true, false] {
        let dir = tempfile::tempdir()?;
        let mut h = word_wrap::open(dir.path(), &"line\n".repeat(300), wrap)?;
        give_up_sidebar_key(&mut h);
        select(&mut h, word_wrap::NAME, 0, 0);
        for _ in 0..100 {
            press(&mut h, SELECT);
        }
        h.run_steps(20);
        let selected = shown(&h, word_wrap::NAME);
        assert!(selected.starts_with('^') && selected.find('|') == Some(501));
        // The line behind them is in view.
        let pane = word_wrap::pane(&h);
        assert!(
            pane.y_range()
                .contains(word_wrap::number(&h, 101).center().y)
        );
    }
    Ok(())
}

#[test]
fn a_letter_typed_with_ctrl_and_alt_cuts_no_line() {
    let ctx = egui::Context::default();
    let cut = |keys| egui_winit::clipboard::copy_cut_event(&ctx, Key::X, None, keys, false);
    assert_eq!(cut(COMMAND), Some(Event::Cut));
    assert_eq!(cut(COMMAND | Modifiers::ALT), None);
}
