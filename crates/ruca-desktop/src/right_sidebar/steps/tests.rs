use super::super::put_back::tests::{Window, redo, throw, thrown, undo, visit, window};
use super::*;
use crate::Store;
use egui_kittest::kittest::Queryable;
use std::{
    fs, io,
    sync::Arc,
    time::{Duration, Instant},
};

fn rename(h: &mut Window, from: &str, name: &str) -> io::Result<()> {
    let workspace = h.state().workspace.clone().unwrap();
    h.state_mut().change_entry(Prompt::Rename {
        workspace,
        path: from.into(),
        name: name.into(),
    })
}

fn into(h: &mut Window, path: &str, folder: &str) -> io::Result<()> {
    let workspace = h.state().workspace.clone().unwrap();
    h.state_mut().change_entry(Prompt::Move {
        workspace,
        path: path.into(),
        folder: folder.into(),
    })
}

fn error(h: &Window) -> &str {
    h.state().error.as_deref().unwrap_or_default()
}

fn can(h: &Window) -> (bool, bool) {
    (h.state().tree_can_undo(), h.state().tree_can_redo())
}

/// Says yes to the question before a deletion, which goes to the test's own trash.
fn confirm(h: &mut Window) {
    h.run_steps(2);
    h.get_by_label("Move to trash").click();
    h.run_steps(3);
    thrown(h);
    h.run_steps(8);
}

/// Every path in the project, in order.
fn paths(dir: &Path) -> Vec<String> {
    let mut found = vec![];
    for entry in fs::read_dir(dir).unwrap() {
        let at = entry.unwrap().path();
        if at.is_dir() {
            let below = paths(&at);
            let name = at.file_name().unwrap().to_string_lossy();
            found.extend(below.iter().map(|path| format!("{name}/{path}")));
        }
        found.push(at.file_name().unwrap().to_string_lossy().into_owned());
    }
    found.sort();
    found
}

#[test]
fn undo_goes_back_step_by_step_and_redo_forward_and_each_says_what_it_did() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, trash) = window(root.path())?;
    let mut were = vec![paths(&dir)];
    rename(&mut h, "notes", "plan")?;
    were.push(paths(&dir));
    into(&mut h, "plan", "docs")?;
    were.push(paths(&dir));
    rename(&mut h, "docs", "papers")?;
    were.push(paths(&dir));
    throw(&mut h, &["papers/plan"])?;
    were.push(paths(&dir));
    assert_eq!(were[4], ["papers", "papers/guide.md"]);

    let said = |h: &Window, text: &str| {
        // Windows words a path differently.
        let told = toast::said(&h.ctx).join("\n").replace('\\', "/");
        assert_eq!(told, text);
    };
    let undone = [
        "Undo: put back papers/plan",
        "Undo: renamed papers to docs",
        "Undo: moved docs/plan to plan",
        "Undo: renamed plan to notes",
    ];
    for (undone, was) in undone.into_iter().zip(were.iter().rev().skip(1)) {
        undo(&mut h);
        assert_eq!(error(&h), "");
        assert_eq!(&paths(&dir), was);
        said(&h, undone);
    }
    assert_eq!(can(&h), (false, true));
    undo(&mut h);
    assert_eq!(paths(&dir), were[0]);

    let redone = [
        "Redo: renamed notes to plan",
        "Redo: moved plan to docs/plan",
        "Redo: renamed docs to papers",
    ];
    for (redone, now) in redone.into_iter().zip(&were[1..]) {
        redo(&mut h);
        assert_eq!(error(&h), "");
        assert_eq!(&paths(&dir), now);
        said(&h, redone);
    }
    // A deletion is not done again without the question that names the item.
    redo(&mut h);
    h.run_steps(2);
    assert_eq!(paths(&dir), were[3]);
    h.get_by_label("Move to trash?");
    h.get_by_label("papers/plan");
    h.get_by_label("Cancel").click();
    h.run_steps(8);
    assert!(h.state().prompt.is_none());
    assert_eq!((paths(&dir), can(&h)), (were[3].clone(), (true, true)));
    redo(&mut h);
    confirm(&mut h);
    assert_eq!((paths(&dir), can(&h)), (were[4].clone(), (true, false)));
    assert_eq!(fs::read_dir(&trash)?.count(), 1);
    undo(&mut h);
    undo(&mut h);
    assert_eq!((paths(&dir), can(&h)), (were[2].clone(), (true, true)));
    // Any other change ends what could be done again.
    rename(&mut h, "docs/plan", "notes")?;
    assert_eq!(can(&h), (true, false));
    Ok(())
}

#[test]
fn a_batch_is_done_again_as_one_and_a_change_since_keeps_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, trash) = window(root.path())?;
    throw(&mut h, &["docs/guide.md", "docs", "notes"])?;
    undo(&mut h);
    assert_eq!((paths(&dir).len(), can(&h)), (3, (false, true)));
    redo(&mut h);
    // What lies in a folder went with it.
    assert!(
        matches!(&h.state().prompt, Some(Prompt::TrashMany { paths, .. })
        if paths == &["docs", "notes"].map(PathBuf::from))
    );
    // Only a file is known to be as it was, so the dialog says what goes with a folder.
    let warned = |h: &mut Window| {
        h.run_steps(2);
        h.query_by_label_contains("what was added after Undo")
            .is_some()
    };
    assert!(warned(&mut h));
    confirm(&mut h);
    assert!(paths(&dir).is_empty());
    undo(&mut h);
    assert_eq!((paths(&dir).len(), can(&h)), (3, (false, true)));

    // Written since, by the same name or by a new file in its place, it is not what was deleted.
    for path in ["docs", "notes"] {
        let workspace = h.state().workspace.clone().unwrap();
        h.state_mut().prompt = trash_prompt(&workspace, vec![path.into()]);
        assert!(!warned(&mut h), "{path}");
        h.state_mut().prompt = None;
        h.run_steps(8);
    }
    let past = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    fs::File::options()
        .write(true)
        .open(dir.join("notes"))?
        .set_modified(past)?;
    redo(&mut h);
    assert!(h.state().prompt.is_none());
    assert!(
        error(&h).contains("Redo does not delete notes"),
        "{}",
        error(&h)
    );
    assert_eq!((paths(&dir).len(), can(&h)), (3, (false, false)));
    assert_eq!(fs::read_dir(trash)?.count(), 0);
    Ok(())
}

#[test]
fn a_change_while_the_dialog_is_open_keeps_the_file_and_ends_the_redo() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, trash) = window(root.path())?;
    let write = |text: &str| fs::write(dir.join("notes"), text);
    throw(&mut h, &["notes"])?;
    undo(&mut h);
    redo(&mut h);
    write("written while the dialog was open")?;
    confirm(&mut h);
    let refused = |h: &Window| {
        let told = error(h).contains("Redo does not delete notes");
        told && h.state().prompt.is_none()
    };
    assert!(refused(&h), "{}", error(&h));
    assert_eq!((paths(&dir).len(), can(&h)), (3, (false, false)));
    assert_eq!(fs::read_dir(&trash)?.count(), 0);

    // What went before it stays gone, and Undo has that.
    throw(&mut h, &["docs", "notes"])?;
    undo(&mut h);
    redo(&mut h);
    write("and once more, longer")?;
    confirm(&mut h);
    assert!(refused(&h), "{}", error(&h));
    assert_eq!(
        (paths(&dir), can(&h)),
        (vec!["notes".into()], (true, false))
    );
    undo(&mut h);
    assert_eq!((paths(&dir).len(), error(&h)), (3, ""));
    Ok(())
}

#[test]
fn the_dialog_of_redo_still_looks_once_the_list_ended_or_a_part_is_done() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, trash) = window(root.path())?;
    let refused = |h: &Window| {
        let told = error(h).contains("Redo does not delete notes");
        assert!(told && h.state().prompt.is_none(), "{}", error(h));
    };
    // Files from another app arrive while the question is open. Undo does not cover them.
    throw(&mut h, &["notes"])?;
    undo(&mut h);
    redo(&mut h);
    let from = root.path().join("dropped");
    fs::write(&from, "dropped")?;
    // The test's own path can be another name of it: a link on macOS, a short name on Windows.
    let (ctx, here) = (h.ctx.clone(), h.state().workspace.clone().unwrap());
    h.state_mut()
        .import_entries(&ctx, &here, vec![from], PathBuf::new())?;
    let deadline = Instant::now() + Duration::from_secs(90);
    while h.state().tree_can_redo() {
        assert!(Instant::now() < deadline, "the files never arrived");
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
    fs::write(dir.join("notes"), "written while the dialog was open")?;
    confirm(&mut h);
    refused(&h);
    assert_eq!(fs::read_dir(&trash)?.count(), 0);

    // One of two could not go at first. The other can still be undone.
    throw(&mut h, &["docs", "notes"])?;
    undo(&mut h);
    redo(&mut h);
    let working = h.state().bin.clone();
    let bin = working.clone();
    h.state_mut().bin = Arc::new(
        move |folder, path, expected| match path.ends_with("notes") {
            true => Err(io::Error::other("busy")),
            false => bin(folder, path, expected),
        },
    );
    confirm(&mut h);
    assert!(error(&h).contains("busy"), "{}", error(&h));
    fs::write(dir.join("notes"), "and once more, longer")?;
    confirm(&mut h);
    refused(&h);
    assert_eq!(
        (paths(&dir), can(&h)),
        (vec!["dropped".into(), "notes".into()], (true, false))
    );
    undo(&mut h);
    assert_eq!((paths(&dir).len(), error(&h)), (4, ""));

    // Without a change it goes, and Undo has it, also after the list ended.
    h.state_mut().bin = working;
    throw(&mut h, &["notes"])?;
    undo(&mut h);
    redo(&mut h);
    h.state_mut().tree_history.end();
    confirm(&mut h);
    assert_eq!(
        (dir.join("notes").exists(), can(&h)),
        (false, (true, false))
    );
    Ok(())
}

#[test]
fn a_dialog_that_undo_opened_counts_as_the_undo_only_if_it_is_confirmed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, _) = window(root.path())?;
    rename(&mut h, "docs", "papers")?;
    rename(&mut h, "notes", "plan")?;
    // A program saved the file anew.
    let save = |name: &str| -> io::Result<()> {
        fs::write(dir.join("new"), "second")?;
        fs::rename(dir.join("new"), dir.join(name))
    };
    save("plan")?;
    undo(&mut h);
    h.run_steps(2);
    h.get_by_label("Cancel").click();
    h.run_steps(8);
    assert!(h.state().prompt.is_none() && dir.join("plan").exists());
    // The same change by hand is a new one.
    rename(&mut h, "plan", "notes")?;
    assert_eq!(can(&h), (true, false));
    undo(&mut h);
    assert!(dir.join("plan").exists());
    // Confirmed, it takes the step back, and Redo has it.
    save("plan")?;
    undo(&mut h);
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(8);
    assert!(h.state().prompt.is_none() && dir.join("notes").exists());
    redo(&mut h);
    assert_eq!(error(&h), "");
    assert!(dir.join("plan").exists());
    undo(&mut h);
    undo(&mut h);
    assert!(dir.join("docs").exists());
    assert_eq!(can(&h), (false, true));
    Ok(())
}

#[test]
fn a_file_that_stays_away_does_not_keep_the_other_steps_out_of_reach() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, _) = window(root.path())?;
    rename(&mut h, "docs", "papers")?;
    rename(&mut h, "notes", "plan")?;
    // It can come back, as with a branch, so the first refusal keeps the step.
    let away = root.path().join("away");
    fs::rename(dir.join("plan"), &away)?;
    undo(&mut h);
    assert!(error(&h).contains("the change to plan"), "{}", error(&h));
    fs::rename(&away, dir.join("plan"))?;
    undo(&mut h);
    assert_eq!(error(&h), "");
    assert!(dir.join("notes").exists() && dir.join("papers").exists());
    redo(&mut h);
    fs::remove_file(dir.join("plan"))?;
    for leaves in [false, true] {
        undo(&mut h);
        assert_eq!(error(&h).contains("leaves it out"), leaves, "{}", error(&h));
    }
    undo(&mut h);
    assert_eq!(error(&h), "");
    assert!(dir.join("docs").exists());
    Ok(())
}

#[test]
fn a_move_goes_back_only_to_its_own_folder_which_does_not_block_the_others() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, _) = window(root.path())?;
    rename(&mut h, "notes", "plan")?;
    into(&mut h, "docs/guide.md", "")?;
    fs::remove_dir(dir.join("docs"))?;
    undo(&mut h);
    let gone = "the folder docs is no longer there";
    assert!(error(&h).contains(gone), "{}", error(&h));
    // One made again under its name will do.
    fs::create_dir(dir.join("docs"))?;
    undo(&mut h);
    assert_eq!(error(&h), "");
    assert!(dir.join("docs/guide.md").is_file());
    redo(&mut h);
    assert!(dir.join("guide.md").is_file());
    fs::remove_dir(dir.join("docs"))?;
    // A link in its place leads elsewhere.
    #[cfg(unix)]
    {
        fs::create_dir(dir.join("other"))?;
        std::os::unix::fs::symlink("other", dir.join("docs"))?;
    }
    for leaves in [false, true] {
        undo(&mut h);
        assert!(error(&h).contains(gone), "{}", error(&h));
        assert_eq!(error(&h).contains("leaves it out"), leaves);
    }
    assert!(dir.join("guide.md").is_file());
    undo(&mut h);
    assert_eq!(error(&h), "");
    assert!(dir.join("notes").is_file());
    Ok(())
}

#[test]
fn fifty_steps_are_kept_and_a_change_that_undo_does_not_cover_ends_them() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, _) = window(root.path())?;
    for n in 0..=MOST {
        let from = n.checked_sub(1).map_or("notes".into(), |n| format!("{n}"));
        rename(&mut h, &from, &n.to_string())?;
    }
    for _ in 0..MOST {
        undo(&mut h);
        assert_eq!(error(&h), "");
    }
    // The very first is forgotten.
    assert_eq!(can(&h), (false, true));
    assert!(dir.join("0").exists());
    redo(&mut h);
    let ctx = h.ctx.clone();
    let workspace = h.state().workspace.clone().unwrap();
    let ask = super::super::RowAsk::Duplicate("1".into());
    h.state_mut().explorer_action(&ctx, &workspace, ask);
    assert_eq!((error(&h), can(&h)), ("", (false, false)));
    assert_eq!(paths(&dir).len(), 4);
    Ok(())
}

#[test]
fn the_steps_end_with_the_workspace_and_are_of_its_folder_alone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let other = root.path().join("other");
    fs::create_dir(&other)?;
    fs::write(other.join("notes"), "other")?;
    Store::new(root.path().join("profile")).add(&other)?;
    let (mut h, _, _) = window(root.path())?;
    let all: Vec<_> = h.state().projects.iter().map(|p| p.path.clone()).collect();
    let find = |name| all.iter().find(|p| p.ends_with(name)).unwrap().clone();
    let (dir, other) = (find("project"), find("other"));
    visit(&mut h, &dir);
    rename(&mut h, "notes", "plan")?;
    assert_eq!(can(&h), (true, false));
    // Opened again it is still the same one.
    h.state_mut().select_workspace(dir.clone());
    crate::tests::tree_read(&mut h);
    assert_eq!(can(&h), (true, false));

    // Another one ends them, also when nothing was changed there.
    visit(&mut h, &other);
    visit(&mut h, &dir);
    assert_eq!(can(&h), (false, false));

    // An undo that ends while another one is open tells what it did, and nothing is left there.
    throw(&mut h, &["plan"])?;
    fs::write(dir.join("plan"), "second")?;
    h.state_mut().tree_keys = true;
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.step();
    visit(&mut h, &other);
    undo(&mut h);
    assert_eq!(can(&h), (false, false));
    assert_eq!(fs::read_to_string(other.join("notes"))?, "other");
    assert_eq!(fs::read_to_string(dir.join("plan"))?, "second");
    rename(&mut h, "notes", "own")?;
    visit(&mut h, &dir);
    assert_eq!(can(&h), (false, false));
    undo(&mut h);
    assert!(dir.join("plan").exists() && other.join("own").exists());

    // Another folder that took the place of this one while it was open. Windows moves no folder
    // that is in use.
    #[cfg(unix)]
    {
        throw(&mut h, &["plan"])?;
        fs::rename(&dir, root.path().join("before"))?;
        fs::create_dir(&dir)?;
        h.state_mut().select_workspace(dir.clone());
        crate::tests::tree_read(&mut h);
        assert_eq!(can(&h), (false, false));
        undo(&mut h);
        assert!(!dir.join("plan").exists());
        fs::write(dir.join("plan"), "new")?;
    }
    // Nor are they kept for a workspace that Ruca removed.
    throw(&mut h, &["plan"])?;
    assert_eq!(can(&h), (true, false));
    h.state_mut().let_go(&dir);
    assert_eq!(can(&h), (false, false));
    Ok(())
}
