use super::super::put_back::tests::{Window, thrown, window as open};
use super::*;
use crate::{Tab, sidebar::Prompt};
use egui::{ImeEvent, PointerButton, Rect};
use egui_kittest::kittest::{NodeT, Queryable};
use std::{fs, io};

const NONE: Modifiers = Modifiers::NONE;
const SHIFT: Modifiers = Modifiers::SHIFT;
const COMMAND: Modifiers = Modifiers::COMMAND;

/// The project of the other tests with the files a to j, so its rows are docs, a … j, notes.
fn window(root: &Path) -> io::Result<(Window, PathBuf)> {
    let (mut h, dir, _) = open(root)?;
    for name in 'a'..='j' {
        fs::write(dir.join(name.to_string()), "")?;
    }
    read(&mut h);
    Ok((h, dir))
}

fn read(h: &mut Window) {
    h.state_mut().explorer.as_mut().unwrap().refresh_by_hand();
    crate::tests::tree_read(h);
    h.run_steps(2);
}

fn row(h: &Window, name: &str) -> Option<Rect> {
    let mut rows = h.query_all_by_label(name).map(|node| node.rect());
    // A tab can have the name of a row.
    rows.rfind(|rect| rect.left() > 900.)
}

fn click(h: &mut Window, name: &str, held: Modifiers) {
    let pos = row(h, name).unwrap().center();
    for pressed in [true, false] {
        let input = h.input_mut();
        input.modifiers = held;
        input.events.push(Event::PointerMoved(pos));
        input.events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: held,
        });
        h.step();
    }
    h.input_mut().modifiers = NONE;
    h.run_steps(1);
}

fn press(h: &mut Window, held: Modifiers, keys: &[Key]) {
    for key in keys {
        h.key_press_modifiers(held, *key);
        h.run_steps(1);
    }
    h.run_steps(1);
}

fn picked(h: &Window) -> String {
    let picked = h.state().tree_selection.iter();
    let picked: Vec<_> = picked.map(|path| path.display().to_string()).collect();
    // The same words on Windows.
    picked.join(" ").replace('\\', "/")
}

/// Puts the keys at a row, as a click without opening it.
fn go(h: &mut Window, name: &str) {
    let app = h.state_mut();
    app.tree_selection = vec![name.into()];
    app.tree_anchor = Some(name.into());
    app.tree_keys = true;
    h.run_steps(1);
}

#[test]
fn shift_picks_from_where_the_range_began_and_gives_rows_back() -> io::Result<()> {
    use Key::{ArrowDown as Down, ArrowUp as Up};
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    click(&mut h, "c", NONE);
    press(&mut h, SHIFT, &[Down, Down, Down]);
    assert_eq!(picked(&h), "c d e f");
    press(&mut h, SHIFT, &[Up]);
    assert_eq!(picked(&h), "c d e");
    // Delete asks for just these.
    press(&mut h, NONE, &[Key::Delete]);
    let asked = h.state_mut().prompt.take();
    assert!(matches!(asked, Some(Prompt::TrashMany { paths, .. })
        if paths == ["c", "d", "e"].map(PathBuf::from)));
    h.run_steps(8);
    // Past the row it began at the range goes on to the other side.
    press(&mut h, SHIFT, &[Up, Up, Up]);
    assert_eq!(picked(&h), "b c");
    press(&mut h, SHIFT, &[Key::Home]);
    assert_eq!(picked(&h), "docs a b c");
    press(&mut h, SHIFT, &[Key::End]);
    assert_eq!(picked(&h), "c d e f g h i j notes");
    // A click with Shift moves the same end, and the keys go on from there.
    click(&mut h, "e", SHIFT);
    assert_eq!(picked(&h), "c d e");
    click(&mut h, "a", SHIFT);
    assert_eq!(picked(&h), "a b c");
    press(&mut h, SHIFT, &[Down]);
    assert_eq!(picked(&h), "b c");

    // Command adds rows and ranges, and takes a row away.
    click(&mut h, "f", COMMAND);
    click(&mut h, "h", COMMAND | SHIFT);
    assert_eq!(picked(&h), "b c f g h");
    click(&mut h, "g", COMMAND);
    assert_eq!(picked(&h), "b c f h");
    // The row taken away begins no range; the first that is still picked does.
    click(&mut h, "d", SHIFT);
    assert_eq!(picked(&h), "b c d");

    // Without Shift the next range begins at the row the keys went to.
    press(&mut h, NONE, &[Down]);
    assert_eq!(picked(&h), "e");
    press(&mut h, SHIFT, &[Down]);
    assert_eq!(picked(&h), "e f");
    // Where it began is gone: what is left is picked from the row the keys are at.
    fs::remove_file(dir.join("e"))?;
    read(&mut h);
    press(&mut h, SHIFT, &[Down]);
    assert_eq!(picked(&h), "f g");
    // From a row that is gone the keys go on where it was.
    for (gone, key, now) in [("g", Down, "h"), ("h", Up, "f"), ("f", Down, "i")] {
        fs::remove_file(dir.join(gone))?;
        read(&mut h);
        press(&mut h, NONE, &[key]);
        assert_eq!(picked(&h), now);
    }
    // After a range was deleted that is where its first row was. The tree keeps the keyboard, also
    // when the tab of the open file c closes with it and leaves the workbench empty.
    go(&mut h, "b");
    press(&mut h, SHIFT, &[Down, Down]);
    press(&mut h, NONE, &[Key::Delete]);
    h.get_by_label("Move to trash").click();
    h.run_steps(3);
    thrown(&mut h);
    crate::tests::tree_read(&mut h);
    h.run_steps(8);
    press(&mut h, NONE, &[Down]);
    assert_eq!(picked(&h), "i");
    // Nor does a range outlive the pick it was made with.
    press(&mut h, NONE, &[Key::Escape]);
    click(&mut h, "j", SHIFT);
    assert_eq!(picked(&h), "j");
    Ok(())
}

#[test]
fn keys_held_down_all_count_in_the_order_they_came() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = window(root.path())?;
    let frame = |h: &mut Window, held: Modifiers, keys: &[Key]| {
        h.input_mut().modifiers = held;
        for key in keys {
            h.input_mut().events.push(Event::Key {
                key: *key,
                physical_key: None,
                pressed: true,
                repeat: true,
                modifiers: held,
            });
        }
        h.step();
        h.input_mut().modifiers = NONE;
        h.run_steps(1);
    };
    go(&mut h, "c");
    frame(&mut h, SHIFT, &[Key::ArrowDown; 3]);
    assert_eq!(picked(&h), "c d e f");
    frame(&mut h, NONE, &[Key::End, Key::ArrowUp]);
    assert_eq!(picked(&h), "j");
    // What opens changes the rows, so what comes after it in the frame has nothing to go by.
    frame(&mut h, NONE, &[Key::Home, Key::ArrowRight, Key::ArrowDown]);
    assert_eq!(picked(&h), "docs");
    // With another key held they are not the tree's.
    for held in [COMMAND, Modifiers::ALT, Modifiers::ALT | SHIFT] {
        frame(&mut h, held, &[Key::ArrowDown, Key::End]);
        assert_eq!(picked(&h), "docs", "{held:?}");
    }
    Ok(())
}

#[test]
fn right_goes_into_a_folder_and_left_out_of_it() -> io::Result<()> {
    use Key::{ArrowLeft as Left, ArrowRight as Right};
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    fs::create_dir_all(dir.join("docs/deep"))?;
    fs::write(dir.join("docs/deep/end"), "")?;
    fs::create_dir(dir.join("empty"))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink("docs", dir.join("linked"))?;
    read(&mut h);
    let open = |h: &Window, name: &str| {
        let rows = h.state().explorer.as_ref().unwrap().rows();
        rows.iter()
            .any(|row| row.path == Path::new(name) && row.expanded)
    };
    let press = |h: &mut Window, key: Key| {
        press(h, NONE, &[key]);
        crate::tests::tree_read(h);
    };
    go(&mut h, "docs");
    press(&mut h, Right);
    assert!(open(&h, "docs") && picked(&h) == "docs");
    press(&mut h, Right);
    assert_eq!(picked(&h), "docs/deep");
    press(&mut h, Right);
    press(&mut h, Right);
    assert_eq!(picked(&h), "docs/deep/end");
    // A file has nothing to open.
    press(&mut h, Right);
    assert_eq!(picked(&h), "docs/deep/end");
    press(&mut h, Left);
    assert!(picked(&h) == "docs/deep" && open(&h, "docs/deep"));
    press(&mut h, Left);
    assert!(picked(&h) == "docs/deep" && !open(&h, "docs/deep"));
    press(&mut h, Left);
    assert!(picked(&h) == "docs" && open(&h, "docs"));
    press(&mut h, Left);
    press(&mut h, Left);
    assert!(picked(&h) == "docs" && !open(&h, "docs"));
    // There is no row in an empty folder; the next one is not in it.
    go(&mut h, "empty");
    press(&mut h, Right);
    press(&mut h, Right);
    assert!(open(&h, "empty") && picked(&h) == "empty");
    #[cfg(unix)]
    {
        h.state_mut().settings.follow_symlinks = true;
        read(&mut h);
        go(&mut h, "linked");
        press(&mut h, Right);
        press(&mut h, Right);
        assert_eq!(picked(&h), "linked/deep");
        press(&mut h, Left);
        assert_eq!(picked(&h), "linked");
    }
    // While the tree is read, a key waits for the row of what was just pasted, but not for one
    // that is gone.
    for (scroll, then) in [(Some("late".into()), "late"), (None, "docs")] {
        go(&mut h, "late");
        crate::tests::tree_read(&mut h);
        let app = h.state_mut();
        app.tree_scroll = scroll;
        app.explorer.as_mut().unwrap().refresh();
        h.key_press(Key::Home);
        h.step();
        assert_eq!(picked(&h), then);
    }
    Ok(())
}

#[test]
fn a_long_tree_draws_only_the_rows_in_view_and_the_keys_reach_its_ends() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    for folder in ["docs", "more"] {
        fs::create_dir_all(dir.join(folder))?;
        for n in 0..500 {
            fs::write(dir.join(folder).join(format!("{folder}-{n:03}")), "")?;
        }
    }
    read(&mut h);
    for folder in ["docs", "more"] {
        let tree = h.state_mut().explorer.as_mut().unwrap();
        tree.toggle(Path::new(folder));
    }
    crate::tests::tree_read(&mut h);
    h.run_steps(2);
    let drawn = |h: &Window| {
        let labels = h.root().children_recursive();
        let labels = labels.filter_map(|node| node.accesskit_node().label());
        let rows = labels.filter(|name| name.starts_with("docs-") || name.starts_with("more-"));
        rows.count()
    };
    let shown = drawn(&h);
    assert!((10..40).contains(&shown), "{shown}");
    let in_view = |h: &Window, name: &str| {
        let at = row(h, name).filter(|at| at.top() > 60. && at.bottom() < 795.);
        assert!(at.is_some(), "{name} is not in view");
    };
    // Without a row to go from, the keys begin at the end they come from.
    h.state_mut().tree_keys = true;
    press(&mut h, NONE, &[Key::ArrowUp]);
    assert_eq!(picked(&h), "notes");
    h.run_steps(20);
    in_view(&h, "notes");
    assert!(row(&h, "docs").is_none() && drawn(&h) < 40);
    press(&mut h, NONE, &[Key::Home]);
    h.run_steps(20);
    assert_eq!(picked(&h), "docs");
    in_view(&h, "docs");
    // A page is what is in view, so nothing is passed over.
    press(&mut h, NONE, &[Key::PageDown]);
    h.run_steps(20);
    let page = picked(&h);
    let page: usize = page.rsplit('-').next().unwrap().parse().unwrap();
    assert!(
        (shown - 6..=shown).contains(&(page + 1)),
        "{page} of {shown}"
    );
    in_view(&h, &format!("docs-{page:03}"));
    press(&mut h, SHIFT, &[Key::PageDown, Key::PageDown, Key::PageUp]);
    assert_eq!(h.state().tree_selection.len(), page + 2);
    press(&mut h, NONE, &[Key::PageUp, Key::PageUp, Key::PageUp]);
    assert_eq!(picked(&h), "docs");
    press(&mut h, SHIFT, &[Key::End]);
    h.run_steps(20);
    assert_eq!(h.state().tree_selection.len(), 2 * 501 + 1 + 11);

    // A rename goes on while its row is scrolled away, or moved off by what comes in above.
    go(&mut h, "docs/docs-499");
    h.state_mut().tree_scroll = Some("docs/docs-499".into());
    h.run_steps(20);
    press(&mut h, NONE, &[Key::Enter]);
    h.input_mut().events.push(Event::Text("typed".into()));
    h.run_steps(2);
    h.state_mut().tree_scroll = Some("notes".into());
    h.run_steps(20);
    in_view(&h, "notes");
    assert!(h.get_by_label("File name").rect().bottom() < 60.);
    h.input_mut().events.push(Event::Text(" on".into()));
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(dir.join("docs/typed on").is_file());
    Ok(())
}

#[test]
fn a_double_click_keeps_the_preview_tab_and_the_rows_stay_under_the_pointer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    for n in 0..60 {
        fs::write(dir.join(format!("k{n:02}")), "")?;
    }
    read(&mut h);
    h.state_mut().settings.preview_tabs = true;
    let preview = |h: &Window| {
        let app = h.state();
        app.benches[app.workspace.as_ref().unwrap()].preview.clone()
    };
    let tabs = |h: &Window| {
        let app = h.state();
        let tabs = &app.benches[app.workspace.as_ref().unwrap()];
        let files = tabs.list.iter().filter(|tab| matches!(tab, Tab::File(_)));
        files.count()
    };
    // Near the lower edge, where showing the row in the middle would move it.
    let at = row(&h, "k10").unwrap();
    click(&mut h, "k10", NONE);
    h.run_steps(20);
    assert_eq!(preview(&h).as_deref(), Some(Path::new("k10")));
    assert_eq!(row(&h, "k10"), Some(at));
    // Two single clicks are no double click.
    click(&mut h, "k10", NONE);
    h.run_steps(20);
    assert!(preview(&h).is_some());
    let double = |h: &mut Window, name: &str, held: Modifiers| {
        let pos = row(h, name).unwrap().center();
        h.input_mut().modifiers = held;
        h.input_mut().events.push(Event::PointerMoved(pos));
        for _ in 0..2 {
            for pressed in [true, false] {
                h.input_mut().events.push(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: held,
                });
            }
            h.step();
        }
        h.input_mut().modifiers = NONE;
        h.run_steps(20);
    };
    double(&mut h, "k09", NONE);
    assert!(preview(&h).is_none() && tabs(&h) == 1);
    click(&mut h, "k08", NONE);
    assert!(preview(&h).is_some() && tabs(&h) == 2);
    // Only selecting opens and keeps nothing.
    double(&mut h, "k08", COMMAND);
    assert!(preview(&h).is_some());
    double(&mut h, "docs", NONE);
    crate::tests::tree_read(&mut h);
    assert!(tabs(&h) == 2 && h.state().error.is_none());
    Ok(())
}

#[test]
fn a_rename_begins_with_the_name_without_its_extension_selected() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    for name in [
        ".gitignore",
        "archive.tar.gz",
        "plain",
        "두 번째.md",
        // Windows drops the dot at the end.
        #[cfg(unix)]
        "dot.",
    ] {
        fs::write(dir.join(name), "")?;
    }
    fs::create_dir(dir.join("v1.2"))?;
    h.state_mut().settings.show_dotfiles = true;
    read(&mut h);
    for (name, now) in [
        ("archive.tar.gz", "x.gz"),
        (".gitignore", "x"),
        ("plain", "x"),
        ("두 번째.md", "x.md"),
        #[cfg(unix)]
        ("dot.", "x."),
        ("v1.2", "x.2"),
    ] {
        go(&mut h, name);
        press(&mut h, NONE, &[Key::Enter]);
        h.get_by_label("File name");
        h.input_mut().events.push(Event::Text("x".into()));
        h.run_steps(2);
        // The selection is made once: typing goes on behind what was typed.
        h.input_mut().events.push(Event::Text("y".into()));
        h.run_steps(2);
        let typed = h.state().renaming_entry.as_ref().map(|(_, typed)| typed);
        assert_eq!(typed, Some(&now.replacen('x', "xy", 1)), "{name}");
        // No key of the field is one of the tree's.
        press(&mut h, SHIFT, &[Key::Home]);
        press(&mut h, NONE, &[Key::End, Key::PageDown, Key::Delete]);
        assert!(picked(&h) == name && h.state().prompt.is_none());
        press(&mut h, NONE, &[Key::Escape]);
        assert!(h.state().renaming_entry.is_none() && dir.join(name).exists());
        h.run_steps(4);
    }

    // So it does in the header of an open file.
    h.state_mut().next = Some(Navigation::File("archive.tar.gz".into()));
    h.run_steps(8);
    h.state_mut().header_rename = Some("archive.tar.gz".into());
    h.run_steps(2);
    h.input_mut().events.push(Event::Text("x".into()));
    h.run_steps(2);
    assert_eq!(h.state().header_rename.as_deref(), Some("x.gz"));
    press(&mut h, NONE, &[Key::Escape]);
    h.run_steps(4);

    // Hangul is composed in place of the selected part, and the extension stays.
    go(&mut h, "두 번째.md");
    press(&mut h, NONE, &[Key::Enter]);
    for event in [
        ImeEvent::Enabled,
        ImeEvent::Preedit("ㅎ".into()),
        ImeEvent::Preedit("하".into()),
        ImeEvent::Preedit("한".into()),
        ImeEvent::Commit("한".into()),
        ImeEvent::Preedit("글".into()),
        ImeEvent::Commit("글".into()),
    ] {
        h.input_mut().events.push(Event::Ime(event));
        h.step();
    }
    press(&mut h, NONE, &[Key::Enter]);
    h.run_steps(3);
    assert!(dir.join("한글.md").is_file() && !dir.join("두 번째.md").exists());
    Ok(())
}

#[test]
fn the_keys_belong_to_the_tree_only_while_nothing_else_has_the_keyboard() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    click(&mut h, "c", NONE);
    // A dialog, and a field in the workbench beside the tree.
    let workspace = h.state().workspace.clone().unwrap();
    h.state_mut().prompt = Some(Prompt::Rename {
        workspace,
        path: "c".into(),
        name: "c".into(),
    });
    h.run_steps(3);
    press(&mut h, SHIFT, &[Key::End, Key::ArrowDown]);
    assert_eq!(picked(&h), "c");
    h.state_mut().prompt = None;
    h.run_steps(8);
    h.state_mut().search.focus_query();
    h.run_steps(3);
    press(&mut h, SHIFT, &[Key::End, Key::PageDown]);
    assert_eq!(picked(&h), "c");
    h.state_mut().search.dismiss();
    h.run_steps(3);

    // The keys of Delete workspace are not Delete's, and it goes on to the workbench.
    go(&mut h, "c");
    press(&mut h, COMMAND | SHIFT, &[Key::Backspace]);
    let asked = h.state().prompt.as_ref();
    assert!(!matches!(
        asked,
        Some(Prompt::Trash { .. } | Prompt::TrashMany { .. })
    ));
    h.state_mut().prompt = None;
    h.run_steps(8);
    assert!(dir.join("c").exists());
    Ok(())
}
