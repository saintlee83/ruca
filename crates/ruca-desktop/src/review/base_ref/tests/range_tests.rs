use super::*;
use crate::{review::file::Source, tabs::Tab};
use egui::{Event, Key, Modifiers, PointerButton};

fn click(h: &mut Window, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(4);
}

fn text(h: &mut Window, value: &str) {
    h.input_mut().events.push(Event::Text(value.into()));
    h.run_steps(2);
}

fn select(h: &mut Window, first: u32, last: u32) {
    for (line, pressed) in [(first, true), (last, false)] {
        let pos = h
            .get_by_label(&format!("Add note on file:{line}"))
            .rect()
            .center();
        h.input_mut().events.extend([
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
        h.run_steps(3);
    }
    h.get_by_label("file:1-3");
}

fn copy(h: &mut Window, label: &str, expected: &str) {
    h.get_by_label(label).click();
    h.run_steps(1);
    assert!(
        h.output()
            .platform_output
            .commands
            .contains(&egui::OutputCommand::CopyText(expected.to_owned())),
        "{label}"
    );
    h.run_steps(3);
}

#[test]
fn a_staged_file_range_can_be_edited_copied_restored_and_handed_off_without_other_scopes()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = fixture(root.path())?;
    fs::write(path.join("file"), "index 1\nindex 2\nindex 3\n")?;
    git(&path, &["add", "file"]);
    fs::write(path.join("file"), "disk 1\ndisk 2\ndisk 3\n")?;
    h.state_mut().settings.split_diff = true;
    h.state_mut().settings.staged_first = true;
    h.state_mut().review.invalidate();
    finish_reads(&mut h);
    h.get_all_by_label("file").next().unwrap().click();
    h.run_steps(4);
    finish_reads(&mut h);
    h.get_by_label_contains("+index 1");
    select(&mut h, 3, 1);
    text(&mut h, "first comment");
    click(&mut h, "Add note");
    let note = &h.state().review.notes[&path][0];
    assert_eq!(
        (note.start_line, note.line, note.source.as_ref()),
        (Some(1), 3, Some(&Source::Staged))
    );
    assert!(matches!(h.state().front_tab(),Some(Tab::Diff(view)) if !view.preview));
    copy(&mut h, "Copy note on file:1-3", "file:1-3: first comment");
    copy(
        &mut h,
        "Copy notes",
        "Review notes on the current changes:\n- file:1-3: first comment\n",
    );

    h.state_mut().right_sidebar_open = false;
    h.state_mut().review.notes.get_mut(&path).unwrap()[0].sent = true;
    h.run_steps(3);
    click(&mut h, "first comment");
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    text(&mut h, "temporary");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state().review.notes[&path][0].text, "first comment");
    assert!(h.state().review.notes[&path][0].sent);

    click(&mut h, "first comment");
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    text(&mut h, "changed");
    h.key_press(Key::Enter);
    h.run_steps(3);
    let note = &h.state().review.notes[&path][0];
    assert_eq!(
        (note.start_line, note.line, note.text.as_str(), note.sent),
        (Some(1), 3, "changed", false)
    );
    copy(&mut h, "Copy note 1", "file:1-3: changed");
    let other = Note {
        source: Some(Source::Unstaged),
        text: "unrelated".into(),
        ..h.state().review.notes[&path][0].clone()
    };
    h.state_mut()
        .review
        .notes
        .get_mut(&path)
        .unwrap()
        .push(other);
    let ctx = h.ctx.clone();
    h.state_mut().save_state(&ctx);
    drop(h);

    let mut h = window(Store::new(root.path().join("state")))?;
    let note = &h.state().review.notes[&path][0];
    assert_eq!(
        (note.start_line, note.line, note.text.as_str()),
        (Some(1), 3, "changed")
    );
    click(&mut h, "Send to new agent");
    let prompt = h.state().agent_launch_prompt().unwrap();
    assert!(prompt.contains("file:1-3: changed") && !prompt.contains("unrelated"));
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.state().agent_launch_prompt().is_none());
    assert!(!h.state().review.notes[&path][0].sent);
    assert!(h.state().session_starts.is_empty());

    click(&mut h, "Send to Chat");
    assert!(matches!(h.state().front_tab(), Some(Tab::Chat)));
    let prompt = h.state().chat_panes[&path].composer();
    assert!(prompt.contains("file:1-3: changed") && !prompt.contains("unrelated"));
    assert!(h.state().review.notes[&path][0].sent && !h.state().review.notes[&path][1].sent);
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn a_delayed_delivery_only_marks_the_targeted_unchanged_range() {
    let mut review = Review::default();
    let owner = PathBuf::from("one");
    let other = PathBuf::from("two");
    let note = Note {
        path: "test".into(),
        source: None,
        selected_text: None,
        start_line: Some(2),
        line: 5,
        text: "review".into(),
        sent: false,
    };
    let later = Note {
        text: "review later".into(),
        ..note.clone()
    };
    let changed = Note {
        line: 6,
        ..note.clone()
    };
    review.notes.insert(
        owner.clone(),
        vec![note.clone(), later.clone(), changed.clone()],
    );
    review.notes.insert(other.clone(), vec![note.clone()]);
    let approved = message(std::slice::from_ref(&later));
    let handoff = Delivery(vec![note, later, changed]).included(&approved);
    review.delivered(&owner, handoff);
    assert_eq!(
        review.notes[&owner]
            .iter()
            .map(|n| n.sent)
            .collect::<Vec<_>>(),
        [false, true, false]
    );
    assert!(!review.notes[&other][0].sent);
}

#[test]
fn a_background_refresh_and_another_view_keep_a_note_with_text() -> io::Result<()> {
    for individual in [false, true] {
        let root = tempfile::tempdir()?;
        let (mut h, path, other) = fixture(root.path())?;
        fs::write(path.join("file"), "line one\nline two\nline three\n")?;
        h.state_mut().review.invalidate();
        finish_reads(&mut h);
        if individual {
            click(&mut h, "file");
        } else {
            h.state_mut()
                .benches
                .get_mut(&path)
                .unwrap()
                .reveal(Tab::Changes);
        }
        finish_reads(&mut h);
        select(&mut h, 1, 3);
        text(&mut h, "survives");
        h.state_mut().review.invalidate();
        finish_reads(&mut h);
        h.get_by_label("Add note");
        h.get_by_label("file:1-3");
        assert!(
            h.get_all_by_role(egui::accesskit::Role::MultilineTextInput)
                .any(|node| node.value().as_deref() == Some("survives"))
        );
        fs::write(path.join("file"), "different\n")?;
        h.state_mut().review.invalidate();
        finish_reads(&mut h);
        h.get_by_label("file:1-3");
        if !individual {
            click(&mut h, "Staged");
            finish_reads(&mut h);
            click(&mut h, "Unstaged");
            finish_reads(&mut h);
        }
        h.state_mut().select_workspace(other.clone());
        h.run_steps(3);
        finish_reads(&mut h);
        assert!(h.query_by_label("Add note").is_none());
        h.state_mut().select_workspace(path.clone());
        h.run_steps(3);
        finish_reads(&mut h);
        click(&mut h, "Add note");
        let note = &h.state().review.notes[&path][0];
        assert_eq!(
            (note.location().as_str(), note.text.as_str()),
            ("file:1-3", "survives")
        );
        assert!(!h.state().review.notes.contains_key(&other));
    }
    Ok(())
}

#[test]
fn graph_file_ranges_keep_the_historical_revision_in_copies_and_the_agent_prompt() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = fixture(root.path())?;
    fs::write(path.join("file"), "first\nsecond\nthird\n")?;
    git(&path, &["add", "file"]);
    git(&path, &["commit", "-qm", "range snapshot"]);
    let id = git(&path, &["rev-parse", "HEAD"]);
    fs::write(path.join("file"), "new working copy\n")?;
    h.state_mut().settings.split_diff = true;
    h.state_mut().right_sidebar_open = false;
    h.state_mut()
        .benches
        .get_mut(&path)
        .unwrap()
        .reveal(Tab::Graph);
    let row = format!("{} Test range snapshot", &id[..8]);
    wait(&mut h, "graph commit", |h| h.query_by_label(&row).is_some());
    click(&mut h, &row);
    wait(&mut h, "historical file", |h| {
        h.query_by_label("file M").is_some()
    });
    click(&mut h, "file M");
    wait(&mut h, "historical modified lines", |h| {
        h.query_by_label("Add note on file:3").is_some()
    });
    // A read that ends during the drag can move the lines.
    finish_reads(&mut h);
    select(&mut h, 1, 3);
    text(&mut h, "compare the snapshot");
    click(&mut h, "Add note");
    assert_eq!(
        h.state().review.notes[&path][0].source,
        Some(Source::Commit(id.clone()))
    );
    let formatted = format!("[commit {id}] file:1-3: compare the snapshot");
    copy(&mut h, "Copy note 1", &formatted);
    click(&mut h, "Send to new agent");
    let prompt = h.state().agent_launch_prompt().unwrap();
    assert!(prompt.contains(&formatted));
    assert!(!prompt.contains("new working copy"));
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(!h.state().review.notes[&path][0].sent);
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), id);
    assert_eq!(fs::read_to_string(path.join("file"))?, "new working copy\n");
    Ok(())
}

#[test]
fn markdown_excerpts_are_saved_copied_and_prefilled_as_one_review_item() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = fixture(root.path())?;
    let quote = format!("한글\n- unrelated: \"quoted\"\\{}", "abc ".repeat(24));
    let note = Note {
        path: "notes.md".into(),
        source: None,
        start_line: Some(2),
        line: 4,
        text: "check this".into(),
        selected_text: Some(quote.clone()),
        sent: false,
    };
    let expected = note.formatted();
    assert_eq!(expected.lines().count(), 1);
    assert!(expected.contains("notes.md:2-4 \"한글\\n- unrelated"));
    assert!(note.quote().unwrap().chars().count() <= 60);
    h.state_mut().review.notes.insert(path.clone(), vec![note]);
    h.state_mut()
        .benches
        .get_mut(&path)
        .unwrap()
        .reveal(Tab::Changes);
    finish_reads(&mut h);
    copy(&mut h, "Copy note on notes.md:2-4", &expected);
    let prompt = format!("Review notes:\n- {expected}\n");
    copy(&mut h, "Copy notes", &prompt);
    let ctx = h.ctx.clone();
    h.state_mut().save_state(&ctx);
    drop(h);
    let mut h = window(Store::new(root.path().join("state")))?;
    assert_eq!(
        h.state().review.notes[&path][0].selected_text.as_ref(),
        Some(&quote)
    );
    click(&mut h, "Send to new agent");
    assert_eq!(
        h.state().agent_launch_prompt().unwrap().trim(),
        prompt.trim()
    );
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(!h.state().review.notes[&path][0].sent);
    assert!(h.state().session_starts.is_empty());
    click(&mut h, "Send to Chat");
    assert!(
        h.state().chat_panes[&path]
            .composer()
            .contains(prompt.trim())
    );
    assert!(h.state().review.notes[&path][0].sent);
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn a_refresh_waits_until_a_drag_over_the_patch_has_ended() -> io::Result<()> {
    for individual in [false, true] {
        let root = tempfile::tempdir()?;
        let (mut h, path, _) = fixture(root.path())?;
        fs::write(path.join("file"), "line one\nline two\nline three\n")?;
        h.state_mut().review.invalidate();
        finish_reads(&mut h);
        if individual {
            click(&mut h, "file");
        } else {
            h.state_mut()
                .benches
                .get_mut(&path)
                .unwrap()
                .reveal(Tab::Changes);
        }
        finish_reads(&mut h);
        let at = |h: &Window, line: u32| {
            let label = format!("Add note on file:{line}");
            h.get_by_label(&label).rect().center()
        };
        let (first, last) = (at(&h, 1), at(&h, 3));
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        h.input_mut()
            .events
            .extend([Event::PointerMoved(first), button(first, true)]);
        h.run_steps(3);
        // The same line numbers would now be other lines.
        fs::write(
            path.join("file"),
            "zero\nhalf\nline one\nline two\nline three\n",
        )?;
        h.state_mut().review.invalidate();
        // Long enough for a read; a file's own tab does not start one yet.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        h.run_steps(2);
        while h.state().review.diff.busy() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(10));
            h.run_steps(1);
        }
        h.input_mut().events.push(Event::PointerMoved(last));
        h.run_steps(3);
        h.get_by_label_contains("+line one");
        assert!(h.query_by_label_contains("+zero").is_none());
        assert_eq!(at(&h, 1), first);
        // The release still belongs to the lines dragged over.
        h.input_mut().events.push(button(last, false));
        h.step();
        assert!(h.query_by_label_contains("+zero").is_none());
        // The new patch follows, and a note for lines that moved does not stay on it.
        finish_reads(&mut h);
        h.run_steps(3);
        h.get_by_label_contains("+zero");
        assert!(h.query_by_label("Add note").is_none());
        assert!(h.state().review.notes.get(&path).is_none_or(Vec::is_empty));
    }
    Ok(())
}
