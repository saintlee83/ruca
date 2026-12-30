//! A crash is a window that is dropped: what the worker was given is on the disk by then, and
//! nothing else is.
use super::*;
use crate::job::calm::once_free;
use egui::{Key, Modifiers};
use egui_kittest::{Harness, kittest::Queryable};
use std::{collections::BTreeMap, fs, io};

type Window = Harness<'static, Desktop>;

const SECOND: Duration = Duration::from_secs(1);

fn start(root: &Path) -> io::Result<Window> {
    let app = Desktop::new(ruca_workspace::Store::new(root.join("state")))?;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280., 800.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    h.run_steps(3);
    Ok(h)
}

/// Ends the window as a crash does. Its tabs were saved by then.
fn end(h: Window, root: &Path) -> io::Result<()> {
    h.state().snapshot(&h.ctx).store(&root.join("state"))?;
    drop(h);
    Ok(())
}

fn crash(h: Window, root: &Path) -> io::Result<Window> {
    end(h, root)?;
    start(root)
}

/// A window with the file `notes` of the project open, which holds `local-only`.
fn open(root: &Path) -> io::Result<Window> {
    let mut h = crate::tests::window(root)?;
    let app = h.state_mut();
    app.settings.final_newline = false;
    app.settings.format_on_save = false;
    app.open_document_in_group("notes".into(), false, false, false);
    h.run_steps(3);
    Ok(h)
}

fn doc(h: &mut Window) -> &mut Document {
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    assert_eq!(explorer.documents.len(), 1);
    &mut explorer.documents[0]
}

/// Types, and lets the time pass until the text is on the disk.
fn write(h: &mut Window, text: &str) {
    doc(h).text = text.into();
    pass(h, Duration::ZERO);
    pass(h, 10 * SECOND);
    h.state().unsaved_files.worker.settle();
}

fn pass(h: &mut Window, time: Duration) {
    let ctx = h.ctx.clone();
    let now = Instant::now() + time;
    h.state_mut().keep_unsaved_files_at(&ctx, now);
}

/// What lies in the folder, by its names.
fn files(root: &Path) -> BTreeMap<String, String> {
    let Ok(entries) = fs::read_dir(root.join("state").join(FOLDER)) else {
        return BTreeMap::new();
    };
    let entries = entries.map(|entry| {
        let entry = entry.unwrap();
        let text = fs::read(entry.path()).unwrap();
        (
            entry.file_name().into_string().unwrap(),
            String::from_utf8_lossy(&text).into_owned(),
        )
    });
    entries.collect()
}

/// The texts in the folder, without their headers.
fn texts(root: &Path) -> Vec<String> {
    let files = files(root).into_values();
    let mut texts: Vec<_> = files
        .map(|file| file.split_once('\n').unwrap().1.to_owned())
        .collect();
    texts.sort();
    texts
}

#[test]
fn text_is_written_once_it_is_still_and_comes_back_with_undo_to_the_disk() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let mut h = open(root)?;
    let now = Instant::now();
    let ctx = h.ctx.clone();
    doc(&mut h).text = "typed 한글".into();
    for (after, there) in [(0, 0), (900, 0), (1001, 1)] {
        let at = now + Duration::from_millis(after);
        h.state_mut().keep_unsaved_files_at(&ctx, at);
        h.state().unsaved_files.worker.settle();
        assert_eq!(files(root).len(), there, "{after}");
    }
    let written = files(root);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let folder = root.join("state").join(FOLDER);
        assert_eq!(mode(&folder), 0o700);
        assert_eq!(mode(&folder.join(written.keys().next().unwrap())), 0o600);
    }
    // Nothing changes, so nothing is written, and no frame is asked for.
    let app = h.state_mut();
    let given = app.unsaved_files.open.values().map(|open| open.next).max();
    let explorer = app.explorer.as_mut().unwrap();
    let keeper = &mut app.unsaved_files;
    assert_eq!(keeper.sync(explorer, now + 60 * SECOND, false), None);
    assert_eq!(keeper.open.values().map(|open| open.next).max(), given);
    end(h, root)?;
    assert_eq!(files(root), written);

    let mut h = start(root)?;
    assert_eq!(doc(&mut h).text, "typed 한글");
    assert!(doc(&mut h).dirty() && !doc(&mut h).stale);
    h.get_by_label("Unsaved");
    assert_eq!(
        fs::read_to_string(root.join("project/notes"))?,
        "local-only"
    );
    // Nowhere else in the profile, so not in the recovery copy either.
    h.state().snapshot(&h.ctx).store(&root.join("state"))?;
    for entry in fs::read_dir(root.join("state"))? {
        let path = entry?.path();
        if path.is_file() {
            let text = String::from_utf8_lossy(&fs::read(&path)?).into_owned();
            assert!(!text.contains("typed"), "{}", path.display());
        }
    }
    let editor = {
        let app = h.state();
        let workspace = app.workspace.as_ref().unwrap();
        let id = app.benches[workspace].editor_id(workspace, Path::new("notes"));
        id.with("source")
    };
    h.ctx.memory_mut(|m| m.request_focus(editor));
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert_eq!(doc(&mut h).text, "local-only");
    assert!(!doc(&mut h).dirty());
    h.state().unsaved_files.worker.settle();
    assert!(files(root).is_empty());
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    h.run_steps(2);
    assert_eq!(doc(&mut h).text, "typed 한글");
    Ok(())
}

#[test]
fn what_is_typed_in_the_frame_that_brings_a_text_back_is_written_too() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = open(root.path())?;
    write(&mut h, "typed");
    let app = h.state_mut();
    let keeper = &mut app.unsaved_files;
    let explorer = app.explorer.as_mut().unwrap();
    let workspace = explorer.path.clone();
    let doc = &mut explorer.documents[0];
    // As it comes from the folder.
    let name = keeper.open[&doc.id].name.clone();
    doc.kept = doc.keep(&workspace, name, vec![]).map(Arc::new);
    doc.text.push_str(" at once");
    let now = Instant::now();
    for after in [0, 10] {
        keeper.sync(explorer, now + after * SECOND, false);
    }
    keeper.worker.settle();
    assert_eq!(texts(root.path()), ["typed at once"]);
    Ok(())
}

#[test]
fn typing_without_a_pause_is_written_too_and_a_large_text_less_often() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = open(root.path())?;
    let mut explorer = h.state_mut().explorer.take().unwrap();
    let keeper = &mut h.state_mut().unsaved_files;
    let start = Instant::now();
    // Half a minute of typing, a key every half second.
    let mut written = |start: Instant, size: usize| {
        let mut times = std::collections::BTreeSet::new();
        for step in 0..60 {
            let now = start + step * SECOND / 2;
            let doc = &mut explorer.documents[0];
            doc.text = format!("{step}{}", "x".repeat(size)).into();
            let due = keeper.sync(&mut explorer, now, false);
            assert!(due.is_none_or(|due| due > now));
            times.insert(keeper.open.values().next().unwrap().next);
        }
        times.len() - 1
    };
    let small = written(start, 10);
    let large = written(start + 60 * SECOND, 4 * 1024 * 1024 - 10);
    assert!((5..=7).contains(&small), "{small}");
    assert!((2..=4).contains(&large), "{large}");
    Ok(())
}

fn loose_file(root: &Path) -> io::Result<(Keeper, PathBuf, Document, FloatingDraft)> {
    let root = ruca_workspace::canonical_path(root)?;
    let profile = ruca_sessions::owner_directory(&root.join("state"))?;
    let folder = root.join("outside");
    fs::create_dir(&folder)?;
    fs::write(folder.join("plan.md"), "original")?;
    let dir = crate::explorer::open_root(&folder)?;
    let doc = Document::open(&dir, "plan.md".into())?;
    Ok((Keeper::new(&profile), folder, doc, FloatingDraft::default()))
}

#[test]
fn floating_recovery_waits_for_idle_but_not_forever_during_typing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut keeper, folder, mut doc, mut draft) = loose_file(root.path())?;
    let start = Instant::now();
    let changed = start + STILL / 2;
    for (text, at) in [("first", start), ("second", changed)] {
        doc.text = text.into();
        let due = keeper.keep_floating(&folder, &mut doc, &mut draft, at, false);
        assert_eq!(due, Some(at + STILL));
        keeper.worker.settle();
        assert!(files(root.path()).is_empty());
    }
    assert_eq!(
        keeper.keep_floating(&folder, &mut doc, &mut draft, changed + STILL, false),
        None
    );
    keeper.worker.settle();
    assert_eq!(texts(root.path()), ["second"]);

    let start = start + LATEST;
    let mut at = start;
    while at < start + LATEST {
        doc.text.push('!');
        let due = keeper.keep_floating(&folder, &mut doc, &mut draft, at, false);
        assert_eq!(due, Some((at + STILL).min(start + LATEST)));
        at += STILL / 2;
    }
    keeper.worker.settle();
    assert_eq!(texts(root.path()), ["second"]);
    doc.text.push('?');
    assert_eq!(
        keeper.keep_floating(&folder, &mut doc, &mut draft, at, false),
        None
    );
    keeper.worker.settle();
    assert_eq!(texts(root.path()), [doc.text.to_string()]);
    Ok(())
}

#[test]
fn floating_recovery_observes_the_byte_budget_and_flushes_on_focus_loss() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut keeper, folder, mut doc, mut draft) = loose_file(root.path())?;
    let start = Instant::now();
    doc.text = "x".repeat(3 * BYTES_A_SECOND).into();
    assert_eq!(
        keeper.keep_floating(&folder, &mut doc, &mut draft, start, false),
        Some(start + STILL)
    );
    keeper.away = true;
    assert_eq!(
        keeper.keep_floating(&folder, &mut doc, &mut draft, start, false),
        None
    );
    keeper.worker.settle();
    assert_eq!(texts(root.path())[0].len(), 3 * BYTES_A_SECOND);

    doc.text = "latest".into();
    let next = start + 3 * SECOND;
    for now in [start + SECOND, next - Duration::from_millis(1)] {
        assert_eq!(
            keeper.keep_floating(&folder, &mut doc, &mut draft, now, false),
            Some(next)
        );
    }
    keeper.worker.settle();
    assert_eq!(texts(root.path())[0].len(), 3 * BYTES_A_SECOND);
    assert_eq!(
        keeper.keep_floating(&folder, &mut doc, &mut draft, next, false),
        None
    );
    keeper.worker.settle();
    assert_eq!(texts(root.path()), ["latest"]);
    Ok(())
}

#[test]
fn floating_recovery_cancels_pending_edits_on_undo_discard_or_exclusion() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut keeper, folder, mut doc, mut draft) = loose_file(root.path())?;
    let now = Instant::now();
    doc.text = "temporary".into();
    keeper.keep_floating(&folder, &mut doc, &mut draft, now, false);
    doc.discard();
    assert_eq!(
        keeper.keep_floating(&folder, &mut doc, &mut draft, now, true),
        None
    );
    keeper.worker.settle();
    assert!(files(root.path()).is_empty());

    doc.text = "previous version".into();
    keeper.keep_floating(&folder, &mut doc, &mut draft, now, true);
    keeper.worker.settle();
    assert_eq!(texts(root.path()), ["previous version"]);
    doc.text = "pending".into();
    keeper.keep_floating(&folder, &mut doc, &mut draft, now, false);
    keeper.close_floating(std::mem::take(&mut draft));
    keeper.worker.settle();
    assert!(files(root.path()).is_empty());

    doc.text = "private".into();
    keeper.keep_floating(&folder, &mut doc, &mut draft, now, false);
    doc.real = Some(".env".into());
    keeper.keep_floating(&folder, &mut doc, &mut draft, now, true);
    keeper.worker.settle();
    assert!(files(root.path()).is_empty());
    doc.real = None;
    keeper.keep_floating(&folder, &mut doc, &mut draft, now, false);
    keeper.switch(false);
    keeper.keep_floating(&folder, &mut doc, &mut draft, now, true);
    keeper.worker.settle();
    let found = store::read(keeper.worker.folder())?;
    assert!(found.off && found.kept.is_empty());
    assert_eq!(doc.text, "private");
    assert_eq!(fs::read_to_string(folder.join("plan.md"))?, "original");
    Ok(())
}

#[test]
fn a_window_that_loses_the_keyboard_writes_at_once() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = open(root.path())?;
    doc(&mut h).text = "typed".into();
    h.run_steps(1);
    h.state().unsaved_files.worker.settle();
    assert!(files(root.path()).is_empty());
    h.input_mut().focused = false;
    h.run_steps(1);
    h.state().unsaved_files.worker.settle();
    assert_eq!(texts(root.path()), ["typed"]);
    Ok(())
}

/// Until the question is answered, the program can end and the text comes back.
fn answer(h: &mut Window) {
    h.state().unsaved_files.worker.settle();
    let profile = h.state().store.profile_dir();
    assert_eq!(texts(profile.parent().unwrap()), ["typed"]);
    h.get_by_label("Don't Save").click();
}

#[test]
fn it_goes_when_it_is_saved_undone_or_given_up() -> io::Result<()> {
    type Step = fn(&mut Window);
    let ways: [(&str, Step, &str); 5] = [
        ("save", |h| assert!(h.state_mut().save_file_now()), "typed"),
        ("undo", |h| doc(h).text = "local-only".into(), "local-only"),
        (
            "close",
            |h| {
                let app = h.state_mut();
                let workspace = app.workspace.clone().unwrap();
                let tab = crate::tabs::Tab::File("notes".into()).key();
                let at = app.benches[&workspace].index_of(&tab).unwrap();
                app.close_tab(&workspace, at);
                h.run_steps(3);
                answer(h);
            },
            "local-only",
        ),
        (
            "quit",
            |h| {
                h.state_mut().next = Some(crate::Navigation::Close);
                h.run_steps(3);
                answer(h);
            },
            "local-only",
        ),
        (
            "reload",
            |h| {
                let explorer = h.state_mut().explorer.as_mut().unwrap();
                fs::write(explorer.path.join("notes"), "newer").unwrap();
                explorer.refresh();
                crate::tests::documents_read(h);
                h.run_steps(3);
                h.get_by_label("Reload from Disk").click();
            },
            "newer",
        ),
    ];
    for (way, step, on_disk) in ways {
        let root = tempfile::tempdir()?;
        let root = root.path();
        let mut h = open(root)?;
        write(&mut h, "typed");
        assert_eq!(texts(root), ["typed"], "{way}");
        step(&mut h);
        h.run_steps(3);
        h.state().unsaved_files.worker.settle();
        assert_eq!(texts(root), [""; 0], "{way}");
        assert_eq!(fs::read_to_string(root.join("project/notes"))?, on_disk);
        if way == "reload" {
            // The notice offers the draft again, which is then kept again.
            h.get_by_label("Undo").click();
            h.run_steps(3);
            assert_eq!(doc(&mut h).text, "typed");
            pass(&mut h, 10 * SECOND);
            h.state().unsaved_files.worker.settle();
            assert_eq!(texts(root), ["typed"]);
        }
    }
    Ok(())
}

#[test]
fn text_over_a_file_that_changed_meanwhile_stays_in_conflict_until_the_user_decides()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let file = root.join("project/notes");
    let mut h = open(root)?;
    write(&mut h, "typed");
    end(h, root)?;
    fs::write(&file, "newer")?;
    let mut h = start(root)?;
    for text in ["typed", "typed more"] {
        assert!(doc(&mut h).dirty() && doc(&mut h).stale);
        h.get_by_label("Overwrite");
        // Neither a look at the disk nor saving gets past the question.
        h.state_mut().explorer.as_mut().unwrap().refresh();
        crate::tests::documents_read(&mut h);
        assert!(doc(&mut h).stale);
        assert!(!h.state_mut().save_file_now());
        h.state_mut().settings.autosave = true;
        h.state_mut().edited_at = Some(Instant::now() - 12 * SECOND);
        h.run_steps(2);
        h.state_mut().settings.autosave = false;
        assert_eq!(fs::read_to_string(&file)?, "newer");
        assert_eq!(doc(&mut h).saved(), "newer");
        // It is still a conflict after another crash, with what was typed since.
        write(&mut h, "typed more");
        h = crash(h, root)?;
        assert_eq!(doc(&mut h).text, "typed more", "after {text}");
    }
    h.get_by_label("Keep My Edits").click();
    h.run_steps(3);
    assert!(!doc(&mut h).stale);
    // By now they are edits of the newer file, also for the next start.
    pass(&mut h, 10 * SECOND);
    let mut h = crash(h, root)?;
    assert!(doc(&mut h).dirty() && !doc(&mut h).stale);
    assert!(h.state_mut().save_file_now());
    assert_eq!(fs::read_to_string(&file)?, "typed more");
    h.run_steps(1);
    h.state().unsaved_files.worker.settle();
    assert!(files(root).is_empty());
    Ok(())
}

#[test]
fn undo_and_redo_never_lead_past_the_question_about_a_changed_file() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let mut h = open(root)?;
    write(&mut h, "typed");
    end(h, root)?;
    fs::write(root.join("project/notes"), "newer")?;
    let mut h = start(root)?;
    let app = h.state();
    let workspace = app.workspace.as_ref().unwrap();
    let editor = app.benches[workspace].editor_id(workspace, Path::new("notes"));
    h.ctx.memory_mut(|m| m.request_focus(editor.with("source")));
    h.run_steps(2);
    for modifiers in [Modifiers::COMMAND, Modifiers::COMMAND | Modifiers::SHIFT] {
        h.key_press_modifiers(modifiers, Key::Z);
        h.run_steps(2);
        crate::tests::documents_read(&mut h);
        h.run_steps(2);
    }
    assert_eq!(doc(&mut h).text, "typed");
    assert!(doc(&mut h).stale);
    assert!(!h.state_mut().save_file_now());
    assert_eq!(fs::read_to_string(root.join("project/notes"))?, "newer");
    Ok(())
}

#[test]
fn edits_that_were_given_up_over_a_changed_file_do_not_come_back_by_undo() -> io::Result<()> {
    for noticed in [true, false] {
        given_up_over_a_changed_file(noticed)?;
    }
    Ok(())
}

/// `noticed`: Ruca knows of the change before the edits are given up, or only after that.
fn given_up_over_a_changed_file(noticed: bool) -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let mut h = open(root)?;
    fs::write(root.join("project/other"), "other")?;
    h.state_mut()
        .open_document_in_group("other".into(), false, false, false);
    h.run_steps(3);
    let app = h.state_mut();
    let documents = &mut app.explorer.as_mut().unwrap().documents;
    let other = documents
        .iter_mut()
        .find(|doc| doc.path == Path::new("other"));
    other.unwrap().text.push('!');
    app.open_document_in_group("notes".into(), false, false, false);
    h.run_steps(3);
    let app = h.state();
    let workspace = app.workspace.as_ref().unwrap();
    let editor = app.benches[workspace].editor_id(workspace, Path::new("notes"));
    let notes = |h: &mut Window| -> (String, bool, bool) {
        let documents = &h.state_mut().explorer.as_mut().unwrap().documents;
        let doc = documents.iter().find(|doc| doc.path == Path::new("notes"));
        let doc = doc.unwrap();
        (doc.text.to_string(), doc.dirty(), doc.stale)
    };
    h.ctx.memory_mut(|m| m.request_focus(editor.with("source")));
    h.run_steps(2);
    h.input_mut().events.push(egui::Event::Text("typed".into()));
    // After a second of rest the text is a step of Undo.
    let still = h.ctx.input(|i| i.time) + 2.0;
    while h.ctx.input(|i| i.time) < still {
        h.step();
    }
    assert!(notes(&mut h).0.contains("typed"));
    if noticed {
        fs::write(root.join("project/notes"), "newer")?;
        h.state_mut().explorer.as_mut().unwrap().refresh();
        crate::tests::documents_read(&mut h);
        assert!(notes(&mut h).2);
    }
    h.state_mut().next = Some(crate::navigation::Navigation::Close);
    h.run_steps(2);
    if !noticed {
        fs::write(root.join("project/notes"), "newer")?;
    }
    for answer in ["Don't Save", "Cancel"] {
        h.get_by_label(answer).click();
        h.run_steps(3);
    }
    assert!(h.state().next.is_none());
    // The question about the other file has brought that one to the front.
    h.state_mut()
        .open_document_in_group("notes".into(), false, false, false);
    h.state_mut().explorer.as_mut().unwrap().refresh();
    crate::tests::documents_read(&mut h);
    h.run_steps(2);
    assert_eq!(notes(&mut h), ("newer".to_owned(), false, false));
    h.ctx.memory_mut(|m| m.request_focus(editor.with("source")));
    h.run_steps(2);
    assert!(h.ctx.memory(|m| m.has_focus(editor.with("source"))));
    for modifiers in [Modifiers::COMMAND, Modifiers::COMMAND | Modifiers::SHIFT] {
        for _ in 0..3 {
            h.key_press_modifiers(modifiers, Key::Z);
            h.run_steps(2);
            assert!(!notes(&mut h).0.contains("typed"));
        }
    }
    Ok(())
}

/// Its text is written again under the new name, though nobody typed.
#[test]
fn a_file_renamed_at_once_takes_the_text_that_came_back_along() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let mut h = open(root)?;
    write(&mut h, "typed");
    end(h, root)?;
    let mut app = Desktop::new(ruca_workspace::Store::new(root.join("state")))?;
    let explorer = app.explorer.as_mut().unwrap();
    // No frame came since it was opened.
    assert!(explorer.documents[0].kept.is_some());
    explorer.rename(Path::new("notes"), "moved")?;
    let mut h = Harness::builder().build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    h.run_steps(3);
    pass(&mut h, 10 * SECOND);
    let mut h = crash(h, root)?;
    assert_eq!(doc(&mut h).path, Path::new("moved"));
    assert_eq!(doc(&mut h).text, "typed");
    assert!(!doc(&mut h).stale);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_file_of_secrets_is_known_through_a_link_to_its_folder() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let project = root.path().join("project");
    fs::create_dir(project.join(".ssh"))?;
    fs::write(project.join(".ssh/config"), "Host a")?;
    std::os::unix::fs::symlink(".ssh", project.join("link"))?;
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.preview("link/config".into())?;
    h.run_steps(1);
    write(&mut h, "Host b");
    assert!(files(root.path()).is_empty());
    Ok(())
}

#[test]
fn undoing_a_conflict_ends_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let mut h = open(root)?;
    write(&mut h, "typed");
    end(h, root)?;
    fs::write(root.join("project/notes"), "newer")?;
    let mut h = start(root)?;
    assert!(doc(&mut h).stale);
    doc(&mut h).discard();
    h.run_steps(1);
    crate::tests::documents_read(&mut h);
    doc(&mut h).text.push('!');
    h.run_steps(2);
    assert!(!doc(&mut h).stale);
    assert!(h.state_mut().save_file_now());
    assert_eq!(fs::read_to_string(root.join("project/notes"))?, "newer!");
    Ok(())
}

#[test]
fn text_of_a_deleted_file_is_offered_and_can_be_written_again() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let file = root.join("project/notes");
    let mut h = open(root)?;
    write(&mut h, "typed");
    end(h, root)?;
    fs::remove_file(&file)?;
    let mut h = start(root)?;
    for _ in 0..2 {
        assert_eq!(doc(&mut h).text, "typed");
        assert!(doc(&mut h).dirty() && !file.exists());
        h.get_by_label("Unsaved");
        h = crash(h, root)?;
    }
    h.get_by_label("Overwrite").click();
    h.run_steps(3);
    assert_eq!(fs::read_to_string(&file)?, "typed");
    assert!(!doc(&mut h).dirty());
    h.state().unsaved_files.worker.settle();
    assert!(files(root).is_empty());
    Ok(())
}

#[test]
fn text_waits_for_a_workspace_that_is_gone_or_let_go_of() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let mut h = open(root)?;
    let project = h.state().workspace.clone().unwrap();
    write(&mut h, "typed");
    drop(h);
    once_free(|| fs::rename(&project, root.join("away")))?;
    let mut h = start(root)?;
    h.run_steps(3);
    assert!(h.state().explorer.is_none());
    assert_eq!(h.state().unsaved_files.left_in(&project).count(), 1);
    drop(h);
    assert_eq!(texts(root), ["typed"]);
    once_free(|| fs::rename(root.join("away"), &project))?;
    let mut h = start(root)?;
    assert_eq!(doc(&mut h).text, "typed");

    // What the worker did not have yet goes with the window's last look at it, and comes back.
    doc(&mut h).text = "typed just now".into();
    let ctx = h.ctx.clone();
    let state = h.state_mut();
    drop(state.leave_files());
    assert_eq!(state.unsaved_files.left.len(), 1);
    state.keep_unsaved_files(&ctx);
    state.unsaved_files.worker.settle();
    assert_eq!(texts(root), ["typed just now"]);
    assert!(
        toast::said(&ctx)
            .iter()
            .any(|said| said.contains("comes back when you open"))
    );
    state.open_workspace(project, None);
    h.run_steps(3);
    assert_eq!(doc(&mut h).text, "typed just now");
    assert!(doc(&mut h).dirty() && !doc(&mut h).stale);
    assert!(h.state().unsaved_files.left.is_empty());
    Ok(())
}

#[test]
fn a_file_that_can_hold_secrets_is_not_kept_and_its_mark_says_so() -> io::Result<()> {
    for name in [
        ".env",
        ".env.local",
        "prod.env",
        ".ssh/config",
        ".aws/credentials",
        ".gnupg/x",
        ".netrc",
        ".npmrc",
        ".git-credentials",
        "auth.json",
        "credentials.json",
        "id_rsa",
        "id_ed25519",
        "id_ed25519_work",
        "id_rsa_work",
        "id_ecdsa_sk",
        "credentials",
        "server.pem",
        "a.P12",
        "a.pfx",
        "deploy/Server.KEY",
        ".kube/config",
        "prod.kubeconfig",
        "kubeconfig-prod",
        "credentials.csv",
        "credentials.tsv",
        "config/SECRETS.TsV",
        "Credentials-prod.YML",
        "config/secrets.yml",
        "client_secret_1.json",
        ".docker/config.json",
    ] {
        assert!(secret(Path::new(name)), "{name}");
    }
    for name in [
        "environment.rs",
        "keys.rs",
        "src/credentials.rs",
        "monkey",
        "secrets.md",
        "config.json",
        ".docker/Dockerfile",
        "a.pem.md",
        "id_ed25519.pub",
    ] {
        assert!(!secret(Path::new(name)), "{name}");
    }
    // A folder of keys can be the workspace itself.
    let keys = Path::new("home/.ssh");
    let root = tempfile::tempdir()?;
    let mut h = open(root.path())?;
    assert!(why_not(keys, doc(&mut h)).is_some());
    assert!(why_not(Path::new("home/ssh"), doc(&mut h)).is_none());
    write(&mut h, "typed");
    assert_eq!(texts(root.path()), ["typed"]);
    // Its text is not left behind either when it gets such a name.
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.rename(Path::new("notes"), ".env")?;
    h.run_steps(1);
    h.state_mut().front_active_document();
    h.run_steps(2);
    h.get_by_label("Unsaved · not kept");
    write(&mut h, "TOKEN=1");
    assert!(files(root.path()).is_empty());
    Ok(())
}

#[test]
fn two_windows_on_one_profile_do_not_take_each_other_s_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let mut h = open(root)?;
    write(&mut h, "typed");
    drop(h);
    let (mut one, mut two) = (start(root)?, start(root)?);
    write(&mut one, "typed in one");
    write(&mut two, "typed in two");
    assert_eq!(texts(root), ["typed in one", "typed in two"]);
    assert!(two.state_mut().save_file_now());
    two.run_steps(1);
    two.state().unsaved_files.worker.settle();
    assert_eq!(texts(root), ["typed in one"]);
    drop((one, two));
    // It does not go over what the other one saved.
    let mut h = start(root)?;
    assert_eq!(doc(&mut h).text, "typed in one");
    assert!(doc(&mut h).stale);
    Ok(())
}

#[test]
fn a_newer_text_wins_over_the_one_it_replaced() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let folder = root.join("state").join(FOLDER);
    let mut h = open(root)?;
    write(&mut h, "older");
    let older = files(root);
    let mut h = crash(h, root)?;
    write(&mut h, "newer");
    drop(h);
    assert_eq!(texts(root), ["newer"]);
    // The power went before the older one was deleted, and while another was written.
    for (name, text) in &older {
        fs::write(folder.join(name), text)?;
    }
    fs::write(folder.join(".new-half"), "{\"format\":1")?;
    let mut h = start(root)?;
    assert_eq!(doc(&mut h).text, "newer");
    h.state().unsaved_files.worker.settle();
    assert_eq!(texts(root), ["newer"]);
    Ok(())
}

#[test]
fn a_damaged_file_and_one_of_a_newer_ruca_are_left_alone_and_told_once() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let folder = root.join("state").join(FOLDER);
    let mut h = open(root)?;
    write(&mut h, "typed");
    drop(h);
    let good = files(root).into_values().next().unwrap();
    for (name, text) in [
        ("cut.txt", good[..good.len() - 1].to_owned()),
        (
            "newer.txt",
            good.replacen("\"format\":1", "\"format\":2", 1),
        ),
        (
            "outside.txt",
            good.replacen("\"path\":\"notes\"", "\"path\":\"../notes\"", 1),
        ),
        ("other.txt", "not ours".to_owned()),
    ] {
        fs::write(folder.join(name), text)?;
    }
    let before = files(root);
    let mut h = start(root)?;
    assert_eq!(doc(&mut h).text, "typed");
    assert_eq!(h.state().unsaved_files.odd, 4);
    let said = toast::said(&h.ctx);
    let told = said
        .iter()
        .filter(|said| said.contains("could not be read"));
    assert_eq!(told.count(), 1, "{said:?}");
    drop(h);
    assert_eq!(files(root), before);
    Ok(())
}

#[test]
fn a_folder_that_cannot_be_written_is_told_once_and_tried_again() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let folder = root.join("state").join(FOLDER);
    let mut h = open(root)?;
    // As a full disk, for every user.
    fs::write(&folder, "in the way")?;
    let told = |h: &Window| {
        let said = toast::said(&h.ctx);
        said.iter().filter(|said| said.contains("not kept")).count()
    };
    for text in ["typed", "typed more"] {
        write(&mut h, text);
        h.run_steps(2);
        assert_eq!(told(&h), 1, "{text}");
        assert_eq!(doc(&mut h).text, text);
    }
    h.get_by_label("Unsaved · not kept");
    // Text that is not needed any more is not there either.
    doc(&mut h).discard();
    h.run_steps(1);
    h.state().unsaved_files.worker.settle();
    h.run_steps(1);
    assert!(h.state().unsaved_files.failed.is_none());
    for text in ["typed", "typed more"] {
        write(&mut h, text);
        h.run_steps(2);
        assert_eq!(told(&h), 1, "{text}");
    }
    fs::remove_file(&folder)?;
    let until = Instant::now() + 60 * SECOND;
    while told(&h) > 0 {
        assert!(Instant::now() < until, "it was not tried again");
        std::thread::sleep(Duration::from_millis(20));
        h.run_steps(1);
    }
    assert_eq!(texts(root), ["typed more"]);
    h.run_steps(1);
    h.get_by_label("Unsaved");
    Ok(())
}

#[test]
fn turning_it_off_deletes_what_is_kept_after_a_question_about_what_is_nowhere_else()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let mut h = open(root)?;
    write(&mut h, "typed");
    let toggle = |h: &mut Window| {
        h.get_by_label(LABEL).scroll_to_me();
        h.run_steps(8);
        h.get_by_label(LABEL).click();
        h.run_steps(3);
        h.state().unsaved_files.worker.settle();
    };
    let ctx = h.ctx.clone();
    let settings = |h: &mut Window| {
        let ctx = h.ctx.clone();
        h.state_mut().open_settings(&ctx, None);
        h.run_steps(3);
        h.get_by_label("Chat").click();
        h.run_steps(4);
    };
    settings(&mut h);
    // The text is in the window, so there is nothing to ask.
    toggle(&mut h);
    assert_eq!(files(root).keys().collect::<Vec<_>>(), ["off"]);
    assert_eq!(doc(&mut h).text, "typed");
    write(&mut h, "typed while off");
    assert_eq!(files(root).len(), 1);
    toggle(&mut h);
    write(&mut h, "typed again");
    assert_eq!(texts(root), ["typed again"]);
    h.state_mut().close_settings(&ctx);

    // Now one that no window has.
    once_free(|| fs::rename(root.join("project"), root.join("away")))?;
    let mut h = crash(h, root)?;
    settings(&mut h);
    h.get_by_label("Copy text");
    toggle(&mut h);
    h.get_by_label_contains("stored nowhere else and not open in this window: notes");
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().unsaved_files.on);
    assert_eq!(texts(root), ["typed again"]);
    toggle(&mut h);
    h.get_by_label("Delete").click();
    h.run_steps(3);
    h.state().unsaved_files.worker.settle();
    assert_eq!(files(root).keys().collect::<Vec<_>>(), ["off"]);
    // Neither a start nor settings that were lost turn it on again.
    drop(h);
    fs::remove_file(root.join("state/desktop.json"))?;
    once_free(|| fs::rename(root.join("away"), root.join("project")))?;
    let h = start(root)?;
    assert!(!h.state().unsaved_files.on);
    Ok(())
}

#[test]
fn one_text_whose_workspace_is_gone_is_deleted_after_a_question_that_names_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let mut h = open(root)?;
    write(&mut h, "typed");
    end(h, root)?;
    // A second text, of another file.
    let folder = root.join("state").join(FOLDER);
    let found = store::read(&folder)?;
    let other = Kept {
        name: store::name(),
        replaces: vec![],
        workspace: found.kept[0].workspace.clone(),
        path: "other".into(),
        format: found.kept[0].format,
        base: None,
        written_ms: 1,
        text: "keep me".into(),
    };
    let worker = store::Worker::new(folder);
    worker.write(Arc::new(other));
    worker.settle();
    drop(worker);
    assert_eq!(texts(root), ["keep me", "typed"]);

    let settings = |h: &mut Window| {
        let ctx = h.ctx.clone();
        h.state_mut().open_settings(&ctx, None);
        h.run_steps(3);
        h.get_by_label("Chat").click();
        h.run_steps(4);
    };
    // A file of the open workspace has its tab for that, also while that waits for the file.
    let mut h = start(root)?;
    h.state_mut().unsaved_files.left = store::read(&root.join("state").join(FOLDER))?.kept;
    settings(&mut h);
    assert!(h.query_all_by_label("Copy text").next().is_some());
    assert!(
        h.query_by_label_contains("Delete unsaved text of")
            .is_none()
    );
    drop(h);

    let project = root.join("project");
    once_free(|| fs::rename(&project, root.join("away"))).expect("move the closed project away");
    let mut h = start(root)?;
    settings(&mut h);
    // As it was opened, which can be another way to write the same folder.
    let opened = PathBuf::from(&found.kept[0].workspace);
    let button = |file: &str| format!("Delete unsaved text of {}", opened.join(file).display());
    let ask = |h: &mut Window, file: &str| {
        let button = button(file);
        let file = opened.join(file);
        h.get_by_label(&button).scroll_to_me();
        h.run_steps(8);
        h.get_by_label(&button).click();
        h.run_steps(3);
        h.get_by_label_contains(&format!("{}, last typed", file.display()));
    };
    ask(&mut h, "notes");
    // Enter takes Cancel.
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(h.query_by_label("Delete this unsaved text?").is_none());
    h.state().unsaved_files.worker.settle();
    assert_eq!(texts(root), ["keep me", "typed"]);
    ask(&mut h, "notes");
    h.get_by_label("Delete").click();
    h.run_steps(3);
    h.state().unsaved_files.worker.settle();
    assert_eq!(texts(root), ["keep me"]);
    assert!(h.query_by_label(&button("notes")).is_none());
    h.get_by_label(&button("other"));
    // Its workspace comes back and is opened from elsewhere while the question is there.
    ask(&mut h, "other");
    once_free(|| fs::rename(root.join("away"), &project))
        .expect("restore the project while the question is open");
    h.state_mut().open_workspace(opened.clone(), None);
    h.state_mut().page = crate::Page::Settings;
    // At once, also while the file is still read.
    h.run_steps(1);
    assert!(h.state().unsaved_files.deleting.is_none());
    h.run_steps(2);
    assert!(h.query_by_label("Delete this unsaved text?").is_none());
    assert_eq!(texts(root), ["keep me"]);
    // The other one is gone for good.
    drop(h);
    let h = start(root)?;
    assert_eq!(texts(root), ["keep me"]);
    let left = h.state().unsaved_files.left.iter();
    assert!(left.clone().all(|kept| kept.path != "notes"));
    Ok(())
}

#[test]
fn one_file_by_two_paths_is_not_overwritten_with_the_older_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let mut h = crate::tests::window(root)?;
    fs::create_dir(root.join("project/dir"))?;
    fs::write(root.join("project/dir/file"), "text")?;
    #[cfg(unix)]
    std::os::unix::fs::symlink("dir", root.join("project/link"))?;
    #[cfg(windows)]
    if std::os::windows::fs::symlink_dir("dir", root.join("project/link")).is_err() {
        // It takes a right that not every account has.
        return Ok(());
    }
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    for (path, text) in [("dir/file", "one"), ("link/file", "two")] {
        explorer.preview(path.into())?;
        explorer.documents.last_mut().unwrap().text = text.into();
    }
    h.run_steps(1);
    pass(&mut h, 10 * SECOND);
    let mut h = crash(h, root)?;
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    let mut texts: Vec<_> = explorer
        .documents
        .iter()
        .map(|d| d.text.to_string())
        .collect();
    texts.sort();
    assert_eq!(texts, ["one", "two"]);
    let root = explorer.root.clone();
    explorer.documents[0].save(&root)?;
    assert!(explorer.documents[1].save(&root).is_err());
    assert!(explorer.documents[1].stale);
    Ok(())
}

/// The disk of a Mac takes both spellings of a name for one.
#[cfg(target_os = "macos")]
#[test]
fn kept_text_goes_to_the_file_as_the_disk_spells_it() -> io::Result<()> {
    let parts = "\u{1112}\u{1161}\u{11ab}.txt";
    let root = tempfile::tempdir()?;
    let root = root.path();
    let mut h = crate::tests::window(root)?;
    let file = root.join("project").join("\u{d55c}.txt");
    fs::write(&file, "text")?;
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.preview("\u{d55c}.txt".into())?;
    h.run_steps(1);
    write(&mut h, "typed");
    end(h, root)?;
    fs::remove_file(&file)?;
    fs::write(root.join("project").join(parts), "text")?;
    let mut h = start(root)?;
    assert_eq!(doc(&mut h).path, Path::new(parts));
    assert_eq!(doc(&mut h).text, "typed");
    assert!(!doc(&mut h).stale);
    Ok(())
}
