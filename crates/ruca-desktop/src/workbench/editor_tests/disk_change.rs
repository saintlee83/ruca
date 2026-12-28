//! Drive the real split editors, including keyboard input immediately after
//! dismissing a modal. These fixtures only read and write a disposable project.
use super::*;
use std::time::{Duration, Instant};

fn start(root: &Path, down: bool) -> io::Result<(Window, PathBuf)> {
    let mut h = split(root, [("a.txt", "base"), ("b.txt", "second")], down)?;
    let folder = h.state().workspace.clone().unwrap();
    click_source(&mut h, "a.txt");
    command(&mut h, Key::A);
    type_text(&mut h, "one\nabc\nend");
    h.key_press(Key::ArrowLeft);
    h.run_steps(2);
    fs::write(folder.join("a.txt"), "one\non disk\nend")?;
    Ok((h, folder))
}

fn wait(h: &mut Window, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    h.run_steps(3);
    while h.query_by_label(label).is_none() {
        assert!(Instant::now() < deadline, "waiting for {label}");
        h.step();
    }
    h.run_steps(2);
}

fn refresh(h: &mut Window) -> io::Result<()> {
    h.state_mut().explorer.as_mut().unwrap().refresh();
    crate::tests::documents_read(h);
    h.run_steps(3);
    Ok(())
}

fn compare(h: &mut Window) {
    h.get_by_label("Compare").click();
    wait(h, "Disk version");
    h.get_by_label("File changed on disk");
}

fn choose(h: &mut Window, label: &str) {
    let y = h.get_by_label("Cancel").rect().center().y;
    h.get_all_by_role_and_label(Role::Button, label)
        .find(|b| (b.rect().center().y - y).abs() < 3.)
        .unwrap_or_else(|| panic!("missing {label} in the comparison footer"))
        .click();
    h.run_steps(4);
}

fn due(h: &mut Window) {
    h.state_mut().settings.autosave = true;
    h.state_mut().edited_at = Some(Instant::now() - Duration::from_secs(12));
    h.run_steps(3);
}

#[test]
fn compare_reads_again_aligns_changes_and_escape_preserves_the_source_cursor() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, root) = start(temp.path(), false)?;
    refresh(&mut h)?;
    fs::write(root.join("a.txt"), "one\nnewer disk\nend")?;
    compare(&mut h);
    let disk = h.get_by_label("newer disk").rect();
    let mine = h.get_by_label("abc").rect();
    assert!(disk.right() < mine.left());
    assert!((disk.center().y - mine.center().y).abs() < 2.);
    command(&mut h, Key::S);
    command(&mut h, Key::W);
    type_text(&mut h, "not for the draft");
    h.get_by_label("File changed on disk");
    assert_eq!(texts(&h), ["one\nabc\nend", "second"]);
    assert_eq!(
        fs::read_to_string(root.join("a.txt"))?,
        "one\nnewer disk\nend"
    );
    h.key_press(Key::Escape);
    h.run_steps(4);
    assert!(!h.state().disk_change.comparing());
    assert!(source(&h, "a.txt").has_focus());
    type_text(&mut h, "한");
    assert_eq!(texts(&h), ["one\nabc\nen한d", "second"]);
    compare(&mut h);
    choose(&mut h, "Cancel");
    assert!(source(&h, "a.txt").has_focus());
    assert!(h.state().explorer.as_ref().unwrap().documents[0].stale);
    Ok(())
}

#[test]
fn keep_rebases_the_draft_and_restarts_the_full_autosave_delay() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, root) = start(temp.path(), true)?;
    refresh(&mut h)?;
    compare(&mut h);
    h.state_mut().settings.final_newline = true;
    h.state_mut().explorer.as_mut().unwrap().documents[1]
        .text
        .push('!');
    due(&mut h);
    assert_eq!(fs::read_to_string(root.join("b.txt"))?, "second!\n");
    assert_eq!(texts(&h)[0], "one\nabc\nend");
    h.state_mut().settings.autosave_delay_ms = 10_000;
    choose(&mut h, "Keep My Edits");
    assert!(h.query_by_label("Compare").is_none());
    assert!(source(&h, "a.txt").has_focus());
    assert!(h.state().has_edits());
    let ctx = h.ctx.clone();
    let kept = h.state().edited_at.expect("Keep resumes autosave");
    h.state_mut()
        .autosave_at(&ctx, kept + Duration::from_secs(9));
    assert_eq!(fs::read_to_string(root.join("a.txt"))?, "one\non disk\nend");
    h.state_mut()
        .autosave_at(&ctx, kept + Duration::from_secs(10));
    assert_eq!(fs::read_to_string(root.join("a.txt"))?, "one\nabc\nend\n");
    assert!(!h.state().has_edits());
    Ok(())
}

#[test]
fn decisions_are_bound_to_reviewed_bytes_and_a_readable_file() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, root) = start(temp.path(), false)?;
    let file = root.join("a.txt");
    refresh(&mut h)?;
    compare(&mut h);
    fs::write(&file, "again")?;
    choose(&mut h, "Keep My Edits");
    wait(&mut h, "again");
    h.get_by_label_contains("The file changed again.");
    assert_eq!(texts(&h)[0], "one\nabc\nend");
    fs::remove_file(&file)?;
    choose(&mut h, "Reload from Disk");
    wait(&mut h, "Retry");
    h.get_by_label_contains("Could not read the file from disk");
    assert_eq!(texts(&h)[0], "one\nabc\nend");
    assert!(!file.exists());
    fs::write(&file, [0, 1, 2])?;
    h.get_by_label("Retry").click();
    wait(&mut h, "Retry");
    h.get_by_label_contains("binary data");
    fs::write(&file, "replacement")?;
    h.get_by_label("Retry").click();
    wait(&mut h, "replacement");
    choose(&mut h, "Reload from Disk");
    assert_eq!(texts(&h), ["replacement", "second"]);
    assert!(!h.state().has_edits());
    Ok(())
}

#[test]
fn reload_undo_recovers_the_draft_selection_and_conflict_after_a_watcher_echo() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, root) = start(temp.path(), false)?;
    refresh(&mut h)?;
    compare(&mut h);
    choose(&mut h, "Reload from Disk");
    assert!(source(&h, "a.txt").has_focus());
    assert_eq!(texts(&h)[0], "one\non disk\nend");
    refresh(&mut h)?;
    h.get_by_label("Undo").click();
    h.run_steps(4);
    assert_eq!(texts(&h), ["one\nabc\nend", "second"]);
    assert!(source(&h, "a.txt").has_focus());
    type_text(&mut h, "!");
    assert_eq!(texts(&h)[0], "one\nabc\nen!d");
    due(&mut h);
    h.get_by_label("Compare");
    assert_eq!(fs::read_to_string(root.join("a.txt"))?, "one\non disk\nend");
    Ok(())
}

#[test]
fn checks_and_save_detect_conflicts_even_when_file_watching_is_unavailable() -> io::Result<()> {
    for method in ["Reload", "Save", "Autosave"] {
        let temp = tempfile::tempdir()?;
        let (mut h, root) = start(temp.path(), true)?;
        h.state_mut().settings.final_newline = true;
        match method {
            "Reload" => {
                h.get_all_by_label("Reload")
                    .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
                    .unwrap()
                    .click();
                h.run_steps(3);
                assert!(h.query_by_label("Unsaved Changes").is_none());
            }
            "Save" => command(&mut h, Key::S),
            _ => due(&mut h),
        }
        h.get_by_label("Compare");
        assert_eq!(texts(&h)[0], "one\nabc\nend");
        assert_eq!(fs::read_to_string(root.join("a.txt"))?, "one\non disk\nend");
    }
    Ok(())
}

#[test]
fn comparison_follows_the_clicked_split_and_never_applies_to_a_different_front() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, root) = start(temp.path(), false)?;
    click_source(&mut h, "b.txt");
    command(&mut h, Key::A);
    type_text(&mut h, "my other draft");
    refresh(&mut h)?;
    // The left editor is visible, but the right owns the keyboard.
    assert_eq!(h.state().explorer.as_ref().unwrap().active, 1);
    compare(&mut h);
    assert_eq!(h.state().explorer.as_ref().unwrap().active, 0);
    assert!(h.get_by_label("on disk").rect().left() < h.get_by_label("abc").rect().left());
    // A programmatic navigation may supersede the dialog, including its queued reads.
    h.state_mut().benches.get_mut(&root).unwrap().focus(1);
    h.run_steps(3);
    assert!(!h.state().disk_change.comparing());
    assert_eq!(texts(&h), ["one\nabc\nend", "my other draft"]);
    assert_eq!(h.state().explorer.as_ref().unwrap().active, 1);
    assert!(!source(&h, "a.txt").has_focus());
    h.get_by_label("Overwrite").click();
    h.run_steps(4);
    assert_eq!(fs::read_to_string(root.join("a.txt"))?, "one\nabc\nend");
    assert_eq!(fs::read_to_string(root.join("b.txt"))?, "second");
    assert!(source(&h, "a.txt").has_focus());
    Ok(())
}

#[test]
fn stale_reload_undo_never_replaces_newer_work_or_a_reopened_tab() -> io::Result<()> {
    for reopen in [false, true] {
        let temp = tempfile::tempdir()?;
        let (mut h, root) = start(temp.path(), false)?;
        refresh(&mut h)?;
        h.get_by_label("Reload from Disk").click();
        h.run_steps(4);
        if reopen {
            command(&mut h, Key::W);
            h.state_mut().next = Some(Navigation::File("a.txt".into()));
            h.run_steps(4);
        } else {
            command(&mut h, Key::A);
            type_text(&mut h, "newer edits");
        }
        h.get_by_label("Undo").click();
        h.run_steps(4);
        let explorer = h.state().explorer.as_ref().unwrap();
        let doc = &explorer.documents[explorer.active];
        assert_eq!(doc.path, Path::new("a.txt"));
        assert_eq!(
            doc.text,
            if reopen {
                "one\non disk\nend"
            } else {
                "newer edits"
            }
        );
        assert!(!doc.stale);
        assert_eq!(fs::read_to_string(root.join("a.txt"))?, "one\non disk\nend");
    }
    Ok(())
}

#[test]
fn a_second_write_after_keep_stops_the_next_autosave_before_it_touches_the_draft() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let (mut h, root) = start(temp.path(), false)?;
    refresh(&mut h)?;
    h.get_by_label("Keep My Edits").click();
    h.run_steps(4);
    type_text(&mut h, "!");
    fs::write(root.join("a.txt"), "late")?;
    h.state_mut().settings.final_newline = true;
    due(&mut h);
    h.get_by_label("Compare");
    assert_eq!(texts(&h)[0], "one\nabc\nen!d");
    assert_eq!(fs::read_to_string(root.join("a.txt"))?, "late");
    compare(&mut h);
    choose(&mut h, "Keep My Edits");
    type_text(&mut h, "?");
    due(&mut h);
    assert_eq!(fs::read_to_string(root.join("a.txt"))?, "one\nabc\nen!?d\n");
    Ok(())
}

#[test]
fn a_replacement_with_the_same_bytes_still_needs_a_new_decision() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, root) = start(temp.path(), false)?;
    refresh(&mut h)?;
    compare(&mut h);
    let file = root.join("a.txt");
    fs::rename(&file, root.join("original"))?;
    fs::write(&file, "one\non disk\nend")?;
    choose(&mut h, "Reload from Disk");
    wait(&mut h, "Disk version");
    h.get_by_label_contains("The file changed again.");
    assert_eq!(texts(&h)[0], "one\nabc\nend");
    h.get_by_label("Close comparison").click();
    h.run_steps(4);
    assert!(source(&h, "a.txt").has_focus());
    command(&mut h, Key::S);
    assert_eq!(fs::read_to_string(&file)?, "one\non disk\nend");
    Ok(())
}

#[test]
fn unmatched_lines_reserve_space_in_both_visible_columns() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, root) = start(temp.path(), false)?;
    fs::write(root.join("a.txt"), "one\nextra\nabc\nanother\nend")?;
    refresh(&mut h)?;
    compare(&mut h);
    for label in ["abc", "end"] {
        let positions: Vec<_> = h
            .get_all_by_label(label)
            .map(|n| n.rect().center())
            .collect();
        assert_eq!(positions.len(), 2);
        assert!(
            (positions[0].y - positions[1].y).abs() < 1.,
            "{label} at {positions:?}"
        );
    }
    Ok(())
}

#[test]
fn an_inactive_tab_can_detect_a_conflict_without_losing_the_active_input() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, root) = start(temp.path(), false)?;
    let tabs = h.state_mut().benches.get_mut(&root).unwrap();
    tabs.move_to_group(0, true, false, false);
    tabs.focus(tabs.index_of("file:b.txt").unwrap());
    h.run_steps(4);
    click_source(&mut h, "b.txt");
    command(&mut h, Key::A);
    type_text(&mut h, "sibling");
    due(&mut h);
    assert!(source(&h, "b.txt").has_focus());
    assert!(h.query_by_label("Compare").is_none());
    assert_eq!(fs::read_to_string(root.join("b.txt"))?, "sibling");
    assert_eq!(fs::read_to_string(root.join("a.txt"))?, "one\non disk\nend");
    h.get_by_role_and_label(Role::Button, "a.txt").click();
    h.run_steps(3);
    compare(&mut h);
    assert_eq!(texts(&h), ["one\nabc\nend", "sibling"]);
    Ok(())
}

#[test]
fn a_watcher_reverting_the_disk_to_base_cannot_restart_writes_under_comparison() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, root) = start(temp.path(), false)?;
    refresh(&mut h)?;
    compare(&mut h);
    // An external writer restores the original bytes in place. The watcher
    // clears the banner, but a user is still comparing the previous revision.
    let file = root.join("a.txt");
    fs::write(&file, "base")?;
    refresh(&mut h)?;
    assert!(!h.state().explorer.as_ref().unwrap().documents[0].stale);
    due(&mut h);
    assert_eq!(fs::read_to_string(&file)?, "base");
    choose(&mut h, "Reload from Disk");
    wait(&mut h, "base");
    h.get_by_label_contains("The file changed again.");
    assert_eq!(texts(&h)[0], "one\nabc\nend");
    choose(&mut h, "Cancel");
    assert!(source(&h, "a.txt").has_focus());
    Ok(())
}

mod utf16;

#[test]
fn overwrite_writes_a_file_deleted_on_disk_again_with_the_edits() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, root) = start(temp.path(), false)?;
    fs::remove_file(root.join("a.txt"))?;
    refresh(&mut h)?;
    h.get_by_label("Keep My Edits").click();
    h.run_steps(3);
    let said = h.state().error.clone().unwrap();
    assert!(said.contains("was deleted on disk"), "{said}");
    assert!(!root.join("a.txt").exists());
    h.state_mut().error = None;
    h.run_steps(2);
    h.get_by_label("Overwrite").click();
    h.run_steps(4);
    assert_eq!(h.state().error, None);
    assert_eq!(fs::read_to_string(root.join("a.txt"))?, "one\nabc\nend");
    assert!(!h.state().has_edits());
    assert!(h.query_by_label("Compare").is_none());
    Ok(())
}
