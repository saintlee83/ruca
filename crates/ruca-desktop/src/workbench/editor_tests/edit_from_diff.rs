//! From a line of the Changes page, or of a file's own diff, to the same line in the editor.
use super::{
    changes_mode::{git, wait},
    *,
};
use crate::review::file::{Mode, Request, Source, Target};
use std::time::Duration;

fn window(root: &Path, files: &[(&str, &str, &str)]) -> io::Result<(Window, PathBuf)> {
    let project = root.join("project");
    fs::create_dir_all(&project)?;
    git(&project, &["init", "-q", "-b", "main"]);
    for (name, committed, _) in files {
        fs::write(project.join(name), committed)?;
    }
    git(&project, &["add", "."]);
    git(&project, &["commit", "-qm", "base"]);
    for (name, _, now) in files {
        fs::write(project.join(name), now)?;
    }
    let store = ruca_workspace::Store::new(root.join("state"));
    store.add(&project)?;
    let mut app = Desktop::new(store)?;
    let path = app.workspace.clone().unwrap();
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    app.follows_disk = false;
    let settings = &mut app.settings;
    (settings.autosave, settings.final_newline) = (false, false);
    (settings.format_on_save, settings.status_bar) = (false, false);
    app.benches
        .insert(path.clone(), Tabs::new(vec![Tab::Changes], 0));
    let mut h = Harness::builder()
        .with_size(egui::vec2(1400., 900.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    h.run_steps(3);
    Ok((h, path))
}

/// Waits for a label with this in it, and for the frame after it.
fn shown(h: &mut Window, text: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while h.query_all_by_label_contains(text).next().is_none() {
        assert!(std::time::Instant::now() < deadline, "{text:?} never came");
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
    h.run_steps(3);
}

/// The files of a page are read side by side, and each one moves those below it.
fn all_shown(h: &mut Window, texts: &[&str]) {
    for text in texts {
        shown(h, text);
    }
}

fn place(h: &Window, label: &str) -> egui::Pos2 {
    h.get_by_label(label).rect().center()
}

fn press(h: &mut Window, label: &str) {
    press_at(h, place(h, label));
}

fn press_at(h: &mut Window, pos: egui::Pos2) {
    h.input_mut().events.push(Event::PointerMoved(pos));
    h.run_steps(1);
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    h.run_steps(2);
}

fn show_tab(h: &mut Window, root: &Path, index: usize) {
    h.state_mut().benches.get_mut(root).unwrap().focus(index);
    h.run_steps(3);
}

/// The open document in front, and the line that the cursor begins.
fn cursor(h: &Window, name: &str) -> (usize, String) {
    let Some(Tab::File(file)) = h.state().front_tab() else {
        panic!("no editor in front");
    };
    assert_eq!(file, Path::new(name));
    assert!(source(h, name).has_focus());
    let documents = &h.state().explorer.as_ref().unwrap().documents;
    let doc = documents.iter().find(|doc| doc.path == *file).unwrap();
    let state = egui::TextEdit::load_state(&h.ctx, source(h, name).id).unwrap();
    let at = state.cursor.char_range().unwrap().primary.index;
    let before: String = doc.text.chars().take(at).collect();
    assert!(before.is_empty() || before.ends_with('\n'), "{before:?}");
    let line = before.matches('\n').count();
    (line + 1, doc.text.split('\n').nth(line).unwrap().to_owned())
}

fn caret(h: &Window) -> egui::Rect {
    h.output().platform_output.ime.unwrap().cursor_rect
}

/// 400 lines. The index has one change, the disk three more: added lines, a changed one, and
/// one with other spaces in front.
fn versions(end: &str) -> [String; 3] {
    let committed: Vec<_> = (1..=400).map(|n| format!("line {n}")).collect();
    let mut staged = committed.clone();
    staged[19] = "staged 20".into();
    let mut disk = staged.clone();
    disk[299] = "changed 300".into();
    disk[349] = "  line 350".into();
    disk.splice(100..100, (1..=3).map(|n| format!("added {n}")));
    [committed, staged, disk].map(|lines| lines.join(end))
}

#[test]
fn a_line_is_corrected_from_the_page_or_a_file_tab_and_both_stay_where_they_were() -> io::Result<()>
{
    for (split, end, tab, wrap) in [
        (false, "\n", false, true),
        (true, "\r\n", false, false),
        (false, "\r\n", true, false),
        (true, "\n", true, false),
    ] {
        let temp = tempfile::tempdir()?;
        let [committed, staged, disk] = versions(end);
        let files = [
            ("a.txt", "old\n", "new\n"),
            ("long.txt", &committed, &staged),
            ("z.txt", "old\n", "new\n"),
        ];
        let (mut h, root) = window(temp.path(), &files)?;
        git(&root, &["add", "long.txt"]);
        fs::write(root.join("long.txt"), &disk)?;
        let settings = &mut h.state_mut().settings;
        (settings.split_diff, settings.diff_word_wrap) = (split, wrap);
        h.state_mut().review.invalidate();
        if tab {
            let target = Target {
                path: "long.txt".into(),
                old_path: None,
                source: Source::Unstaged,
            };
            let mode = Mode::Preview;
            let ctx = h.ctx.clone();
            (h.state_mut()).open_change(&ctx, &root, Request { target, mode });
        }
        shown(&mut h, "+added 1");
        if !tab {
            all_shown(&mut h, &["Edit a.txt:1", "Edit z.txt:1"]);
        }
        // From the added lines, which Enter would edit, to the changed one.
        for _ in 0..if tab { 2 } else { 3 } {
            h.key_press(Key::F7);
            h.run_steps(3);
        }
        shown(&mut h, "+changed 300");
        h.run_steps(30);
        let before = [303, 305].map(|n| place(&h, &format!("Edit long.txt:{n}")));
        press(&mut h, "Edit long.txt:303");
        assert_eq!(cursor(&h, "long.txt"), (303, "changed 300".into()));
        wait(&mut h, "line 300");
        h.run_steps(30);
        let pane = source(&h, "long.txt").interact_rect;
        assert!(pane.contains(caret(&h).center()), "{:?}", caret(&h));

        for event in [
            egui::ImeEvent::Enabled,
            egui::ImeEvent::Preedit("ㅎ".into()),
            egui::ImeEvent::Preedit("한".into()),
            egui::ImeEvent::Commit("한".into()),
        ] {
            h.input_mut().events.push(Event::Ime(event));
            h.run_steps(2);
        }
        type_text(&mut h, "글 ");
        let caret_at = caret(&h);
        h.key_press_modifiers(Modifiers::COMMAND, Key::S);
        h.run_steps(1);
        // The watcher of the disk sees the save too, and Git is asked again.
        h.state_mut().review.invalidate();
        for _ in 0..40 {
            h.run_steps(1);
            assert!(h.query_by_label("Loading changes…").is_none());
            let moved = caret(&h).min - caret_at.min;
            assert!(moved.length() < 1., "{moved:?}");
            std::thread::sleep(Duration::from_millis(4));
        }
        let saved = disk.replace("changed 300", "한글 changed 300");
        assert_eq!(fs::read_to_string(root.join("long.txt"))?, saved);
        assert_eq!(git(&root, &["show", ":long.txt"]), staged);
        assert!(source(&h, "long.txt").has_focus());

        // The diff is what comes back when the editor closes, too.
        if split {
            show_tab(&mut h, &root, usize::from(tab));
        } else {
            h.state_mut().close_tab(&root, 1 + usize::from(tab));
        }
        let front = h.state().front_tab().unwrap();
        assert_eq!(matches!(front, Tab::Diff(_)), tab);
        shown(&mut h, "+한글 changed 300");
        h.run_steps(30);
        let after = [303, 305].map(|n| place(&h, &format!("Edit long.txt:{n}")));
        for (before, after) in before.iter().zip(after) {
            let moved = after - *before;
            assert!(moved.length() < 1.5, "{moved:?} {split} {tab}");
        }
        // Enter goes on with the change that F7 went to.
        h.key_press(Key::Enter);
        h.run_steps(4);
        assert_eq!(cursor(&h, "long.txt"), (303, "한글 changed 300".into()));
        let documents = &h.state().explorer.as_ref().unwrap().documents;
        assert_eq!(documents.len(), 1);
    }
    Ok(())
}

#[test]
fn a_file_without_a_change_left_stays_in_the_editor_and_leaves_the_page() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let files = ["a.txt", "b.txt", "c.txt"].map(|name| (name, "old\n", "new\n"));
    let (mut h, root) = window(temp.path(), &files)?;
    all_shown(&mut h, &["Edit a.txt:1", "Edit b.txt:1", "Edit c.txt:1"]);
    let header = place(&h, "Mark b.txt as viewed");
    press(&mut h, "Edit b.txt");
    assert_eq!(cursor(&h, "b.txt"), (1, "new".into()));
    command(&mut h, Key::A);
    type_text(&mut h, "old\n");
    command(&mut h, Key::S);
    wait(&mut h, "No uncommitted changes.");
    assert!(source(&h, "b.txt").has_focus());
    show_tab(&mut h, &root, 0);
    all_shown(&mut h, &["2 changed files", "Edit a.txt:1", "Edit c.txt:1"]);
    assert!(h.query_by_label("Edit b.txt").is_none());
    let next = place(&h, "Mark c.txt as viewed");
    assert!((next - header).length() < 1.5, "{header:?} {next:?}");
    Ok(())
}

#[test]
fn unsaved_edits_stay_the_only_text_of_a_file_whatever_the_page_and_the_disk_do() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let [committed, _, disk] = versions("\n");
    let (mut h, root) = window(temp.path(), &[("long.txt", &committed, &disk)])?;
    shown(&mut h, "+staged 20");
    let go = |h: &mut Window, line: usize| {
        for _ in 0..2 {
            h.key_press(Key::F7);
            h.run_steps(3);
        }
        shown(h, "+changed 300");
        press(h, &format!("Edit long.txt:{line}"));
    };
    h.key_press(Key::F7);
    h.run_steps(3);
    go(&mut h, 303);
    type_text(&mut h, "one\ntwo\n");
    show_tab(&mut h, &root, 0);
    h.get_by_label("Edit long.txt, which has unsaved edits in the editor");
    assert!(h.query_all_by_label_contains("+one").next().is_none());
    // Two lines further down there, and the same document.
    press(&mut h, "Edit long.txt:306");
    assert_eq!(cursor(&h, "long.txt"), (308, "line 303".into()));
    type_text(&mut h, "three ");
    let text = |h: &Window| {
        let documents = &h.state().explorer.as_ref().unwrap().documents;
        assert_eq!(documents.len(), 1);
        documents[0].text.clone()
    };
    let draft = text(&h);
    assert!(draft.contains("one\ntwo\nchanged 300\nline 301\nline 302\nthree line 303\n"));
    let different = "This line is different in the editor. The cursor is where it was.";
    assert!(h.query_by_label(different).is_none());
    // Another program writes the file, and the page reads it again.
    fs::write(root.join("long.txt"), disk.replace("line 302\n", "other\n"))?;
    h.state_mut().review.invalidate();
    show_tab(&mut h, &root, 0);
    shown(&mut h, "+other");
    press(&mut h, "Edit long.txt:306");
    assert_eq!(cursor(&h, "long.txt").0, 308);
    h.get_by_label(different);
    h.get_by_label_contains("This file changed on disk while you have unsaved edits.");
    assert_eq!(text(&h), draft);
    command(&mut h, Key::S);
    assert_eq!(text(&h), draft);
    assert!(fs::read_to_string(root.join("long.txt"))?.contains("\nother\n"));
    // It asks before the tab closes, as for every edit.
    h.state_mut().close_tab(&root, 1);
    h.run_steps(2);
    h.get_by_label("This file has unsaved changes.");
    assert_eq!(text(&h), draft);
    Ok(())
}

#[test]
fn what_is_not_the_file_on_disk_says_why_it_is_not_edited() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let files = [
        ("binary", "a\0b", "a\0c"),
        ("gone.txt", "old\n", "new\n"),
        ("locked.txt", "old\n", "new\n"),
        ("pic.svg", "<svg/>\n", "<svg>\n</svg>\n"),
        ("staged.txt", "old\n", "new\n"),
    ];
    let (mut h, root) = window(temp.path(), &files)?;
    git(&root, &["add", "staged.txt"]);
    fs::remove_file(root.join("gone.txt"))?;
    h.state_mut().review.invalidate();
    let unstaged = [
        "Edit binary: This is not a text file.",
        "Edit gone.txt: This file is deleted.",
        "Edit locked.txt:1",
        "Edit pic.svg:2",
    ];
    all_shown(&mut h, &unstaged);
    assert!(
        h.query_all_by_label_contains("Edit gone.txt:1")
            .next()
            .is_none()
    );
    // The text of a picture, not the picture.
    press(&mut h, "Edit pic.svg:2");
    assert_eq!(cursor(&h, "pic.svg"), (2, "</svg>".into()));
    show_tab(&mut h, &root, 0);
    press(&mut h, "Staged");
    let staged = "Edit staged.txt: This is what is staged.";
    shown(&mut h, staged);
    assert!(h.query_by_label("Edit staged.txt:1").is_none());
    let pencil = h.get_by_label_contains(staged).rect().center();
    press_at(&mut h, pencil);
    assert!(matches!(h.state().front_tab(), Some(Tab::Changes)));

    // What changed since the diff was read is found out by the editor.
    press(&mut h, "Unstaged");
    h.state_mut().close_tab(&root, 1);
    all_shown(&mut h, &unstaged);
    let locked = root.join("locked.txt");
    let writable = fs::metadata(&locked)?.permissions();
    let mut permissions = writable.clone();
    permissions.set_readonly(true);
    fs::set_permissions(&locked, permissions)?;
    press(&mut h, "Edit locked.txt:1");
    fs::set_permissions(&locked, writable)?;
    h.get_by_label("This file is read-only.");
    assert_eq!(h.state().benches[&root].list.len(), 1);
    fs::write(root.join("pic.svg"), " ".repeat(5 << 20))?;
    press(&mut h, "Edit pic.svg:2");
    assert!(h.state().open_failed.is_some());
    assert!(matches!(h.state().front_tab(), Some(Tab::Changes)));
    assert!(h.state().benches[&root].changes.is_empty());
    assert_eq!(h.state().benches[&root].list.len(), 1);
    Ok(())
}

#[test]
fn the_editor_comes_back_where_it_was_and_finds_the_line_among_the_rows_of_a_new_commit()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let line = |n: usize| format!("line {n}\n");
    // Two hundred removed lines stand above the others as long as they are not committed.
    let committed: String = (1..=400).map(line).collect();
    let later: String = (201..=400).map(line).collect();
    let disk = later.replace("line 300\n", "changed 300\n");
    let (mut h, root) = window(temp.path(), &[("long.txt", &committed, &disk)])?;
    shown(&mut h, "-line 2");
    let go = |h: &mut Window, text: &str| {
        for _ in 0..2 {
            if h.query_by_label("Edit long.txt:100").is_none() {
                h.key_press(Key::F7);
                h.run_steps(3);
            }
        }
        press(h, "Edit long.txt:100");
        assert_eq!(cursor(h, "long.txt"), (100, text.into()));
    };
    let commit = |h: &mut Window| {
        let id = git(&root, &["rev-parse", "HEAD"]);
        wait(h, &format!("HEAD · {} → Working tree", &id[..8]));
        h.run_steps(30);
    };
    let id = editor_view::id(&root, Path::new("long.txt")).with("changes-scroll");
    let offset = |h: &Window| h.ctx.data(|d| d.get_temp::<egui::Vec2>(id)).unwrap().y;
    go(&mut h, "changed 300");
    commit(&mut h);
    let before = offset(&h);
    show_tab(&mut h, &root, 0);
    show_tab(&mut h, &root, 1);
    commit(&mut h);
    assert_eq!(offset(&h), before);

    show_tab(&mut h, &root, 0);
    fs::write(root.join("long.txt"), &later)?;
    git(&root, &["commit", "-qam", "shorter"]);
    fs::write(
        root.join("long.txt"),
        disk.replace("changed 300", "other 300"),
    )?;
    h.state_mut().review.invalidate();
    shown(&mut h, "+other 300");
    go(&mut h, "other 300");
    commit(&mut h);
    assert!(offset(&h) < before);
    let pane = source(&h, "long.txt").interact_rect;
    assert!(pane.contains(caret(&h).center()), "{:?}", caret(&h));
    Ok(())
}

/// Git composes the Hangul of a name that the disk keeps in parts, and keeps to the letter case
/// that was committed.
#[cfg(target_os = "macos")]
#[test]
fn a_file_that_git_spells_in_another_way_opens_once_and_is_compared() -> io::Result<()> {
    for (disk, told) in [
        ("\u{1112}\u{1161}\u{11ab}.txt", "\u{d55c}.txt"),
        ("README.txt", "Readme.txt"),
    ] {
        let temp = tempfile::tempdir()?;
        let (mut h, root) = window(temp.path(), &[(disk, "old\n", "new\n")])?;
        if git(&root, &["ls-files", "-z"]) != format!("{told}\0") {
            git(&root, &["mv", "-f", disk, told]);
            git(&root, &["commit", "-qm", "name"]);
            fs::rename(root.join(told), root.join(disk))?;
        }
        h.state_mut().review.invalidate();
        let label = format!("Edit {told}:1");
        let id = git(&root, &["rev-parse", "HEAD"]);
        let compared = format!("HEAD · {} → Working tree", &id[..8]);
        shown(&mut h, &label);
        press(&mut h, &label);
        assert_eq!(cursor(&h, disk), (1, "new".into()));
        wait(&mut h, &compared);
        // Source Control opens it by the name that Git has.
        h.state_mut().close_tab(&root, 1);
        let app = h.state_mut();
        app.open_document_in_group(told.into(), false, false, false);
        show_tab(&mut h, &root, 0);
        shown(&mut h, &label);
        press(&mut h, &label);
        assert_eq!(cursor(&h, told), (1, "new".into()));
        wait(&mut h, &compared);
        assert_eq!(h.state().explorer.as_ref().unwrap().documents.len(), 1);
    }
    Ok(())
}
