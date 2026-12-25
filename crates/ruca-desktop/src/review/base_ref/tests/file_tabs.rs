use super::*;
use crate::{
    review::file::{Mode, Request, Source, Target, View},
    tabs::{Tab, Tabs},
};
use egui::{Event, Key, Modifiers, PointerButton};

fn setup(root: &Path) -> io::Result<(Window, PathBuf, PathBuf)> {
    let (mut h, path, other) = fixture(root)?;
    h.state_mut()
        .benches
        .insert(path.clone(), Tabs::new(vec![Tab::Chat], 0));
    h.run_steps(3);
    Ok((h, path, other))
}

fn tabs(h: &Window) -> &Tabs {
    &h.state().benches[h.state().workspace.as_ref().unwrap()]
}

fn active(h: &Window) -> &View {
    let Some(Tab::Diff(view)) = tabs(h).front() else {
        panic!("expected a file diff")
    };
    view
}

fn click(h: &mut Window, row: &str) {
    h.get_by_label(row).click();
    h.run_steps(3);
}

fn double(h: &mut Window, row: &str) {
    let pos = h.get_by_label(row).rect().center();
    h.input_mut().events.push(Event::PointerMoved(pos));
    for pressed in [true, false, true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    h.run_steps(4);
}

fn patch(h: &mut Window, text: &str) {
    wait(h, text, |h| h.query_by_label_contains(text).is_some());
}

fn refresh(h: &mut Window) {
    h.state_mut().review.invalidate();
    finish_reads(h);
}

#[test]
fn clicks_reuse_the_preview_slot_and_double_click_keeps_the_requested_tab() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _) = setup(root.path())?;
    click(&mut h, "file");
    patch(&mut h, "+working");
    assert_eq!(active(&h).target.source, Source::Unstaged);
    assert!(active(&h).preview);
    assert_eq!(tabs(&h).front, 1);
    assert!(h.query_by_label_contains("+new file").is_none());
    click(&mut h, "untracked.txt");
    patch(&mut h, "+new file");
    assert_eq!(active(&h).target.source, Source::Untracked);
    assert!(active(&h).preview);
    assert_eq!(tabs(&h).list.len(), 2);
    assert_eq!(tabs(&h).front, 1);
    assert!(h.query_by_label_contains("+working").is_none());
    double(&mut h, "untracked.txt");
    assert!(!active(&h).preview);
    click(&mut h, "file");
    patch(&mut h, "+working");
    assert_eq!(tabs(&h).list.len(), 3);
    double(&mut h, "file (Unstaged)");
    assert!(!active(&h).preview);
    click(&mut h, "untracked.txt");
    assert_eq!(tabs(&h).front, 1);
    assert!(!active(&h).preview);
    assert_eq!(tabs(&h).list.len(), 3);
    patch(&mut h, "+new file");
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn staged_unstaged_and_committed_have_independent_identity_content_and_notes() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = setup(root.path())?;
    h.state_mut().settings.preview_tabs = false;
    h.state_mut().settings.staged_first = true;
    fs::write(path.join("file"), "indexed\n")?;
    git(&path, &["add", "file"]);
    fs::write(path.join("file"), "working again\n")?;
    refresh(&mut h);
    assert_eq!(h.get_all_by_label("file").count(), 2);
    h.get_all_by_label("file").next().unwrap().click();
    h.run_steps(3);
    patch(&mut h, "+indexed");
    assert_eq!(active(&h).target.source, Source::Staged);
    assert!(h.query_by_label_contains("+working again").is_none());
    h.state_mut().review.notes.insert(
        path.clone(),
        vec![Note {
            selected_text: None,
            start_line: None,
            path: "file".into(),
            source: Some(Source::Staged),
            line: 1,
            text: "review index".into(),
            sent: false,
        }],
    );
    label(&mut h, "Remove note 1");
    h.get_by_label("file · 1 review note");
    h.get_all_by_label("file").nth(1).unwrap().click();
    h.run_steps(3);
    patch(&mut h, "+working again");
    assert_eq!(active(&h).target.source, Source::Unstaged);
    assert!(h.query_by_label("Remove note 1").is_none());
    click(&mut h, "All changes");
    label(&mut h, "Committed file");
    click(&mut h, "Committed file");
    patch(&mut h, "+committed");
    let Source::Committed(revision) = &active(&h).target.source else {
        panic!()
    };
    assert_eq!(revision.reference, "refs/heads/main");
    assert!(h.query_by_label_contains("+working again").is_none());
    assert!(h.query_by_label_contains("+indexed").is_none());
    assert_eq!(tabs(&h).list.len(), 4);
    let key = active(&h).key().to_owned();
    pick(&mut h, "release");
    label(&mut h, "No committed changes since the base.");
    click(&mut h, "Refresh file diff");
    patch(&mut h, "+committed");
    assert_eq!(active(&h).key(), key);
    click(&mut h, "file (Staged)");
    label(&mut h, "Remove note 1");
    click(&mut h, "Remove note 1");
    assert!(h.state().review.notes[&path].is_empty());
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn split_from_row_preserves_both_group_orders_and_reopen_restores_the_slot() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = setup(root.path())?;
    h.get_by_label("file").click_modifiers(Modifiers::ALT);
    h.run_steps(4);
    patch(&mut h, "+working");
    assert_eq!(tabs(&h).group_fronts(), Some((0, 1)));
    assert!(!active(&h).preview);
    h.state_mut().benches.get_mut(&path).unwrap().focus(0);
    h.run_steps(3);
    h.get_by_label("untracked.txt").click_secondary();
    h.run_steps(3);
    click(&mut h, "Open to the Side");
    patch(&mut h, "+new file");
    assert_eq!(tabs(&h).group_indices(false), [0]);
    assert_eq!(tabs(&h).group_indices(true), [1, 2]);
    assert_eq!(tabs(&h).front, 2);
    assert!(!active(&h).preview);
    h.state_mut().benches.get_mut(&path).unwrap().focus(0);
    h.run_steps(3);
    click(&mut h, "file");
    assert_eq!(tabs(&h).group_fronts(), Some((0, 1)));
    assert_eq!(tabs(&h).front, 1);
    assert_eq!(tabs(&h).list.len(), 3);
    click(&mut h, "Close file (Unstaged)");
    assert_eq!(active(&h).target.path, "untracked.txt");
    finish_reads(&mut h);
    // Windows refuses to write a file that Git still reads, and nobody waits for the read of
    // the closed tab.
    wait(&mut h, "the write", |_| {
        fs::write(path.join("file"), "edited while closed\n").is_ok()
    });
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::T);
    h.run_steps(4);
    patch(&mut h, "+edited while closed");
    assert_eq!(tabs(&h).group_fronts(), Some((0, 1)));
    assert_eq!(tabs(&h).group_indices(true), [1, 2]);
    assert_eq!(tabs(&h).front, 1);
    assert_eq!(active(&h).target.path, "file");
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn viewed_state_survives_identical_reads_but_resets_after_a_change() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = setup(root.path())?;
    click(&mut h, "file");
    patch(&mut h, "+working");
    click(&mut h, "Viewed");
    assert!(active(&h).viewed());
    h.get_by_label("Expand file");
    assert!(h.query_by_label_contains("+working").is_none());
    click(&mut h, "Side by side");
    assert!(h.state().settings.split_diff);
    refresh(&mut h);
    assert!(active(&h).viewed());
    click(&mut h, "Expand file");
    h.get_by_label("Collapse file");
    click(&mut h, "Side by side");
    patch(&mut h, "+working");
    fs::write(path.join("file"), "newer\n")?;
    click(&mut h, "Refresh file diff");
    patch(&mut h, "+newer");
    assert!(!active(&h).viewed());
    fs::write(path.join("file"), "committed\n")?;
    refresh(&mut h);
    label(&mut h, "No changes for this file in this comparison.");
    assert!(h.query_by_label_contains("+newer").is_none());
    Ok(())
}

#[test]
fn a_rename_menu_opens_the_exact_pair_and_hidden_or_invalid_targets_cannot_replace_it()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, other) = setup(root.path())?;
    git(&path, &["mv", "file", "new name"]);
    refresh(&mut h);
    h.get_by_label("file -> new name").click_secondary();
    h.run_steps(3);
    click(&mut h, "View");
    patch(&mut h, "rename from file");
    assert_eq!(active(&h).target.old_path.as_deref(), Some("file"));
    assert_eq!(active(&h).target.path, "new name");
    let ctx = h.ctx.clone();
    for (owner, name) in [(&other, "untracked.txt"), (&path, "../other")] {
        h.state_mut().open_change(
            &ctx,
            owner,
            Request {
                target: Target {
                    path: name.into(),
                    old_path: None,
                    source: Source::Untracked,
                },
                mode: Mode::Preview,
            },
        );
    }
    assert_eq!(active(&h).target.path, "new name");
    click(&mut h, "new name");
    patch(&mut h, "+working");
    assert_eq!(active(&h).target.source, Source::Unstaged);
    assert!(active(&h).target.old_path.is_none());
    assert_eq!(tabs(&h).list.len(), 2);
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn restored_groups_keep_diff_targets_not_contents_and_ignore_invalid_or_duplicate_records()
-> io::Result<()> {
    use crate::state::SavedTab;
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = setup(root.path())?;
    let secret = "only in the working tree";
    fs::write(path.join("file"), format!("{secret}\n"))?;
    refresh(&mut h);
    double(&mut h, "file");
    patch(&mut h, secret);
    click(&mut h, "All changes");
    label(&mut h, "Committed file");
    h.get_by_label("Committed file")
        .click_modifiers(Modifiers::ALT);
    h.run_steps(4);
    patch(&mut h, "+committed");
    let key = active(&h).key().to_owned();
    let order = tabs(&h).list.iter().map(Tab::key).collect::<Vec<_>>();
    let fronts = tabs(&h).group_fronts().unwrap();
    finish_reads(&mut h);
    let mut saved = h.state().snapshot(&h.ctx);
    let strip = saved.workspaces.get_mut(path.to_str().unwrap()).unwrap();
    strip.tabs.push(SavedTab::Diff(active(&h).target.clone()));
    strip.tabs.push(SavedTab::Diff(Target {
        path: "../invalid".into(),
        old_path: None,
        source: Source::Untracked,
    }));
    assert!(!serde_json::to_string(&saved)?.contains(secret));
    drop(h);
    let profile = root.path().join("state");
    saved.store(&profile)?;
    fs::write(path.join("file"), "read after restart\n")?;
    git(&path, &["branch", "-f", "main", "HEAD"]);
    let mut h = window(Store::new(profile))?;
    patch(&mut h, "+read after restart");
    patch(&mut h, "+committed");
    assert_eq!(
        tabs(&h).list.iter().map(Tab::key).collect::<Vec<_>>(),
        order
    );
    assert_eq!(tabs(&h).group_fronts(), Some(fronts));
    assert_eq!(active(&h).key(), key);
    assert!(!active(&h).preview);
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn clean_previews_can_exchange_slots_with_files_but_dirty_buffers_are_never_replaced()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = setup(root.path())?;
    fs::write(path.join("guide.md"), "guide\n")?;
    refresh(&mut h);
    click(&mut h, "file");
    patch(&mut h, "+working");
    click(&mut h, "guide.md");
    assert!(matches!(tabs(&h).front(), Some(Tab::File(open)) if open == Path::new("guide.md")));
    assert_eq!(tabs(&h).list.len(), 2);
    click(&mut h, "file");
    patch(&mut h, "+working");
    assert_eq!(tabs(&h).list.len(), 2);
    assert!(h.state().explorer.as_ref().unwrap().documents.is_empty());
    click(&mut h, "guide.md");
    h.state_mut().settings.autosave = false;
    h.state_mut().explorer.as_mut().unwrap().documents[0]
        .text
        .push_str("unsaved");
    click(&mut h, "file");
    patch(&mut h, "+working");
    assert_eq!(tabs(&h).list.len(), 3);
    assert_eq!(
        h.state().explorer.as_ref().unwrap().documents[0].text,
        "guide\nunsaved"
    );
    assert_eq!(fs::read_to_string(path.join("guide.md"))?, "guide\n");
    click(&mut h, "Close file (Unstaged)");
    h.run_steps(3);
    let editor = tabs(&h).editor_id(&path, Path::new("guide.md"));
    assert!(matches!(tabs(&h).front(), Some(Tab::File(open)) if open == Path::new("guide.md")));
    assert!(
        h.ctx
            .memory(|memory| memory.has_focus(editor.with("source")))
    );
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn a_changed_row_under_a_held_pointer_cannot_open_its_replacement() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = setup(root.path())?;
    let pos = h.get_by_label("untracked.txt").rect().center();
    let press = |h: &mut Window, pressed| {
        h.input_mut().events.extend([
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
        h.run_steps(2);
    };
    press(&mut h, true);
    fs::rename(path.join("untracked.txt"), path.join("replacement.txt"))?;
    refresh(&mut h);
    assert!(
        h.get_by_role_and_label(egui::accesskit::Role::Button, "replacement.txt")
            .rect()
            .contains(pos)
    );
    press(&mut h, false);
    assert!(matches!(tabs(&h).front(), Some(Tab::Chat)));
    h.get_by_role_and_label(egui::accesskit::Role::Button, "replacement.txt")
        .click();
    h.run_steps(3);
    patch(&mut h, "+new file");
    assert_eq!(active(&h).target.path, "replacement.txt");
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn committed_listing_keeps_later_files_accessible_past_the_patch_cap() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = setup(root.path())?;
    fs::write(path.join("a-large"), "abc".repeat(100_000))?;
    fs::write(path.join("z-later"), "late addition\n")?;
    git(&path, &["add", "a-large", "z-later"]);
    git(&path, &["commit", "-qm", "large patch"]);
    refresh(&mut h);
    click(&mut h, "All changes");
    label(&mut h, "Committed z-later");
    click(&mut h, "Committed z-later");
    patch(&mut h, "+late addition");
    assert!(h.query_by_label_contains("+abcabc").is_none());
    assert!(!h.state().review.diff.busy());
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn returning_to_a_hidden_workspace_rereads_its_file_without_opening_the_panel() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, other) = setup(root.path())?;
    click(&mut h, "file");
    patch(&mut h, "+working");
    let key = active(&h).key().to_owned();
    finish_reads(&mut h);
    h.state_mut().right_sidebar_open = false;
    h.state_mut().select_workspace(other);
    h.run_steps(4);
    fs::write(path.join("file"), "edited outside\n")?;
    h.state_mut().select_workspace(path);
    h.run_steps(2);
    assert_eq!(active(&h).key(), key);
    patch(&mut h, "+edited outside");
    assert!(h.query_by_label_contains("+working").is_none());
    Ok(())
}

#[test]
fn open_to_the_side_moves_an_existing_diff_before_following_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = setup(root.path())?;
    click(&mut h, "file");
    patch(&mut h, "+working");
    let key = active(&h).key().to_owned();
    assert!(active(&h).preview);
    h.get_by_label("file").click_modifiers(Modifiers::ALT);
    h.run_steps(4);
    assert_eq!(tabs(&h).group_fronts(), Some((0, 1)));
    assert_eq!(tabs(&h).front, 1);
    assert_eq!(active(&h).key(), key);
    assert!(!active(&h).preview);
    assert_eq!(tabs(&h).list.len(), 2);
    h.state_mut().benches.get_mut(&path).unwrap().focus(0);
    h.run_steps(3);
    click(&mut h, "untracked.txt");
    patch(&mut h, "+new file");
    let other = active(&h).key().to_owned();
    assert!(!tabs(&h).in_group(tabs(&h).front));
    h.get_by_label("untracked.txt").click_secondary();
    h.run_steps(3);
    click(&mut h, "Open to the Side");
    assert_eq!(tabs(&h).group_indices(false), [0]);
    assert_eq!(tabs(&h).group_indices(true), [1, 2]);
    assert_eq!(tabs(&h).front, 2);
    assert_eq!(active(&h).key(), other);
    assert!(!active(&h).preview);
    h.get_by_label("file").click_modifiers(Modifiers::ALT);
    h.run_steps(4);
    assert_eq!(tabs(&h).group_indices(true), [1, 2]);
    assert_eq!(tabs(&h).front, 1);
    assert_eq!(active(&h).key(), key);
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn moving_the_only_left_diff_preserves_the_sibling_and_a_lone_diff_has_no_empty_group()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = setup(root.path())?;
    click(&mut h, "file");
    patch(&mut h, "+working");
    let key = active(&h).key().to_owned();
    let strip = h.state_mut().benches.get_mut(&path).unwrap();
    strip.move_to_group(0, true, false, false);
    h.run_steps(3);
    h.get_by_label("file").click_modifiers(Modifiers::ALT);
    h.run_steps(4);
    assert_eq!(active(&h).key(), key);
    let (a, b) = tabs(&h).group_fronts().unwrap();
    let (left, right) = if tabs(&h).group.as_ref().unwrap().before {
        (b, a)
    } else {
        (a, b)
    };
    assert!(matches!(tabs(&h).list[left], Tab::Chat));
    assert_eq!(tabs(&h).front, right);
    h.state_mut().benches.get_mut(&path).unwrap().close(left);
    h.run_steps(3);
    h.get_by_label("file").click_modifiers(Modifiers::ALT);
    h.run_steps(4);
    assert_eq!(tabs(&h).list.len(), 1);
    assert!(tabs(&h).group.is_none());
    assert_eq!(active(&h).key(), key);
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn a_submodule_row_opens_its_gitlink_when_the_users_format_is_diff_or_log() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = setup(root.path())?;
    let local = root.path().join("library");
    fs::create_dir(&local)?;
    git(&local, &["init", "-q", "-b", "main"]);
    fs::write(local.join("feature"), "base\n")?;
    git(&local, &["add", "feature"]);
    git(&local, &["commit", "-qm", "base"]);
    git(
        &path,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            local.to_str().unwrap(),
            "deps/library",
        ],
    );
    git(&path, &["commit", "-qm", "add dependency"]);
    let module = path.join("deps/library");
    fs::write(module.join("feature"), "internal change\n")?;
    git(&module, &["commit", "-qam", "update dependency"]);
    let head = git(&module, &["rev-parse", "HEAD"]);
    git(&path, &["config", "diff.submodule", "diff"]);
    refresh(&mut h);
    click(&mut h, "deps/library");
    patch(&mut h, &format!("+Subproject commit {head}"));
    assert_eq!(active(&h).target.source, Source::Unstaged);
    assert!(h.query_by_label_contains("internal change").is_none());
    git(&path, &["config", "diff.submodule", "log"]);
    click(&mut h, "Refresh file diff");
    finish_reads(&mut h);
    patch(&mut h, &format!("+Subproject commit {head}"));
    assert_eq!(git(&path, &["config", "diff.submodule"]), "log");
    Ok(())
}

#[cfg(unix)]
fn add_line_note(h: &mut Window, name: &str, text: &str, line: usize, expected: u32) {
    let row = text.lines().nth(line).unwrap();
    patch(h, row);
    h.run_steps(2);
    let rect = h.get_by_label_contains(row).rect();
    let y = rect.top() + rect.height() * (line as f32 + 0.5) / (text.lines().count() + 1) as f32;
    let pos = egui::pos2(rect.left() + 18.0, y);
    for pressed in [true, false] {
        h.input_mut().events.extend([
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
        h.run_steps(2);
    }
    h.get_by_label(&format!("{name}:{expected}"));
    h.input_mut()
        .events
        .push(Event::Text("check this line".into()));
    h.run_steps(2);
    click(h, "Add note");
    let workspace = h.state().workspace.as_ref().unwrap();
    let note = h.state().review.notes[workspace].last().unwrap();
    assert_eq!((note.path.as_str(), note.line), (name, expected));
    assert_eq!(note.source, Some(Source::Unstaged));
}

#[cfg(unix)]
#[test]
fn a_quoted_git_header_still_accepts_a_note_at_the_literal_path() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = setup(root.path())?;
    let name = "quote\"tab\tback\\slash";
    fs::write(path.join(name), "first\nold\n")?;
    git(&path, &["--literal-pathspecs", "add", "--", name]);
    git(&path, &["commit", "-qm", "quoted filename"]);
    fs::write(path.join(name), "first\nnew line\n")?;
    refresh(&mut h);
    click(&mut h, name);
    let patch = active(&h).target.read(&path)?.text;
    assert!(patch.contains("+++ \"b/"));
    let at = patch.lines().position(|line| line == "+new line").unwrap();
    add_line_note(&mut h, name, &patch, at, 2);
    finish_reads(&mut h);
    Ok(())
}

#[cfg(unix)]
#[test]
fn type_change_sections_fold_and_review_as_one_file_with_combined_counts() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = setup(root.path())?;
    std::os::unix::fs::symlink("destination", path.join("link"))?;
    git(&path, &["add", "link"]);
    git(&path, &["commit", "-qm", "link"]);
    fs::remove_file(path.join("link"))?;
    fs::write(path.join("link"), "one\ntwo\nthree\n")?;
    refresh(&mut h);
    click(&mut h, "link");
    patch(&mut h, "+three");
    let text = active(&h).target.read(&path)?.text;
    assert_eq!(text.matches("diff --git ").count(), 2);
    h.get_by_label("+3 −1");
    click(&mut h, "Viewed");
    assert!(active(&h).viewed());
    assert!(h.query_by_label_contains("+three").is_none());
    assert!(h.query_by_label_contains("-destination").is_none());
    click(&mut h, "Side by side");
    assert!(h.query_by_label_contains("+three").is_none());
    click(&mut h, "Next change");
    h.get_by_label("Collapse file");
    patch(&mut h, "+three");
    click(&mut h, "Collapse file");
    assert!(h.query_by_label_contains("+three").is_none());
    click(&mut h, "Viewed");
    assert!(!active(&h).viewed());
    click(&mut h, "Side by side");
    let at = text.lines().position(|line| line == "+two").unwrap();
    add_line_note(&mut h, "link", &text, at, 2);
    finish_reads(&mut h);
    Ok(())
}
