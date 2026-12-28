//! Drive both file groups, the real shortcut dispatcher and a disposable
//! local checkout. No editor text is written until an explicit Save.
use super::*;
use crate::shortcuts::Chord;
use std::time::{Duration, Instant};

pub(super) fn git(root: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn bind(h: &mut Window, key: Key, modifiers: Modifiers) {
    let action = Command::ToggleChangesView;
    let chord = Chord::of(action, modifiers, key).unwrap();
    h.state_mut()
        .settings
        .shortcuts
        .insert(shortcuts::name(action), chord.into());
}

pub(super) fn fixture(root: &Path) -> io::Result<Window> {
    let repo = root.join("project");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("left.md"), "# Header\n")?;
    fs::write(
        repo.join("right.txt"),
        "first before\nremoved\nshared\nlast before\n",
    )?;
    git(&repo, &["add", "left.md", "right.txt"]);
    git(&repo, &["commit", "-qm", "initial"]);
    fs::write(repo.join("right.txt"), "index only\n")?;
    git(&repo, &["add", "right.txt"]);
    let mut h = split(
        root,
        [("left.md", "# Header\n"), ("right.txt", "disk only\n")],
        false,
    )?;
    // These tests mutate HEAD deliberately. Do not start unrelated blame
    // readers that may outlive their temporary repository.
    h.state_mut().settings.status_bar = false;
    h.state_mut().follows_disk = false;
    bind(&mut h, Key::F8, Modifiers::NONE);
    h.run_steps(3);
    Ok(h)
}

pub(super) fn wait(h: &mut Window, text: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut was_visible = false;
    loop {
        // A Git result can first arrive in either frame. The access tree
        // has that frame's labels, but egui swaps its widget passes on
        // exit, so read_response can still point at the loading layout.
        h.run_steps(1);
        let visible = h.query_by_label(text).is_some();
        if was_visible && visible {
            return;
        }
        was_visible = visible;
        if Instant::now() > deadline {
            h.get_by_label(text);
            panic!("missing {text}")
        }
        std::thread::sleep(Duration::from_millis(12));
    }
}

pub(super) fn toggle(h: &mut Window) {
    h.key_press(Key::F8);
    h.run_steps(3);
}

fn click(h: &mut Window, label: &str, left: bool) {
    let buttons = h.get_all_by_role_and_label(Role::Button, label);
    let button = if left {
        buttons.min_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
    } else {
        buttons.max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
    };
    button.unwrap_or_else(|| panic!("missing {label}")).click();
    h.run_steps(3);
}

fn selection(h: &Window, name: &str) -> std::ops::Range<usize> {
    egui::TextEdit::load_state(&h.ctx, source(h, name).id)
        .unwrap()
        .cursor
        .char_range()
        .unwrap()
        .as_sorted_char_range()
}

#[test]
fn changes_mode_keeps_the_actual_buffer_selection_and_save_target_in_both_layouts() -> io::Result<()>
{
    for side in [false, true] {
        let temp = tempfile::tempdir()?;
        let mut h = fixture(temp.path())?;
        let root = h.state().workspace.clone().unwrap();
        let snapshot = || {
            (
                git(&root, &["rev-parse", "HEAD"]),
                fs::read(root.join(".git/index")).unwrap(),
            )
        };
        let original = snapshot();
        h.state_mut().settings.split_diff = side;
        click_source(&mut h, "right.txt");
        let id = source(&h, "right.txt").id;
        command(&mut h, Key::A);
        let draft = "실시간 초안\nshared\nlast after\n";
        type_text(&mut h, draft);
        command(&mut h, Key::A);
        toggle(&mut h);
        wait(&mut h, "first before");
        h.get_by_label("removed");
        assert_eq!(texts(&h), ["# Header\n", draft]);
        assert_eq!(source(&h, "right.txt").id, id);
        assert!(source(&h, "right.txt").has_focus());
        assert_eq!(selection(&h, "right.txt"), 0..draft.chars().count());
        let tabs = &h.state().benches[&root];
        assert_eq!(tabs.list.len(), 2);
        assert_eq!(tabs.group_fronts(), Some((0, 1)));
        assert_eq!(tabs.front, 1);
        assert_eq!(tabs.changes.len(), 1);
        assert_eq!(snapshot(), original);
        assert_eq!(fs::read_to_string(root.join("right.txt"))?, "disk only\n");
        if side {
            assert!(
                h.get_by_label("first before").rect().right()
                    < source(&h, "right.txt").interact_rect.left()
            );
        }
        type_text(&mut h, "only this edit");
        assert_eq!(texts(&h), ["# Header\n", "only this edit"]);
        command(&mut h, Key::A);
        click(&mut h, "Edit", false);
        assert!(h.state().benches[&root].changes.is_empty());
        assert_eq!(selection(&h, "right.txt"), 0..14);
        toggle(&mut h);
        wait(&mut h, "first before");
        command(&mut h, Key::S);
        assert_eq!(
            fs::read_to_string(root.join("right.txt"))?,
            "only this edit"
        );
        assert_eq!(fs::read_to_string(root.join("left.md"))?, "# Header\n");
        assert_eq!(snapshot(), original);
        assert!(!h.state().has_edits());
    }
    Ok(())
}

#[test]
fn a_line_asked_for_while_the_changes_load_stays_in_view_and_typing_goes_on() -> io::Result<()> {
    for side in [false, true] {
        let temp = tempfile::tempdir()?;
        let mut h = fixture(temp.path())?;
        h.state_mut().settings.split_diff = side;
        // The first change is out of view at the top, and far from the line.
        let text = |changed: &str| {
            let (before, after) = ("line\n".repeat(99), "line\n".repeat(300));
            format!("{before}{changed}\n{after}")
        };
        let repo = temp.path().join("project");
        fs::write(repo.join("right.txt"), text("old"))?;
        git(&repo, &["add", "right.txt"]);
        git(&repo, &["commit", "-qm", "long"]);
        click_source(&mut h, "right.txt");
        command(&mut h, Key::A);
        type_text(&mut h, &text("new"));
        // The frame that asks Git for the comparison is the one that is asked for the line.
        let root = h.state().workspace.clone().unwrap();
        let file = Path::new("right.txt");
        let line = crate::terminal::SourcePosition::from_one_based(300, None).unwrap();
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        let tabs = app.benches.get_mut(&root).unwrap();
        tabs.changes.entry(file.into()).or_default();
        app.go_to(&ctx, &root, file, line);
        h.step();
        // The cursor is there at once, and what is typed before Git answers stays at it.
        let at = "new\n".len() + 298 * "line\n".len();
        assert_eq!(selection(&h, "right.txt"), at..at);
        type_text(&mut h, "x");
        let deadline = Instant::now() + Duration::from_secs(30);
        while h.query_by_label_contains("Unsaved edits").is_none() {
            assert!(Instant::now() < deadline, "the comparison never came");
            h.step();
            std::thread::sleep(Duration::from_millis(5));
        }
        h.run_steps(20);
        assert_eq!(selection(&h, "right.txt"), at + 1..at + 1);
        let doc = &h.state().explorer.as_ref().unwrap().documents;
        let doc = doc.iter().find(|doc| doc.path == file).unwrap();
        assert_eq!(doc.text.find('x'), Some(at));
        let id = editor_view::id(&root, file).with("changes-scroll");
        let shown = |h: &Window| h.ctx.data(|d| d.get_temp::<egui::Vec2>(id));
        let row = h.ctx.read_response(source(&h, "right.txt").id).unwrap();
        let pane = row.interact_rect.height();
        let lines = shown(&h).unwrap().y / (row.rect.height() / 402.);
        assert!((250. ..300.).contains(&lines), "{lines} of {pane}");
        assert_eq!(h.state().benches[&root].changes.len(), 1);
    }
    Ok(())
}

#[test]
fn changes_mode_selects_the_match_clicked_in_the_search() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = fixture(temp.path())?;
    click_source(&mut h, "right.txt");
    toggle(&mut h);
    wait(&mut h, "first before");
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::F);
    h.run_steps(3);
    type_text(&mut h, "only");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    wait(&mut h, "Line 1: disk only");
    h.get_by_label("Line 1: disk only").click();
    h.run_steps(5);
    assert_eq!(selection(&h, "right.txt"), 5..9);
    let root = h.state().workspace.clone().unwrap();
    assert_eq!(h.state().benches[&root].changes.len(), 1);
    Ok(())
}

#[test]
fn changes_mode_tracks_matching_brackets_in_the_live_draft_after_removed_lines() -> io::Result<()> {
    for side in [false, true] {
        let temp = tempfile::tempdir()?;
        let mut h = fixture(temp.path())?;
        h.state_mut().settings.split_diff = side;
        click_source(&mut h, "right.txt");
        command(&mut h, Key::A);
        let draft = "shared\n값(한글[0])";
        type_text(&mut h, draft);
        toggle(&mut h);
        wait(&mut h, "removed");
        let pane = source(&h, "right.txt").interact_rect;
        let marks = brackets::marks(&h);
        assert_eq!(marks.len(), 2);
        assert!(marks.iter().all(|mark| pane.contains(mark.center())));
        brackets::jump(&mut h);
        assert_eq!(selection(&h, "right.txt"), 8..8);
        toggle(&mut h);
        assert_eq!(selection(&h, "right.txt"), 8..8);
        brackets::jump(&mut h);
        let end = draft.chars().count() - 1;
        assert_eq!(selection(&h, "right.txt"), end..end);
        assert_eq!(texts(&h), ["# Header\n", draft]);
    }
    Ok(())
}

#[test]
fn changes_mode_marks_the_line_and_the_word_beside_removed_lines() -> io::Result<()> {
    for side in [false, true] {
        let temp = tempfile::tempdir()?;
        let mut h = fixture(temp.path())?;
        h.state_mut().settings.split_diff = side;
        click_source(&mut h, "right.txt");
        command(&mut h, Key::A);
        let draft = "shared\n값 = shared;";
        type_text(&mut h, draft);
        toggle(&mut h);
        wait(&mut h, "removed");
        brackets::select(&mut h, "right.txt", 12, 12);
        let pane = source(&h, "right.txt").interact_rect;
        let words = look::boxes(&h, theme::palette(&h.ctx).wash(0.35));
        assert_eq!(words.len(), 2, "{words:?}");
        assert!(words.iter().all(|word| pane.contains(word.center())));
        let edges = look::band(&h);
        let [top, bottom] = [edges[0][0].y, edges[1][0].y];
        assert!(
            (top..bottom).contains(&words[1].center().y),
            "{edges:?} {words:?}"
        );
        assert!(!(top..bottom).contains(&words[0].center().y));
        assert_eq!(texts(&h), ["# Header\n", draft]);
    }
    Ok(())
}

#[test]
fn changes_mode_scrolls_both_sides_beside_their_numbers_unless_diffs_are_wrapped() -> io::Result<()>
{
    let painted = |h: &Window, text: &str| {
        let shapes = h.output().shapes.iter().filter(|shape| {
            matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text() == text)
                && shape.clip_rect.right() > 800.
        });
        let places = shapes.map(|shape| (shape.shape.visual_bounding_rect(), shape.clip_rect));
        places.collect::<Vec<_>>()
    };
    for side in [false, true] {
        let temp = tempfile::tempdir()?;
        let mut h = fixture(temp.path())?;
        let root = h.state().workspace.clone().unwrap();
        let old = format!("{}end", "before ".repeat(90));
        let shared = "shared\n".repeat(90);
        fs::write(root.join("right.txt"), format!("{old}\n{shared}"))?;
        git(&root, &["add", "right.txt"]);
        git(&root, &["commit", "-qm", "long"]);
        h.state_mut().review.invalidate();
        h.state_mut().settings.split_diff = side;
        click_source(&mut h, "right.txt");
        command(&mut h, Key::A);
        let new = "after ".repeat(60);
        type_text(&mut h, &format!("{new}\n{shared}"));
        // The editor's own switch does not count here.
        h.state_mut().settings.word_wrap = true;
        toggle(&mut h);
        // The first change is shown at the top, although the cursor is at the end.
        wait(&mut h, &old);
        super::brackets::select(&mut h, "right.txt", 0, 0);
        let id = editor_view::id(&root, Path::new("right.txt"));
        let rows = |h: &Window| {
            let kept = crate::workbench::text_layout::Kept::load(&h.ctx, id);
            kept.layout.unwrap().galley.rows.len()
        };
        let offset = |h: &Window| {
            let at = h
                .ctx
                .data(|d| d.get_temp::<egui::Vec2>(id.with("changes-scroll")));
            at.unwrap()
        };
        assert_eq!(rows(&h), 92);
        assert_eq!(offset(&h).x, 0.);
        let beside = [painted(&h, "1 −"), painted(&h, "+"), painted(&h, "2")];
        assert!(beside.iter().all(|found| found.len() == 1), "{beside:?}");
        let label = h.get_by_label(&old).rect();

        // To the end of the longer line, which is not in the editor's own text.
        let over = source(&h, "right.txt").interact_rect.center();
        let wheel = |h: &mut Window, delta: egui::Vec2| {
            h.input_mut().events.extend([
                Event::PointerMoved(over),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta,
                    modifiers: Default::default(),
                },
            ]);
            h.run_steps(16);
        };
        wheel(&mut h, vec2(-20_000., 0.));
        let far = offset(&h).x;
        assert!(far > 1000., "{far}");
        // Nor does the view move while the longer line is out of it.
        wheel(&mut h, vec2(0., -400.));
        assert!(h.query_by_label(&old).is_none());
        assert_eq!(offset(&h).x, far);
        wheel(&mut h, vec2(0., 500.));
        assert_eq!(
            [painted(&h, "1 −"), painted(&h, "+"), painted(&h, "2")],
            beside
        );
        let now = h.get_by_label(&old).rect();
        assert!((label.left() - now.left() - far).abs() < 1.);
        let (place, clip) = painted(&h, &old)[0];
        assert!(clip.left() > beside[0][0].0.right() - 1.);
        assert!(place.right() < clip.right(), "{place:?} in {clip:?}");
        if side {
            assert!(clip.right() < source(&h, "right.txt").interact_rect.left());
        }

        // The cursor is found in its own half.
        for (key, left) in [(Key::End, false), (Key::Home, true)] {
            h.key_press(key);
            h.run_steps(4);
            assert_eq!(offset(&h).x == 0., left, "{key:?}");
            let cursor = h.output().platform_output.ime.unwrap().cursor_rect;
            let pane = source(&h, "right.txt").interact_rect.expand(1.);
            assert!(pane.contains_rect(cursor), "{cursor:?} in {pane:?}");
        }
        h.state_mut().settings.diff_word_wrap = true;
        h.run_steps(3);
        assert!(rows(&h) > 92);
        assert_eq!(offset(&h).x, 0.);
    }
    Ok(())
}

#[test]
fn changes_mode_clicking_the_other_group_keeps_both_views_and_refreshes_the_baseline()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = fixture(temp.path())?;
    let root = h.state().workspace.clone().unwrap();
    click_source(&mut h, "right.txt");
    command(&mut h, Key::A);
    type_text(&mut h, "unsaved");
    click(&mut h, "Changes", true);
    wait(&mut h, "No uncommitted changes.");
    assert!(matches!(h.state().front_tab(),Some(Tab::File(p)) if p==Path::new("left.md")));
    command(&mut h, Key::A);
    type_text(&mut h, "# Left draft");
    click(&mut h, "Changes", false);
    wait(&mut h, "first before");
    assert_eq!(h.state().benches[&root].changes.len(), 2);
    command(&mut h, Key::A);
    let old_selection = selection(&h, "right.txt");
    git(&root, &["commit", "-qm", "update baseline"]);
    h.state_mut().review.invalidate();
    wait(&mut h, "index only");
    assert!(h.query_by_label("first before").is_none());
    assert_eq!(selection(&h, "right.txt"), old_selection);
    assert_eq!(texts(&h), ["# Left draft", "unsaved"]);
    command(&mut h, Key::S);
    assert_eq!(fs::read_to_string(root.join("right.txt"))?, "unsaved");
    assert_eq!(fs::read_to_string(root.join("left.md"))?, "# Header\n");
    Ok(())
}

#[test]
fn changes_mode_restores_the_markdown_surface_and_routes_find_to_the_live_source() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let mut h = fixture(temp.path())?;
    click_source(&mut h, "left.md");
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::V);
    h.run_steps(4);
    h.get_by_label("Header");
    toggle(&mut h);
    wait(&mut h, "No uncommitted changes.");
    command(&mut h, Key::F);
    type_text(&mut h, "Header");
    h.get_by_label("1 found");
    assert!(h.query_by_label("Find in markdown preview").is_none());
    h.key_press(Key::Escape);
    h.run_steps(3);
    toggle(&mut h);
    h.get_by_label("Header");
    assert!(h.state().previews.contains(Path::new("left.md")));
    assert!(!h.state().has_edits());
    Ok(())
}

#[test]
fn changes_mode_does_not_steal_a_binding_from_plain_folders_or_another_input() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = split(
        temp.path(),
        [("left.txt", "first"), ("right.txt", "last")],
        false,
    )?;
    bind(&mut h, Key::A, Modifiers::COMMAND);
    click_source(&mut h, "right.txt");
    command(&mut h, Key::A);
    assert_eq!(selection(&h, "right.txt"), 0..4);
    assert!(h.query_by_role_and_label(Role::Button, "Changes").is_none());
    let git_root = tempfile::tempdir()?;
    let mut h = fixture(git_root.path())?;
    click_source(&mut h, "right.txt");
    command(&mut h, Key::F);
    type_text(&mut h, "disk");
    toggle(&mut h);
    h.get_by_label("1 found");
    let root = h.state().workspace.as_ref().unwrap();
    assert!(h.state().benches[root].changes.is_empty());
    Ok(())
}

#[test]
fn changes_mode_can_be_bound_from_the_editors_shortcut_list() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = fixture(temp.path())?;
    let name = shortcuts::name(Command::ToggleChangesView);
    let app = h.state_mut();
    app.settings.shortcuts.remove(&name);
    app.page = Page::Settings;
    app.settings_pane = crate::settings::Pane::Shortcuts;
    app.shortcut_search = "diff viewer".into();
    h.run_steps(3);
    h.get_by_label("Editors");
    h.get_by_label("Editor only");
    h.get_by_label("Add shortcut for Toggle changes view")
        .click();
    h.run_steps(3);
    h.key_press(Key::F9);
    h.run_steps(3);
    assert_eq!(
        h.state().settings.shortcuts[&name].chords()[0].keys(),
        Some((Modifiers::NONE, Some(Key::F9)))
    );
    h.state_mut().page = Page::Workbench;
    h.run_steps(3);
    click_source(&mut h, "right.txt");
    h.key_press(Key::F9);
    wait(&mut h, "first before");
    assert_eq!(texts(&h)[1], "disk only\n");
    Ok(())
}

#[test]
fn changes_mode_consumes_the_assigned_chord_once_and_preserves_undo() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = fixture(temp.path())?;
    let root = h.state().workspace.clone().unwrap();
    click_source(&mut h, "right.txt");
    command(&mut h, Key::A);
    type_text(&mut h, "a new draft");
    h.run_steps(40);
    bind(&mut h, Key::Z, Modifiers::COMMAND);
    for pressed in [true, true, false] {
        h.input_mut().events.push(Event::Key {
            key: Key::Z,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        });
        h.run_steps(2);
    }
    assert_eq!(h.state().benches[&root].changes.len(), 1);
    assert_eq!(texts(&h)[1], "a new draft");
    wait(&mut h, "first before");
    command(&mut h, Key::Z);
    assert!(h.state().benches[&root].changes.is_empty());
    assert_eq!(texts(&h)[1], "a new draft");
    bind(&mut h, Key::F8, Modifiers::NONE);
    command(&mut h, Key::Z);
    assert_eq!(texts(&h)[1], "disk only\n");
    Ok(())
}

#[test]
fn changes_mode_takes_the_editors_keys_in_the_draft() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = fixture(temp.path())?;
    click_source(&mut h, "right.txt");
    command(&mut h, Key::A);
    toggle(&mut h);
    wait(&mut h, "first before");
    h.key_press(Key::Tab);
    h.run_steps(3);
    assert_eq!(texts(&h)[1], "  disk only\n");
    command(&mut h, Key::Z);
    assert_eq!(texts(&h)[1], "disk only\n");
    assert_eq!(selection(&h, "right.txt"), 0..10);
    Ok(())
}

#[test]
fn changes_mode_does_not_apply_a_pending_read_to_a_reopened_tab() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = fixture(temp.path())?;
    click_source(&mut h, "right.txt");
    let root = h.state().workspace.clone().unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, Command::ToggleChangesView);
    h.run_steps(1);
    assert!(
        h.state().benches[&root]
            .changes
            .contains_key(Path::new("right.txt"))
    );
    h.state_mut().close_tab(&root, 1);
    fs::write(root.join("right.txt"), "replacement")?;
    h.state_mut()
        .explorer
        .as_mut()
        .unwrap()
        .preview("right.txt".into())?;
    h.state_mut()
        .benches
        .get_mut(&root)
        .unwrap()
        .reveal(Tab::File("right.txt".into()));
    h.run_steps(8);
    assert!(h.state().benches[&root].changes.is_empty());
    assert!(h.query_by_label("first before").is_none());
    assert_eq!(texts(&h)[1], "replacement");
    Ok(())
}

#[test]
fn changes_mode_binary_head_and_new_files_keep_the_unsaved_working_copy() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = fixture(temp.path())?;
    let root = h.state().workspace.clone().unwrap();
    click_source(&mut h, "right.txt");
    command(&mut h, Key::A);
    type_text(&mut h, "only the draft");
    fs::write(root.join("right.txt"), b"binary\0bytes")?;
    git(&root, &["add", "right.txt"]);
    git(&root, &["commit", "-qm", "binary"]);
    fs::write(root.join("right.txt"), "disk only\n")?;
    toggle(&mut h);
    wait(
        &mut h,
        "Could not compare with Git. This file contains binary data.",
    );
    assert_eq!(texts(&h)[1], "only the draft");
    git(&root, &["rm", "--cached", "right.txt"]);
    git(&root, &["commit", "-qm", "remove old path"]);
    click(&mut h, "Refresh changes", false);
    wait(&mut h, "New file → Unsaved edits");
    assert_eq!(texts(&h)[1], "only the draft");
    assert_eq!(fs::read_to_string(root.join("right.txt"))?, "disk only\n");
    assert_eq!(git(&root, &["status", "--porcelain"]), "?? right.txt");
    Ok(())
}

#[test]
fn changes_mode_original_is_read_only_and_the_modified_cursor_follows_the_padded_rows()
-> io::Result<()> {
    for split in [false, true] {
        let temp = tempfile::tempdir()?;
        let mut h = fixture(temp.path())?;
        h.state_mut().settings.split_diff = split;
        click_source(&mut h, "right.txt");
        toggle(&mut h);
        wait(&mut h, "first before");
        h.get_by_label("first before").click();
        h.run_steps(3);
        type_text(&mut h, "discard");
        assert_eq!(texts(&h)[1], "disk only\n");
        let pos = h
            .output()
            .shapes
            .iter()
            .find_map(|s| {
                if let egui::Shape::Text(text) = &s.shape
                    && text.galley.text() == "disk only\n"
                {
                    return Some(
                        text.galley
                            .pos_from_cursor(egui::text::CCursor::new(4))
                            .center()
                            + text.pos.to_vec2(),
                    );
                }
                None
            })
            .expect("editable text");
        for pressed in [true, false] {
            h.input_mut().events.extend([
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
            h.run_steps(2);
        }
        type_text(&mut h, "!");
        assert_eq!(texts(&h)[1], "disk! only\n");
        assert_eq!(selection(&h, "right.txt"), 5..5);
        toggle(&mut h);
        assert_eq!(selection(&h, "right.txt"), 5..5);
        command(&mut h, Key::S);
        let root = h.state().workspace.as_ref().unwrap();
        assert_eq!(fs::read_to_string(root.join("right.txt"))?, "disk! only\n");
    }
    Ok(())
}

#[test]
fn changes_mode_decodes_utf16_head_and_reveals_a_difference_below_the_fold() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = fixture(temp.path())?;
    let root = h.state().workspace.clone().unwrap();
    let prefix = "shared line\n".repeat(180);
    let old = format!("{prefix}원본 텍스트\n");
    let raw = std::iter::once(0xfeff)
        .chain(old.replace('\n', "\r\n").encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    fs::write(root.join("right.txt"), &raw)?;
    git(&root, &["add", "right.txt"]);
    git(&root, &["commit", "-qm", "UTF-16 baseline"]);
    click_source(&mut h, "right.txt");
    command(&mut h, Key::A);
    let draft = format!("{prefix}바꾸는 중\n");
    type_text(&mut h, &draft);
    // Start with the caret far away from the edit. An in-flight baseline
    // invalidated before the next frame must still scroll to that edit.
    brackets::select(&mut h, "right.txt", 0, 0);
    h.key_press(Key::F8);
    h.run_steps(1);
    h.state_mut().review.invalidate();
    wait(&mut h, "원본 텍스트");
    // Let the animated ScrollArea finish after the first visible frame.
    h.run_steps(24);
    assert_eq!(texts(&h)[1], draft);
    assert_eq!(fs::read(root.join("right.txt"))?, raw);
    let view = editor_view::id(&root, Path::new("right.txt")).with("changes-scroll");
    assert!(h.ctx.data(|d| d.get_temp::<egui::Vec2>(view)).unwrap().y > 500.);
    let row = h.get_by_label("원본 텍스트").rect();
    assert!(
        source(&h, "right.txt")
            .interact_rect
            .y_range()
            .contains(row.center().y)
    );
    assert_eq!(selection(&h, "right.txt"), 0..0);
    Ok(())
}

#[test]
fn changes_mode_needs_a_named_text_document_and_a_live_worktree_marker() -> io::Result<()> {
    use crate::{document::Document, workbench::changes_mode};
    // Another window each time, as nothing says here that the disk changed.
    let available = |root: &Path, doc: &Document, untitled| {
        changes_mode::available(&Default::default(), root, doc, untitled)
    };
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let dir = cap_std::fs::Dir::open_ambient_dir(root, cap_std::ambient_authority())?;
    fs::write(root.join("text"), "content")?;
    let doc = Document::open(&dir, "text".into())?;
    assert!(!available(root, &doc, false));
    git(root, &["init", "-q", "-b", "main"]);
    assert!(available(root, &doc, false));
    assert!(!available(root, &doc, true));
    for (path, expected) in [
        ("demo.IPYNB", false),
        ("x.AVIF", false),
        ("x.m4v", false),
        ("doc.pdf", false),
        ("x.svg", true),
        ("table.csv", true),
    ] {
        fs::write(root.join(path), "valid text")?;
        let doc = Document::open(&dir, path.into())?;
        assert_eq!(available(root, &doc, false), expected, "{path}");
    }
    fs::write(root.join("binary"), b"abc\0def")?;
    let binary = Document::open_anyway(&dir, "binary".into())?;
    assert!(!available(root, &binary, false));
    Ok(())
}

#[test]
fn diff_preferences_keep_editor_spaces_cursor_and_the_index_in_both_layouts() -> io::Result<()> {
    for split in [false, true] {
        let temp = tempfile::tempdir()?;
        let mut h = fixture(temp.path())?;
        let root = h.state().workspace.clone().unwrap();
        h.state_mut().settings.split_diff = split;
        let index = fs::read(root.join(".git/index"))?;
        click_source(&mut h, "right.txt");
        command(&mut h, Key::A);
        let draft = "   first before  \nremoved\n\tshared\nlast before   \n";
        type_text(&mut h, draft);
        command(&mut h, Key::A);
        toggle(&mut h);
        wait(&mut h, "Whitespace Off");
        let selected = selection(&h, "right.txt");
        assert_eq!(selected, 0..draft.chars().count());
        assert_eq!(h.query_by_label("first before").is_some(), split);
        click(&mut h, "Whitespace Off", false);
        h.get_by_label("first before");
        assert!(h.state().settings.diff_show_whitespace);
        click(&mut h, "Whitespace On", false);
        assert_eq!(h.query_by_label("first before").is_some(), split);
        assert_eq!(texts(&h), ["# Header\n", draft]);
        assert_eq!(selection(&h, "right.txt"), selected);
        assert!(h.state().has_edits());
        assert_eq!(fs::read(root.join(".git/index"))?, index);
        assert_eq!(fs::read_to_string(root.join("right.txt"))?, "disk only\n");
    }
    Ok(())
}
