//! Searches driven through the window, from the shortcut to the match in the editor.
use super::*;
use crate::{controls::spoken::tests::heard, job::calm::settle, tabs::Tab, tests::window};
use egui::{Event, PointerButton};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use std::fs;

type Window = Harness<'static, Desktop>;

fn wait_until(h: &mut Window, what: &str, done: impl Fn(&Window) -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    while !done(h) {
        assert!(Instant::now() < until, "never: {what}");
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for(h: &mut Window, label: &str) {
    wait_until(h, label, |h| h.query_by_label(label).is_some());
}

fn type_text(h: &mut Window, text: &str) {
    h.input_mut().events.push(Event::Text(text.into()));
    h.run_steps(2);
}

fn search_shortcut(h: &mut Window) {
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::F);
    h.run_steps(3);
}

/// Searches the text of the files for `query` and waits for the end.
fn search_for(h: &mut Window, query: &str) {
    h.state_mut().search.edited();
    h.state_mut().search.draft.query = query.into();
    h.state_mut().search.find();
    wait_until(h, "the end of the search", |h| {
        matches!(h.state().search.scan, Some((_, ScanState::Done(_))))
            && h.query_by_label("Searching…").is_none()
    });
}

fn click(h: &mut Window, label: &str) {
    let pos = h.get_by_label(label).rect().center();
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerMoved(pos));
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(1);
    }
    h.run_steps(5);
}

fn source(h: &Window, file: &str) -> egui::Id {
    let root = h.state().workspace.as_ref().unwrap();
    let tabs = &h.state().benches[root];
    tabs.editor_id(root, Path::new(file)).with("source")
}

/// The characters before the selection in the editor of `file`, and what is selected.
fn selected(h: &Window, file: &str) -> (usize, String) {
    let explorer = h.state().explorer.as_ref().unwrap();
    let doc = explorer.documents.iter().find(|doc| doc.path == *file);
    let state = egui::TextEdit::load_state(&h.ctx, source(h, file)).unwrap();
    let range = state.cursor.char_range().unwrap().as_sorted_char_range();
    let text = &doc.unwrap().text;
    let shown = egui::TextBuffer::char_range(text, range.clone());
    (range.start, shown.to_owned())
}

fn is_front(h: &Window, file: &str) -> bool {
    matches!(h.state().front_tab(), Some(Tab::File(path)) if path == Path::new(file))
}

#[test]
fn a_result_opens_its_file_with_the_match_selected_whatever_became_of_the_file() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let folder = root.path().join("project");
    let far = format!("{}끝 needle 셋", "가 ".repeat(400));
    let text = format!("{}needle, needle\r\n{far}\r\n", "filler\r\n".repeat(3_000));
    fs::write(folder.join("long.txt"), &text)?;
    search_for(&mut h, "needle");
    h.get_by_label("long.txt, 3 matches, expanded");
    assert_eq!(
        h.query_all_by_label("Line 3001: needle, needle").count(),
        2,
        "each match has a row"
    );
    // The match far to the right stands in its row, a little after the beginning.
    let label = "Line 3002: …가 가 가 가 가 끝 needle 셋";
    click(&mut h, label);
    assert!(is_front(&h, "long.txt"));
    let place = |text: &str| {
        let text = text.replace("\r\n", "\n");
        let at = text.rfind("needle").unwrap();
        text[..at].chars().count()
    };
    assert_eq!(selected(&h, "long.txt"), (place(&text), "needle".into()));
    let id = source(&h, "long.txt");
    assert!(h.ctx.memory(|m| m.has_focus(id)));
    let field = h.ctx.read_response(id).unwrap();
    let row = field.rect.top() + field.rect.height() * 3_001.5 / 3_003.;
    assert!(field.interact_rect.y_range().contains(row), "not in view");

    // Unsaved lines above it, and the file changed since it was searched.
    let unsaved = format!("한 줄\n두 줄\n{}", text.replace("\r\n", "\n"));
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.documents[0].text = unsaved.as_str().into();
    click(&mut h, label);
    assert_eq!(selected(&h, "long.txt"), (place(&unsaved), "needle".into()));
    assert!(h.state().has_edits());
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.documents[0].text = "one\ntwo\n".into();
    click(&mut h, label);
    assert_eq!(selected(&h, "long.txt"), (8, String::new()));
    assert_eq!(h.state().error, None);
    Ok(())
}

#[test]
fn a_result_leaves_the_preview_of_a_markdown_file_and_so_does_a_check_s_line() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let folder = root.path().join("project");
    fs::write(folder.join("read.md"), "# One\n\nthe needle\n\nlast\n")?;
    // Both a file that opens as preview by the setting and one that is in preview already.
    h.state_mut().settings.markdown_view = "preview".into();
    for _ in 0..2 {
        search_for(&mut h, "needle");
        click(&mut h, "Line 3: the needle");
        assert!(is_front(&h, "read.md"));
        assert!(h.state().previews.is_empty());
        assert_eq!(selected(&h, "read.md"), (11, "needle".into()));
        h.state_mut().previews.insert("read.md".into());
        h.run_steps(3);
    }
    // As the Checks panel does.
    h.state_mut().reveal_line = Some(("read.md".into(), 5));
    h.state_mut().next = Some(Navigation::File("read.md".into()));
    h.run_steps(5);
    assert!(h.state().previews.is_empty());
    assert_eq!(selected(&h, "read.md"), (19, String::new()));
    // A line of another file changes nothing here.
    h.state_mut().previews.insert("read.md".into());
    h.state_mut().reveal_line = Some(("notes".into(), 1));
    h.run_steps(3);
    assert!(h.state().previews.contains(Path::new("read.md")));
    Ok(())
}

#[test]
fn a_result_in_a_file_the_editor_refuses_or_draws_is_shown_as_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let folder = root.path().join("project");
    fs::write(folder.join("latin.txt"), b"caf\xe9\nfaire needle\n")?;
    fs::write(
        folder.join("mark.svg"),
        "<svg>\n<!-- needle mark -->\n</svg>\n",
    )?;
    search_for(&mut h, "needle");
    click(&mut h, "Line 2: faire needle");
    assert!(h.state().open_failed.is_some());
    click(&mut h, "Open anyway");
    assert_eq!(selected(&h, "latin.txt"), (11, "needle".into()));

    click(&mut h, "Line 2: <!-- needle mark -->");
    assert_eq!(selected(&h, "mark.svg"), (11, "needle".into()));
    // Its name alone still opens the picture.
    h.state_mut().next = Some(Navigation::File("mark.svg".into()));
    h.run_steps(3);
    assert!(matches!(h.state().front_tab(), Some(Tab::Image(_))));

    // A match whose file was never opened does not move the cursor of a file opened later.
    click(&mut h, "Line 2: faire needle");
    let app = h.state_mut();
    app.search.chosen = Some(Hit::of(Path::new("gone"), 1, "needle", 0..6));
    app.next = Some(Navigation::File("notes".into()));
    h.run_steps(3);
    assert!(h.state().search.chosen.is_none());
    Ok(())
}

#[test]
fn files_not_searched_are_named_and_open_from_the_list() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let folder = root.path().join("project");
    fs::write(folder.join("huge.log"), "x\n".repeat(3_000_000))?;
    search_for(&mut h, "needle");
    assert!(h.query_by_label("No results").is_none());
    h.get_by_label("No matches");
    h.get_by_label("huge.log, not searched: over 5 MiB");
    click(&mut h, "1 file not searched, expanded");
    h.get_by_label("1 file not searched, collapsed");
    assert!(
        h.query_by_label("huge.log, not searched: over 5 MiB")
            .is_none()
    );
    click(&mut h, "1 file not searched, collapsed");
    click(&mut h, "huge.log, not searched: over 5 MiB");
    assert_eq!(
        h.state().open_failed.as_ref().unwrap().path,
        Path::new("huge.log")
    );
    Ok(())
}

/// A search that finds what the test sends, and runs until its end is sent.
fn running(h: &mut Window) -> (mpsc::Sender<Vec<Hit>>, mpsc::Sender<End>, Arc<AtomicBool>) {
    search_for(h, "needle");
    let (hits, found) = mpsc::channel();
    let (ended, end) = mpsc::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let job = Job::start(&h.ctx, move || end.recv().map_err(io::Error::other));
    let worker = Worker {
        job,
        hits: found,
        found: vec![],
        started: Instant::now(),
        cancelled: cancelled.clone(),
    };
    h.state_mut().search.scan.as_mut().unwrap().1 = ScanState::Running(worker);
    h.run_steps(2);
    (hits, ended, cancelled)
}

#[test]
fn matches_show_while_the_search_runs_and_those_there_stay_where_they_are() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let hit = |path: &str, line| Hit::of(Path::new(path), line, "a needle", 2..8);
    let (hits, ended, _) = running(&mut h);
    h.get_by_label("Searching…");
    assert!(h.query_by_label("Text").is_none());
    hits.send(vec![hit("b.rs", 1), hit("b.rs", 2)]).unwrap();
    h.run_steps(2);
    let first = h.get_by_label("Line 1: a needle").rect();
    let below = h.get_by_label("Searching…").rect().top();
    assert!(below > h.get_by_label("Line 2: a needle").rect().top());

    hits.send(vec![hit("a.rs", 3)]).unwrap();
    h.run_steps(2);
    assert_eq!(h.get_by_label("Line 1: a needle").rect(), first);
    assert!(h.get_by_label("Line 3: a needle").rect().top() > first.top());

    // While the names are listed again the matches wait: the names come above them.
    let list_names = |h: &mut Window| {
        let (go, listed) = mpsc::channel();
        let names = h.state_mut().plus_files.as_mut().unwrap();
        names.job = Some(Job::start(&egui::Context::default(), move || {
            listed.recv().map_err(io::Error::other)
        }));
        h.run_steps(2);
        go
    };
    let go = list_names(&mut h);
    assert!(h.query_by_label("Line 1: a needle").is_none());
    go.send((vec![PathBuf::from("needle.md")].into(), false))
        .unwrap();
    wait_for(&mut h, "needle.md");
    let first = h.get_by_label("Line 1: a needle").rect();

    // So they do at the end. What came last is there, with the reason why there is no more.
    let go = list_names(&mut h);
    hits.send(vec![hit("c.rs", 4)]).unwrap();
    let end = End {
        cut: Some(Cut::Time),
        ..Default::default()
    };
    ended.send(end).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    h.run_steps(2);
    h.get_by_label("Searching…");
    assert!(h.query_by_label(TIME_CUT).is_none());
    go.send((vec![PathBuf::from("needle.md")].into(), false))
        .unwrap();
    wait_for(&mut h, TIME_CUT);
    assert!(h.query_by_label("Searching…").is_none());
    h.get_by_label("Line 4: a needle");
    assert_eq!(h.get_by_label("Line 1: a needle").rect(), first);
    Ok(())
}

#[test]
fn a_read_that_hangs_ends_the_search_at_its_limit_with_what_was_found() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (hits, _ended, cancelled) = running(&mut h);
    let hit = Hit::of(Path::new("a.rs"), 1, "a needle", 2..8);
    hits.send(vec![hit]).unwrap();
    // The names are read from the same disk, and never come.
    let (_go, listed) = mpsc::channel();
    let names = h.state_mut().plus_files.as_mut().unwrap();
    names.job = Some(Job::start(&egui::Context::default(), move || {
        listed.recv().map_err(io::Error::other)
    }));
    h.run_steps(2);
    h.get_by_label("Searching…");
    let scan = h.state_mut().search.scan.as_mut();
    let Some((_, ScanState::Running(worker))) = scan else {
        panic!("it runs");
    };
    let late = content::TIME_LIMIT + Duration::from_secs(6);
    worker.started = Instant::now().checked_sub(late).unwrap();
    h.run_steps(2);
    h.get_by_label("Line 1: a needle");
    h.get_by_label(TIME_CUT);
    assert!(h.query_by_label("Searching…").is_none());
    assert!(cancelled.load(Ordering::Relaxed));
    Ok(())
}

#[test]
fn a_new_query_another_panel_page_or_workspace_and_a_closed_panel_stop_the_search() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    type Leave = fn(&mut Desktop);
    let ways: [(&str, Leave); 5] = [
        ("query", |app| app.search.draft.query.push('s')),
        ("closed", |app| app.right_sidebar_open = false),
        ("panel", |app| app.activity = Activity::Ports),
        ("page", |app| app.page = crate::Page::Automations),
        ("workspace", |app| {
            app.search.select(Path::new("else"), Path::new("where"));
        }),
    ];
    for (what, leave) in ways {
        let (_hits, _ended, cancelled) = running(&mut h);
        assert!(!cancelled.load(Ordering::Relaxed), "{what}");
        leave(h.state_mut());
        h.run_steps(1);
        assert!(cancelled.load(Ordering::Relaxed), "{what}");
        let app = h.state_mut();
        app.right_sidebar_open = true;
        app.activity = Activity::Explorer;
        app.page = crate::Page::Workbench;
        // What was asked for before is asked again once the panel is back.
        if matches!(what, "closed" | "panel" | "page") {
            wait_for(&mut h, "No results");
        }
    }
    Ok(())
}

#[test]
fn the_search_shortcut_takes_the_text_selected_in_the_editor() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let folder = root.path().join("project");
    fs::write(
        folder.join("code.rs"),
        "  call(값);\r\n\r\n    next\r\nx\r\n",
    )?;
    h.state_mut().next = Some(Navigation::File("code.rs".into()));
    h.run_steps(4);
    let select = |h: &mut Window, from: usize, to: usize| {
        use egui::text::{CCursor, CCursorRange};
        let id = source(h, "code.rs");
        let mut state = egui::TextEdit::load_state(&h.ctx, id).unwrap_or_default();
        let range = CCursorRange::two(CCursor::new(to), CCursor::new(from));
        state.cursor.set_char_range(Some(range));
        state.store(&h.ctx, id);
        h.ctx.memory_mut(|m| m.request_focus(id));
        h.run_steps(2);
    };
    select(&mut h, 2, 9);
    search_shortcut(&mut h);
    assert_eq!(h.state().search.draft.query, "call(값)");
    wait_for(&mut h, "Line 1: call(값);");
    // The field has the keyboard now: its own selection is not the editor's.
    h.state_mut().search.draft.query = "mine".into();
    search_shortcut(&mut h);
    assert_eq!(h.state().search.draft.query, "mine");

    // A selection is text, also where patterns are looked for.
    h.state_mut().search.draft.options.regex = true;
    select(&mut h, 2, 9);
    search_shortcut(&mut h);
    assert_eq!(h.state().search.draft.query, r"call\(값\)");
    wait_for(&mut h, "Line 1: call(값);");
    h.state_mut().search.draft.options.regex = false;

    // One letter is enough when it was selected, but not when it was typed.
    select(&mut h, 21, 22);
    search_shortcut(&mut h);
    assert_eq!(h.state().search.draft.query, "x");
    wait_for(&mut h, "Line 3: next");
    type_text(&mut h, "l");
    assert_eq!(h.state().search.draft.query, "l");
    assert!(!h.state().search.draft.searchable());
    // Without a selection, or with a blank one, the field keeps what it holds.
    for (from, to) in [(4, 4), (0, 2)] {
        select(&mut h, from, to);
        search_shortcut(&mut h);
        assert_eq!(h.state().search.draft.query, "l");
    }

    // A syllable that is not finished is selected, too.
    select(&mut h, 4, 4);
    for ime in [
        egui::ImeEvent::Enabled,
        egui::ImeEvent::Preedit("한".into()),
    ] {
        h.input_mut().events.push(Event::Ime(ime));
    }
    h.run_steps(1);
    assert_eq!(selected(&h, "code.rs"), (4, "한".into()));
    search_shortcut(&mut h);
    assert_eq!(h.state().search.draft.query, "l");

    // Lines are joined without their indentation, and the length has a limit.
    let search = &mut h.state_mut().search;
    search.find_selected("  one two \r\n\r\n\tthree\n");
    assert_eq!(search.draft.query, "one two three");
    search.find_selected(&"가 나\n".repeat(5_000));
    assert_eq!(search.draft.query.chars().count(), MAX_SELECTED);
    assert_eq!(too_long(&search.draft.query, &Options::default()), None);
    Ok(())
}

#[test]
fn go_to_file_goes_to_the_place_typed_after_the_name() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let folder = root.path().join("project");
    fs::create_dir(folder.join("deep"))?;
    fs::write(folder.join("deep/name.rs"), "one\ntwo\nthr한ee\n")?;
    h.state_mut().settings.markdown_view = "preview".into();
    fs::write(folder.join("read.md"), "# One\n\nthree\n")?;
    let whole = h.state().workspace.clone().unwrap().join("deep/name.rs");
    let whole = format!("{}:2", whole.display());
    for (query, label, file, at) in [
        ("name.rs:3:5", "name.rs", "deep/name.rs", 12),
        ("deep/name:2", "name.rs", "deep/name.rs", 4),
        ("name.rs:3:", "name.rs", "deep/name.rs", 8),
        (whole.as_str(), "name.rs", "deep/name.rs", 4),
        ("read.md:3", "read.md", "read.md", 7),
        ("name.rs:9999:1", "name.rs", "deep/name.rs", 15),
    ] {
        h.key_press_modifiers(Modifiers::COMMAND, Key::P);
        h.run_steps(2);
        type_text(&mut h, query);
        wait_until(&mut h, label, |h| {
            let palette = h.state().quick_open.as_ref().unwrap();
            let shown = palette.shown.known();
            !h.state().plus_files.as_ref().unwrap().loading()
                && shown.is_some_and(|((asked, _), (rows, ..))| {
                    asked == query
                        && rows
                            .first()
                            .is_some_and(|(path, _)| path == Path::new(file))
                })
        });
        h.key_press(Key::Enter);
        h.run_steps(5);
        assert!(h.state().quick_open.is_none(), "{query}");
        assert!(is_front(&h, file), "{query}");
        assert_eq!(selected(&h, file), (at, String::new()), "{query}");
    }
    assert!(h.state().previews.is_empty());
    assert_eq!(h.state().error, None);
    Ok(())
}

#[test]
fn what_was_found_and_the_marked_row_are_said_while_the_keyboard_is_in_the_search() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let folder = root.path().join("project");
    fs::create_dir(folder.join("docs"))?;
    fs::write(folder.join("docs/needle.md"), "nothing\n")?;
    fs::write(folder.join("a.txt"), "a needle\nthe needle\n")?;
    search_shortcut(&mut h);
    assert_eq!(heard(&mut h, 8), [""; 0], "nothing is searched for");
    search_for(&mut h, "needle");
    let said = heard(&mut h, 8);
    assert!(
        said.iter().any(|said| said == "Search: Files 1, Text 2"),
        "{said:?}"
    );
    // Quiet, until the mark moves.
    assert_eq!(heard(&mut h, 8), [""; 0]);
    for (key, said) in [
        (Key::ArrowDown, "a.txt, 2 matches, expanded, 2 of 4"),
        (Key::ArrowDown, "Line 1: a needle, 3 of 4"),
        (Key::ArrowUp, "a.txt, 2 matches, expanded, 2 of 4"),
        (Key::ArrowUp, "needle.md, docs, 1 of 4"),
    ] {
        h.key_press(key);
        assert_eq!(heard(&mut h, 8), [said]);
    }
    Ok(())
}

#[test]
fn the_counts_of_a_search_that_still_runs_are_not_said() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    search_shortcut(&mut h);
    let (hits, ended, _) = running(&mut h);
    let mut said = heard(&mut h, 8);
    for line in 1..4 {
        let hit = Hit::of(Path::new("a.rs"), line, "a needle", 2..8);
        hits.send(vec![hit]).unwrap();
        said.extend(heard(&mut h, 8));
    }
    ended.send(End::default()).unwrap();
    let limit = Instant::now() + Duration::from_secs(20);
    while h.query_by_label("Searching…").is_some() {
        assert!(Instant::now() < limit);
        said.extend(heard(&mut h, 1));
    }
    said.extend(heard(&mut h, 8));
    said.retain(|said| said.starts_with("Search: "));
    assert_eq!(said, ["Search: Searching…", "Search: No files, Text 3"]);
    Ok(())
}

#[test]
fn a_result_in_a_file_of_the_conflict_review_is_shown_in_the_tab_of_the_file() -> io::Result<()> {
    use crate::conflicts::tests as review;
    let root = tempfile::tempdir()?;
    let text = "<<<<<<< a\nmine\n=======\nneedle\n>>>>>>> b\n";
    let files = &[("file", &b"123"[..], Some(text.as_bytes()))];
    let repo = review::repository(root.path(), files);
    let mut h = review::window(root.path(), &repo);
    review::wait(&mut h, "Conflict 1 of 1");
    h.state_mut().right_sidebar_open = true;
    h.run_steps(3);
    search_for(&mut h, "needle");
    click(&mut h, "Line 4: needle");
    assert!(is_front(&h, "file"));
    let place = text.find("needle").unwrap();
    assert_eq!(selected(&h, "file"), (place, "needle".into()));
    // So is a line, as the Checks panel asks for one.
    h.state_mut().open_conflicts(&repo);
    review::wait(&mut h, "Conflict 1 of 1");
    h.state_mut().reveal_line = Some(("file".into(), 2));
    h.state_mut().next = Some(Navigation::File("file".into()));
    h.run_steps(5);
    assert!(is_front(&h, "file"));
    let line = text.find("mine").unwrap();
    assert_eq!(selected(&h, "file"), (line, String::new()));
    Ok(())
}

/// A window whose workspace has these files, all of them empty.
fn with_files(root: &Path, names: &[&str]) -> io::Result<Window> {
    let mut h = window(root)?;
    for name in names {
        fs::write(root.join("project").join(name), "")?;
    }
    settle(&mut h);
    Ok(h)
}

#[test]
fn go_to_file_opens_no_row_of_an_older_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = with_files(root.path(), &["alpha.rs", "alpine.rs"])?;
    let rows = |h: &Window| h.query_all_by_label("alpha.rs").count();
    let in_tree = rows(&h);
    h.key_press_modifiers(Modifiers::COMMAND, Key::P);
    settle(&mut h);
    type_text(&mut h, "al");
    settle(&mut h);
    let ctx = h.ctx.clone();
    let palette = h.state_mut().quick_open.as_mut().unwrap();
    let answer = palette.shown.hold(&ctx, ("alp".into(), true));
    type_text(&mut h, "p");
    assert!(rows(&h) > in_tree, "the last rows stay in view");
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert!(h.state().quick_open.is_some() && !is_front(&h, "alpha.rs"));

    // The mark was on the best of the older rows. It is on the best of the new ones then.
    let row = |name: &str| (PathBuf::from(name), "Files");
    let found = (vec![row("alpine.rs"), row("alpha.rs")], 0, None);
    answer.send(found).unwrap();
    settle(&mut h);
    h.key_press(Key::Enter);
    settle(&mut h);
    assert!(h.state().quick_open.is_none() && is_front(&h, "alpine.rs"));
    Ok(())
}

#[test]
fn go_to_file_has_no_list_of_its_own_and_follows_the_shared_one() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = with_files(root.path(), &["alpha.rs"])?;
    h.key_press_modifiers(Modifiers::COMMAND, Key::P);
    settle(&mut h);
    type_text(&mut h, "al");
    settle(&mut h);
    let found = |h: &Window| -> Vec<PathBuf> {
        let palette = h.state().quick_open.as_ref().unwrap();
        let ((_, listed), (rows, ..)) = palette.shown.known().unwrap();
        assert!(listed);
        rows.iter().map(|(path, _)| path.clone()).collect()
    };
    assert_eq!(found(&h), [Path::new("alpha.rs")]);
    // The files changed in Explorer, so the list is read again, with the palette still open.
    fs::rename(
        root.path().join("project/alpha.rs"),
        root.path().join("project/also.rs"),
    )?;
    h.state_mut().invalidate_explorer_search();
    settle(&mut h);
    assert_eq!(found(&h), [Path::new("also.rs")]);
    // Also when the next list is there before a frame shows that it is being read.
    let mut next = FileList::start(&h.ctx, root.path().join("project"));
    (next.job, next.files) = (None, Arc::new(vec![PathBuf::from("almost.rs")].into()));
    next.root = h.state().workspace.clone().unwrap();
    h.state_mut().plus_files = Some(next);
    settle(&mut h);
    assert_eq!(found(&h), [Path::new("almost.rs")]);
    let list = |h: &Window| Arc::downgrade(&h.state().plus_files.as_ref().unwrap().files);
    let shared = list(&h);
    h.key_press(Key::Escape);
    settle(&mut h);
    assert!(h.state().quick_open.is_none());
    // The next visit reads the files afresh, and nobody keeps the old list.
    h.key_press_modifiers(Modifiers::COMMAND, Key::P);
    settle(&mut h);
    assert!(!shared.ptr_eq(&list(&h)));
    assert_eq!(shared.strong_count(), 0);
    Ok(())
}

#[test]
fn a_click_on_a_row_of_an_older_text_goes_to_the_place_typed_since() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = with_files(root.path(), &["alpha.rs"])?;
    fs::write(root.path().join("project/alpha.rs"), "one\ntwo\nthree\n")?;
    let rows = |h: &Window| h.query_all_by_label("alpha.rs").count();
    let in_tree = rows(&h);
    h.key_press_modifiers(Modifiers::COMMAND, Key::P);
    settle(&mut h);
    type_text(&mut h, "alpha");
    settle(&mut h);
    assert!(rows(&h) > in_tree);
    let ctx = h.ctx.clone();
    let palette = h.state_mut().quick_open.as_mut().unwrap();
    let _answer = palette.shown.hold(&ctx, ("alpha:3".into(), true));
    type_text(&mut h, ":3");
    // The one of the tree is further to the right.
    let rects = h.query_all_by_label("alpha.rs").map(|row| row.rect());
    let row = rects.min_by(|a, b| a.left().total_cmp(&b.left())).unwrap();
    h.input_mut().events.push(Event::PointerMoved(row.center()));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos: row.center(),
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.step();
    }
    wait_until(&mut h, "alpha.rs", |h| is_front(h, "alpha.rs"));
    h.run_steps(5);
    assert_eq!(selected(&h, "alpha.rs"), (8, String::new()));
    Ok(())
}

/// Where a label with `part` in it is, without what is only said to a screen reader.
fn drawn(h: &Window, part: &str) -> Vec<Rect> {
    h.query_all_by_label_contains(part)
        .filter(|node| node.accesskit_node().raw_bounds().is_some())
        .map(|node| node.rect())
        .collect()
}

#[test]
fn a_click_is_not_for_a_file_that_came_under_the_pointer_meanwhile() -> io::Result<()> {
    for finder in [Finder::CreateMenu, Finder::EmptyWorkspace] {
        let root = tempfile::tempdir()?;
        let mut h = with_files(root.path(), &["zebra.rs", "zebu.rs"])?;
        let limit = if finder == Finder::CreateMenu {
            h.get_by_label("New tab").click();
            5
        } else {
            let workspace = h.state().workspace.clone().unwrap();
            let tabs = h.state_mut().benches.entry(workspace).or_default();
            tabs.list.clear();
            6
        };
        settle(&mut h);
        type_text(&mut h, "zebra");
        settle(&mut h);
        let ctx = h.ctx.clone();
        // The frames that wait for the answer make a long press of it.
        ctx.options_mut(|options| options.input_options.max_click_duration = f64::INFINITY);
        let files = h.state_mut().plus_files.as_mut().unwrap();
        let latest = files.found.get_mut(&finder).unwrap();
        let answer = latest.hold(&ctx, ("zebra.".into(), limit));
        type_text(&mut h, ".");
        // The tree has one too, further to the right.
        let row = drawn(&h, "zebra.rs")
            .into_iter()
            .min_by(|a, b| a.left().total_cmp(&b.left()));
        let at = row.unwrap().center();
        h.input_mut().events.push(Event::PointerMoved(at));
        h.step();
        let button = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        h.input_mut().events.push(button(true));
        h.step();
        let found = Found {
            paths: vec!["zebu.rs".into(), "zebra.rs".into()],
            total: 2,
            extension: false,
        };
        answer.send(found).unwrap();
        settle(&mut h);
        assert!(drawn(&h, "zebu.rs").iter().any(|row| row.contains(at)));
        h.input_mut().events.push(button(false));
        settle(&mut h);
        assert!(!is_front(&h, "zebu.rs"));
    }
    Ok(())
}

#[test]
fn the_plus_menu_and_an_empty_workspace_open_no_file_of_an_older_text() -> io::Result<()> {
    for finder in [Finder::CreateMenu, Finder::EmptyWorkspace] {
        let root = tempfile::tempdir()?;
        let mut h = with_files(root.path(), &["zebra.rs", "zebu.rs"])?;
        let limit = if finder == Finder::CreateMenu {
            h.get_by_label("New tab").click();
            5
        } else {
            let workspace = h.state().workspace.clone().unwrap();
            let tabs = h.state_mut().benches.entry(workspace).or_default();
            tabs.list.clear();
            6
        };
        settle(&mut h);
        let rows = |h: &Window| h.query_all_by_label_contains("zebra.rs").count();
        let in_tree = rows(&h);
        type_text(&mut h, "ze");
        settle(&mut h);
        assert!(rows(&h) > in_tree);
        let ctx = h.ctx.clone();
        let files = h.state_mut().plus_files.as_mut().unwrap();
        let latest = files.found.get_mut(&finder).unwrap();
        let answer = latest.hold(&ctx, ("zeb".into(), limit));
        type_text(&mut h, "b");
        assert!(rows(&h) > in_tree, "the last ones stay in view");
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert!(!is_front(&h, "zebra.rs") && !is_front(&h, "zebu.rs"));

        let found = Found {
            paths: vec!["zebu.rs".into(), "zebra.rs".into()],
            total: 2,
            extension: false,
        };
        answer.send(found).unwrap();
        settle(&mut h);
        h.key_press(Key::Enter);
        settle(&mut h);
        assert!(is_front(&h, "zebu.rs"));
    }
    Ok(())
}

/// What a screen reader hears of the tab of a file, which Windows writes with `\`.
fn tab_row(file: &str) -> String {
    let path = file.replace('/', std::path::MAIN_SEPARATOR_STR);
    format!("{path} Switch to tab")
}

#[test]
fn tabs_of_the_same_title_are_each_their_own_row_of_the_plus_menu() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let names = ["src/main.rs", "tests/main.rs"];
    for name in names {
        let path = root.path().join("project").join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, "")?;
        h.state_mut().next = Some(crate::navigation::Navigation::File(name.into()));
        settle(&mut h);
        assert!(is_front(&h, name));
        // The next one does not take its place.
        let workspace = h.state().workspace.clone().unwrap();
        h.state_mut().benches.get_mut(&workspace).unwrap().preview = None;
    }
    for (at, name) in names.into_iter().enumerate() {
        h.get_by_label("New tab").click();
        settle(&mut h);
        type_text(&mut h, "main.rs");
        settle(&mut h);
        let mut rows = drawn(&h, "Switch to tab");
        rows.sort_by(|a, b| a.top().total_cmp(&b.top()));
        assert_eq!(rows.len(), 2);
        for name in names {
            let row = tab_row(name);
            assert_eq!(h.query_all_by_label(&row).count(), 1, "{name}");
        }
        let pos = rows[at].center();
        h.input_mut().events.push(Event::PointerMoved(pos));
        h.step();
        for pressed in [true, false] {
            h.input_mut().events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            h.step();
        }
        settle(&mut h);
        assert!(is_front(&h, name), "{name}");
    }
    Ok(())
}

#[test]
fn every_open_file_of_a_name_is_in_the_plus_menu_and_going_up_shows_the_field() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    let names: Vec<_> = (0..6).map(|n| format!("part{n}/main.rs")).collect();
    for name in &names {
        fs::create_dir(workspace.join(name).parent().unwrap())?;
        fs::write(workspace.join(name), "")?;
        h.state_mut().next = Some(crate::navigation::Navigation::File(name.into()));
        settle(&mut h);
        // The next one does not take its place.
        h.state_mut().benches.get_mut(&workspace).unwrap().preview = None;
    }
    h.set_size(vec2(800., 320.));
    settle(&mut h);
    h.get_by_label("New tab").click();
    settle(&mut h);
    type_text(&mut h, "main.rs");
    settle(&mut h);
    for name in &names {
        let row = tab_row(name);
        assert_eq!(h.query_all_by_label(&row).count(), 1, "{name}");
    }
    let id = h.ctx.memory(|m| m.focused()).unwrap();
    let field = |h: &Window| h.ctx.read_response(id).unwrap().interact_rect.height();
    let whole = field(&h);
    for (key, seen) in [(Key::ArrowDown, false), (Key::ArrowUp, true)] {
        // Six tabs, five files, a search and a new file.
        for _ in 0..12 {
            h.key_press(key);
            h.run_steps(1);
        }
        settle(&mut h);
        assert_eq!(field(&h) == whole, seen, "{key:?}");
    }
    // The marked one of the six is the one that opens.
    for _ in 0..2 {
        h.key_press(Key::ArrowDown);
        h.run_steps(1);
    }
    h.key_press(Key::Enter);
    settle(&mut h);
    let front = h.state().benches[&workspace].front().map(Tab::key);
    assert_eq!(front, Some(Tab::File((&names[2]).into()).key()));
    Ok(())
}

#[test]
fn a_list_that_stopped_at_its_limit_says_so_in_every_place() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = with_files(root.path(), &[])?;
    let cut = |h: &mut Window| {
        let files = h.state_mut().plus_files.as_mut().unwrap();
        files.partial = true;
        h.run_steps(2);
        h.get_by_label(NAMES_CUT);
    };
    h.get_by_label("New tab").click();
    settle(&mut h);
    type_text(&mut h, "zoom");
    settle(&mut h);
    cut(&mut h);
    h.key_press(Key::Escape);
    settle(&mut h);
    assert!(h.query_by_label(NAMES_CUT).is_none());
    let workspace = h.state().workspace.clone().unwrap();
    let tabs = h.state_mut().benches.entry(workspace).or_default();
    tabs.list.clear();
    // The button of the menu has the keyboard back.
    h.state_mut().landing_query = "zoom".into();
    settle(&mut h);
    h.get_by_label("No matches");
    cut(&mut h);

    // The Explorer draws no more than this many, however many there are.
    let names = vec![PathBuf::from("a"); NAMES_LISTED];
    let none = HashSet::new();
    let rows = combined_rows(
        Some((&names, NAMES_LISTED + 1, false)),
        None,
        None,
        false,
        &none,
    );
    assert_eq!(rows.last(), Some(&Row::Note(BEST_CUT)));
    let rows = combined_rows(
        Some((&names, NAMES_LISTED, false)),
        None,
        None,
        false,
        &none,
    );
    assert!(matches!(rows.last(), Some(Row::Name(_))));
    Ok(())
}

#[test]
fn the_plus_menu_and_the_empty_workspace_fit_a_small_window() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let names = ["one-a.rs", "one-b.rs", "one-c.rs", "one-d.rs", "one-e.rs"];
    let mut h = with_files(root.path(), &names)?;
    h.set_size(egui::vec2(640.0, 340.0));
    settle(&mut h);
    h.get_by_label("New tab").click();
    settle(&mut h);
    type_text(&mut h, "one");
    settle(&mut h);
    let screen = h.ctx.screen_rect();
    let inside = |h: &Window, name: &str| {
        let rect = h.get_by_label(name).rect();
        assert!(screen.contains_rect(rect), "{name} is at {rect:?}");
    };
    inside(&h, "one-a.rs Open file");
    h.get_by_label("one-a.rs Open file").hover();
    h.input_mut().events.push(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -600.0),
        modifiers: Modifiers::NONE,
    });
    h.run_steps(30);
    inside(&h, "Session history…");
    h.key_press(Key::Escape);
    settle(&mut h);
    // So does the keyboard, from one end to the other and back.
    h.set_size(egui::vec2(640.0, 170.0));
    settle(&mut h);
    h.get_by_label("New tab").click();
    settle(&mut h);
    let field = h.get_by_role(egui::accesskit::Role::TextInput).rect();
    h.key_press(Key::ArrowUp);
    h.run_steps(30);
    let last = h.get_by_label("Session history…").rect();
    assert!(h.ctx.screen_rect().contains_rect(last), "{last:?}");
    h.key_press(Key::ArrowDown);
    h.run_steps(30);
    let back = h.get_by_role(egui::accesskit::Role::TextInput).rect();
    assert!((back.top() - field.top()).abs() < 1.0, "{back:?} {field:?}");
    h.key_press(Key::Escape);
    h.set_size(egui::vec2(640.0, 340.0));
    settle(&mut h);
    let workspace = h.state().workspace.clone().unwrap();
    let tabs = h.state_mut().benches.entry(workspace).or_default();
    tabs.list.clear();
    settle(&mut h);
    let field = h.get_by_role(egui::accesskit::Role::TextInput).rect();
    assert!(screen.contains_rect(field), "{field:?}");
    Ok(())
}
