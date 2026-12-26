use super::*;
use crate::{Store, configure_style};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use std::fs;
use std::time::{Duration, Instant};

type Window = Harness<'static, Desktop>;

/// A trash in a folder, which numbers what it holds and takes nothing else back.
fn bin(folder: PathBuf) -> Bin {
    let count = std::sync::atomic::AtomicUsize::new(0);
    Arc::new(move |_, path| {
        let n = count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (at, to) = (folder.join(n.to_string()), path.to_owned());
        ruca_workspace::rename_new(path, &at)?;
        Ok(Arc::new(move |_folder| {
            if !at.exists() {
                return Err(gone());
            }
            #[cfg(unix)]
            return ruca_workspace::rename_into(&at, _folder, to.file_name().unwrap());
            #[cfg(not(unix))]
            ruca_workspace::rename_new(&at, &to)
        }))
    })
}

fn window(root: &Path) -> io::Result<(Window, PathBuf, PathBuf)> {
    let dir = root.join("project");
    let trash = root.join("trash");
    fs::create_dir_all(dir.join("docs"))?;
    fs::create_dir(&trash)?;
    fs::write(dir.join("docs/guide.md"), "guide")?;
    fs::write(dir.join("notes"), "first")?;
    let store = Store::new(root.join("profile"));
    store.add(&dir)?;
    let mut app = Desktop::new(store)?;
    app.bin = bin(trash.clone());
    app.right_sidebar_open = true;
    app.activity = Activity::Explorer;
    let mut h = Harness::builder()
        .with_size(vec2(1280., 800.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    h.run_steps(3);
    crate::tests::tree_read(&mut h);
    Ok((h, dir, trash))
}

fn undo(h: &mut Window) {
    h.state_mut().error = None;
    h.state_mut().tree_keys = true;
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(2);
    let deadline = Instant::now() + Duration::from_secs(90);
    while h.state().putting_back.is_some() {
        assert!(Instant::now() < deadline, "the undo never finished");
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
    crate::tests::tree_read(h);
}

fn throw(h: &mut Window, paths: &[&str]) -> io::Result<()> {
    let paths = paths.iter().map(PathBuf::from).collect();
    let workspace = h.state().workspace.clone().unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().error = None;
    h.state_mut()
        .throw_away(&ctx, Prompt::TrashMany { workspace, paths })?;
    thrown(h);
    let error = h.state_mut().error.take();
    error.map_or(Ok(()), |why| Err(io::Error::other(why)))
}

fn thrown(h: &mut Window) {
    let deadline = Instant::now() + Duration::from_secs(90);
    while h.state().trashing.is_some() {
        assert!(Instant::now() < deadline, "the trash was never reached");
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
    // The dialog had the keyboard until now, and lets go of it a frame later.
    h.run_steps(2);
}

#[test]
fn a_dialog_changes_nothing_in_a_workspace_opened_since() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, trash) = window(root.path())?;
    let workspace = root.path().join("elsewhere");
    let (path, name) = (PathBuf::from("notes"), String::from("other"));
    for prompt in [
        Prompt::Trash {
            workspace: workspace.clone(),
            path: path.clone(),
        },
        Prompt::TrashMany {
            workspace: workspace.clone(),
            paths: vec![path.clone(), "docs".into()],
        },
        Prompt::Rename {
            workspace: workspace.clone(),
            path: path.clone(),
            name: name.clone(),
        },
        Prompt::Move {
            workspace: workspace.clone(),
            path,
            folder: "docs".into(),
        },
        Prompt::Create {
            workspace: workspace.clone(),
            second: None,
            directory: PathBuf::new(),
            folder: false,
            name,
        },
    ] {
        let ctx = h.ctx.clone();
        let refused = match prompt {
            Prompt::Trash { .. } | Prompt::TrashMany { .. } => {
                h.state_mut().throw_away(&ctx, prompt)
            }
            _ => h.state_mut().change_entry(prompt),
        };
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains("nothing was changed"), "{refused}");
        assert!(h.state().prompt.is_some());
    }
    assert_eq!(fs::read_to_string(dir.join("notes"))?, "first");
    assert_eq!(fs::read_dir(&dir)?.count(), 2);
    assert_eq!(fs::read_dir(trash)?.count(), 0);
    Ok(())
}

#[test]
fn undo_puts_back_a_deleted_file_and_a_batch_with_a_folder() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, trash) = window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    let path = "notes".into();
    let ctx = h.ctx.clone();
    h.state_mut()
        .throw_away(&ctx, Prompt::Trash { workspace, path })?;
    thrown(&mut h);
    assert!(!dir.join("notes").exists() && h.state().prompt.is_none());
    undo(&mut h);
    assert_eq!(h.state().error, None);
    assert_eq!(fs::read_to_string(dir.join("notes"))?, "first");
    let names = |h: &Window| {
        let rows = h.state().explorer.as_ref().unwrap().rows();
        rows.iter().map(|r| r.path.clone()).collect::<Vec<_>>()
    };
    assert_eq!(names(&h), [Path::new("docs"), Path::new("notes")]);

    // The file goes first here, so its folder has to be back before it.
    throw(&mut h, &["docs/guide.md", "docs", "notes"])?;
    assert!(names(&h).is_empty());
    undo(&mut h);
    assert_eq!(h.state().error, None);
    assert_eq!(fs::read_to_string(dir.join("docs/guide.md"))?, "guide");
    assert_eq!(fs::read_to_string(dir.join("notes"))?, "first");
    assert_eq!(fs::read_dir(trash)?.count(), 0);
    // It was undone once; there is nothing left to undo.
    assert!(!h.state().tree_can_undo());

    // Picked with Shift the folder comes first, and what is in it is gone with it.
    throw(&mut h, &["docs", "docs/guide.md", "notes"])?;
    assert!(names(&h).is_empty());
    undo(&mut h);
    assert_eq!(h.state().error, None);
    assert_eq!(fs::read_to_string(dir.join("docs/guide.md"))?, "guide");
    assert_eq!(fs::read_to_string(dir.join("notes"))?, "first");
    Ok(())
}

#[test]
fn a_batch_that_stops_part_way_can_be_undone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, _) = window(root.path())?;
    let error = throw(&mut h, &["notes", "missing", "docs"]).unwrap_err();
    let error = error.to_string();
    assert!(error.starts_with("Could not move missing to the trash: "));
    assert!(!dir.join("notes").exists());
    // The dialog stays for what is left.
    assert!(
        matches!(&h.state().prompt, Some(Prompt::TrashMany { paths, .. }) if paths == &[PathBuf::from("docs")])
    );
    h.state_mut().prompt = None;
    undo(&mut h);
    assert_eq!(fs::read_to_string(dir.join("notes"))?, "first");
    Ok(())
}

#[test]
fn the_window_goes_on_while_items_are_on_their_way_to_the_trash() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let other = root.path().join("other");
    fs::create_dir(&other)?;
    fs::write(other.join("notes"), "other")?;
    Store::new(root.path().join("profile")).add(&other)?;
    let (mut h, _, trash) = window(root.path())?;
    let paths = h.state().projects.iter().map(|p| p.path.clone());
    let paths: Vec<_> = paths.collect();
    let find = |name| paths.iter().find(|p| p.ends_with(name)).unwrap().clone();
    let (dir, other) = (find("project"), find("other"));
    visit(&mut h, &dir);
    // Each item waits until the test lets it go.
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let (wait, bin) = (std::sync::Mutex::new(wait), bin(trash));
    h.state_mut().bin = Arc::new(move |folder, path| {
        wait.lock().unwrap().recv().map_err(io::Error::other)?;
        bin(folder, path)
    });
    let ask = |h: &mut Window, paths: &[&str]| {
        let paths = paths.iter().map(PathBuf::from).collect();
        let workspace = dir.clone();
        h.state_mut().prompt = Some(Prompt::TrashMany { workspace, paths });
        h.run_steps(3);
        h.get_by_label("Move to trash").click();
        h.run_steps(3);
    };
    let closing = |h: &mut Window| {
        h.state_mut().next = Some(crate::Navigation::Close);
        h.run_steps(2);
        matches!(h.state_mut().next.take(), Some(crate::Navigation::Close))
    };
    ask(&mut h, &["notes", "docs"]);
    // The dialog waits, whatever is pressed, and so does closing the window.
    h.get_by_label(crate::sidebar::THROWING);
    for button in ["Move to trash", "Cancel"] {
        let node = h.get_by_label(button);
        assert!(node.accesskit_node().is_disabled(), "{button}");
    }
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().prompt.is_some() && closing(&mut h));
    // Something else, as the command line, opens another workspace before the end.
    visit(&mut h, &other);
    for _ in 0..2 {
        go.send(()).unwrap();
    }
    thrown(&mut h);
    assert!(h.state().prompt.is_none() && h.state().error.is_none());
    assert!(!dir.join("notes").exists() && !dir.join("docs").exists());
    assert!(!h.state().tree_can_undo());
    undo(&mut h);
    assert_eq!(fs::read_to_string(other.join("notes"))?, "other");
    visit(&mut h, &dir);
    undo(&mut h);
    assert_eq!(h.state().error, None);
    assert_eq!(fs::read_to_string(dir.join("notes"))?, "first");
    assert!(dir.join("docs/guide.md").exists());

    // Another folder is at the path by the end. What went is of the one that was asked about.
    #[cfg(unix)]
    {
        let (here, away) = (dir.clone(), root.path().join("away"));
        let (bin, moved) = (self::bin(root.path().join("trash")), away.clone());
        h.state_mut().bin = Arc::new(move |folder, path| {
            let back = bin(folder, path)?;
            fs::rename(&here, &moved)?;
            fs::create_dir(&here)?;
            fs::write(here.join("notes"), "new")?;
            Ok(back)
        });
        ask(&mut h, &["notes", "docs/guide.md"]);
        thrown(&mut h);
        let error = h.state().error.clone().unwrap();
        assert!(error.starts_with("Could not move docs/guide.md"), "{error}");
        h.state_mut().prompt = None;
        undo(&mut h);
        assert_eq!(fs::read_to_string(dir.join("notes"))?, "new");
        assert_eq!(fs::read_to_string(away.join("notes"))?, "first");
    }
    Ok(())
}

#[test]
fn undo_leaves_what_has_the_name_now_and_works_once_it_is_free() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, trash) = window(root.path())?;
    throw(&mut h, &["notes"])?;
    fs::write(dir.join("notes"), "second")?;
    undo(&mut h);
    let error = h.state().error.clone().unwrap();
    assert!(error.contains("still in the trash"), "{error}");
    assert_eq!(fs::read_to_string(dir.join("notes"))?, "second");
    assert_eq!(fs::read_dir(&trash)?.count(), 1);
    fs::remove_file(dir.join("notes"))?;
    undo(&mut h);
    assert_eq!(h.state().error, None);
    assert_eq!(fs::read_to_string(dir.join("notes"))?, "first");

    // An editor whose unsaved text has the name keeps it.
    throw(&mut h, &["notes"])?;
    fs::write(dir.join("notes"), "second")?;
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.preview("notes".into())?;
    fs::remove_file(dir.join("notes"))?;
    undo(&mut h);
    assert!(h.state().error.as_ref().unwrap().contains("open file"));
    assert!(!dir.join("notes").exists());
    assert!(h.state().tree_can_undo());
    Ok(())
}

#[test]
fn undo_says_when_the_trash_was_emptied_or_the_folder_is_gone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, trash) = window(root.path())?;
    throw(&mut h, &["notes"])?;
    fs::remove_file(trash.join("0"))?;
    undo(&mut h);
    let error = h.state().error.clone().unwrap();
    assert!(error.contains("no longer be found in the trash"), "{error}");
    assert!(!h.state().tree_can_undo());

    throw(&mut h, &["docs/guide.md"])?;
    fs::remove_dir(dir.join("docs"))?;
    undo(&mut h);
    let error = h.state().error.clone().unwrap();
    assert!(error.contains("folder it was in is gone"), "{error}");
    // One made again under its name takes the file.
    fs::create_dir(dir.join("docs"))?;
    undo(&mut h);
    assert_eq!(h.state().error, None);
    assert_eq!(fs::read_to_string(dir.join("docs/guide.md"))?, "guide");
    // A link that took the folder's place is not followed.
    #[cfg(unix)]
    {
        let other = root.path().join("other");
        fs::create_dir(&other)?;
        throw(&mut h, &["docs/guide.md"])?;
        fs::remove_dir(dir.join("docs"))?;
        std::os::unix::fs::symlink(&other, dir.join("docs"))?;
        undo(&mut h);
        assert!(h.state().error.is_some());
        assert_eq!(fs::read_dir(other)?.count(), 0);
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn only_the_same_item_leaves_the_trash_and_only_for_a_free_name() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (at, to) = (root.path().join("in-trash"), root.path().join("notes"));
    fs::write(&at, "mine")?;
    let id = identity_at(&at)?;
    let folder = Dir::open_ambient_dir(root.path(), cap_std::ambient_authority())?;
    let take = || super::take(&at, id, &folder, std::ffi::OsStr::new("notes"));
    fs::write(&to, "new")?;
    assert!(take().is_err());
    assert_eq!(fs::read_to_string(&to)?, "new");
    fs::remove_file(&to)?;
    let kept = root.path().join("elsewhere");
    fs::rename(&at, &kept)?;
    fs::write(&at, "another")?;
    let error = take().unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(!to.exists());
    fs::rename(&kept, &at)?;
    take()?;
    assert_eq!(fs::read_to_string(&to)?, "mine");
    // Another item that took its place after the check goes back, over nothing.
    fs::rename(&to, &kept)?;
    fs::write(&to, "another")?;
    let keep_only = || super::keep_only(&at, id, &folder, std::ffi::OsStr::new("notes"));
    assert_eq!(keep_only().unwrap_err().kind(), io::ErrorKind::NotFound);
    assert!(!to.exists());
    assert_eq!(fs::read_to_string(&at)?, "another");
    fs::write(&to, "a third")?;
    let error = keep_only().unwrap_err().to_string();
    assert!(error.contains("could not go back"), "{error}");
    assert_eq!(fs::read_to_string(&at)?, "another");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_link_put_in_the_folder_s_place_during_the_move_is_not_followed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, trash) = window(root.path())?;
    let (docs, moved) = (dir.join("docs"), dir.join("moved"));
    let outside = root.path().join("outside");
    fs::create_dir(&outside)?;
    let (at, link) = (trash.join("guide"), outside.clone());
    h.state_mut().bin = Arc::new(move |_, path| {
        let id = identity_at(path)?;
        ruca_workspace::rename_new(path, &at)?;
        let (at, link, docs, moved) = (at.clone(), link.clone(), docs.clone(), moved.clone());
        Ok(Arc::new(move |folder| {
            // The checks are done; the move is next.
            fs::rename(&docs, &moved)?;
            std::os::unix::fs::symlink(&link, &docs)?;
            take(&at, id, folder, std::ffi::OsStr::new("guide.md"))
        }))
    });
    throw(&mut h, &["docs/guide.md"])?;
    undo(&mut h);
    assert_eq!(fs::read_dir(outside)?.count(), 0);
    // It went to the folder that was checked, wherever that is now.
    assert_eq!(fs::read_to_string(dir.join("moved/guide.md"))?, "guide");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_file_deleted_through_a_linked_folder_goes_back_to_the_real_one() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, _) = window(root.path())?;
    std::os::unix::fs::symlink("docs", dir.join("alias"))?;
    throw(&mut h, &["alias/guide.md"])?;
    assert!(!dir.join("docs/guide.md").exists());
    fs::remove_file(dir.join("alias"))?;
    undo(&mut h);
    assert_eq!(h.state().error, None);
    assert_eq!(fs::read_to_string(dir.join("docs/guide.md"))?, "guide");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_file_trashed_through_a_link_put_in_the_folder_s_place_never_comes_in() -> io::Result<()> {
    // What tells: the item still in its folder, where the trash put the other one, nothing.
    for (stays, known) in [(true, false), (false, true), (false, false)] {
        let root = tempfile::tempdir()?;
        let (mut h, dir, trash) = window(root.path())?;
        let (docs, moved) = (dir.join("docs"), dir.join("moved"));
        let outside = root.path().join("outside");
        fs::create_dir(&outside)?;
        fs::write(outside.join("guide.md"), "private")?;
        let at = trash.join("guide");
        let (docs_now, moved_now, bin_at) = (docs.clone(), moved.clone(), at.clone());
        h.state_mut().bin = Arc::new(move |folder, path| {
            let name = std::ffi::OsStr::new("guide.md");
            let (id, _) = trash_checked(folder, name, || {
                // The item is checked; the move by its path is next.
                fs::rename(&docs_now, &moved_now)?;
                std::os::unix::fs::symlink(&outside, &docs_now)?;
                if !stays {
                    fs::rename(moved_now.join(name), moved_now.join("away"))?;
                }
                ruca_workspace::rename_new(path, &bin_at)?;
                Ok(known.then(|| bin_at.clone()))
            })?;
            let at = bin_at.clone();
            Ok(Arc::new(move |folder| take(&at, id, folder, name)))
        });
        let result = throw(&mut h, &["docs/guide.md"]);
        if stays || known {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("another item of that name"), "{error}");
            assert!(!h.state().tree_can_undo());
        } else {
            result?;
        }
        // The real folder is back and the name is free, which is all an undo asks for.
        fs::remove_file(&docs)?;
        fs::rename(&moved, &docs)?;
        if stays {
            fs::remove_file(docs.join("guide.md"))?;
        }
        h.state_mut().prompt = None;
        undo(&mut h);
        assert!(!docs.join("guide.md").exists());
        assert_eq!(fs::read_to_string(at)?, "private");
    }
    Ok(())
}

#[test]
fn the_menu_undoes_the_explorer_s_last_change_once_and_only_its_own() -> io::Result<()> {
    use crate::app_menu::{Action, State, choose_for_test};
    let root = tempfile::tempdir()?;
    let (mut h, dir, _) = window(root.path())?;
    let ctx = h.ctx.clone();
    let allowed = |h: &Window, action| State::read(h.state(), &ctx).allowed(action);
    let workspace = h.state().workspace.clone().unwrap();
    let rename = |from: &str, name: &str| Prompt::Rename {
        workspace: workspace.clone(),
        path: from.into(),
        name: name.into(),
    };
    assert!(!allowed(&h, Action::Undo));
    h.state_mut().change_entry(rename("notes", "second"))?;
    h.state_mut().change_entry(rename("second", "third"))?;
    h.state_mut().tree_keys = true;
    h.run_steps(2);
    assert!(allowed(&h, Action::Undo) && !allowed(&h, Action::Redo));
    // Out of sight the explorer does not take the key.
    h.state_mut().right_sidebar_open = false;
    assert!(!allowed(&h, Action::Undo));
    h.state_mut().right_sidebar_open = true;
    // Nor does it in a window that is minimized or behind another.
    h.input_mut().focused = false;
    h.run_steps(1);
    assert!(!allowed(&h, Action::Undo));
    h.input_mut().focused = true;
    h.run_steps(1);
    let undos = &mut h.state_mut().tree_undo;
    let made = undos.remove(&workspace).unwrap();
    undos.insert("/elsewhere".into(), made.clone());
    assert!(!allowed(&h, Action::Undo));
    h.state_mut().tree_undo.insert(workspace.clone(), made);
    // Redo's keys are not Undo.
    h.key_press_modifiers(
        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        egui::Key::Z,
    );
    h.run_steps(3);
    assert!(dir.join("third").exists() && allowed(&h, Action::Undo));
    for _ in 0..2 {
        choose_for_test(h.state_mut(), Action::Undo);
        h.run_steps(3);
        assert_eq!(h.state().error, None);
        assert!(dir.join("second").exists() && !dir.join("third").exists());
        assert!(!allowed(&h, Action::Undo));
    }
    Ok(())
}

#[test]
fn an_undone_rename_or_move_takes_only_what_was_moved_and_can_be_tried_again() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, _) = window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    let said = |h: &Window, text: &str| {
        let error = h.state().error.clone().unwrap_or_default();
        assert!(error.contains(text) && h.state().tree_can_undo(), "{error}");
    };
    let text = |name: &str| fs::read_to_string(dir.join(name));
    h.state_mut().change_entry(Prompt::Rename {
        workspace: workspace.clone(),
        path: "notes".into(),
        name: "second".into(),
    })?;
    fs::write(dir.join("notes"), "new")?;
    undo(&mut h);
    said(&h, "That name is taken");
    assert!(h.state().prompt.is_none());
    fs::remove_file(dir.join("notes"))?;

    // Another file has the name by now. The user decides about that one.
    fs::rename(dir.join("second"), dir.join("third"))?;
    undo(&mut h);
    said(&h, "Could not undo the change to second");
    fs::write(dir.join("second"), "other")?;
    undo(&mut h);
    said(&h, "not what you renamed");
    let asked = h.state_mut().prompt.take();
    assert!(matches!(asked, Some(Prompt::Rename { path, name, .. })
        if path == Path::new("second") && name == "notes"));
    assert_eq!(text("second")?, "other");
    assert!(!dir.join("notes").exists());
    fs::remove_file(dir.join("second"))?;
    fs::rename(dir.join("third"), dir.join("second"))?;
    undo(&mut h);
    assert_eq!(h.state().error, None);
    assert_eq!(text("notes")?, "first");
    assert!(!h.state().tree_can_undo());

    h.state_mut().change_entry(Prompt::Move {
        workspace,
        path: "notes".into(),
        folder: "docs".into(),
    })?;
    fs::rename(dir.join("docs/notes"), dir.join("docs/kept"))?;
    fs::write(dir.join("docs/notes"), "other")?;
    undo(&mut h);
    said(&h, "not what you moved");
    let asked = h.state_mut().prompt.take();
    assert!(matches!(asked, Some(Prompt::Move { path, folder, .. })
        if path == Path::new("docs/notes") && folder.is_empty()));
    assert_eq!(text("docs/notes")?, "other");
    fs::rename(dir.join("docs/kept"), dir.join("docs/notes"))?;
    undo(&mut h);
    assert_eq!(h.state().error, None);
    assert_eq!(text("notes")?, "first");
    Ok(())
}

// Windows drops a space at the end of a name.
#[cfg(unix)]
#[test]
fn an_undo_gives_back_spaces_around_the_old_name_and_folder() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, _) = window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    fs::rename(dir.join("docs"), dir.join(" docs "))?;
    fs::rename(dir.join("notes"), dir.join(" docs / notes "))?;
    let old = PathBuf::from(" docs / notes ");
    let rename = || Prompt::Rename {
        workspace: workspace.clone(),
        path: old.clone(),
        name: " plan ".into(),
    };
    let to_the_top = || Prompt::Move {
        workspace: workspace.clone(),
        path: old.clone(),
        folder: String::new(),
    };
    let changes: [(&dyn Fn() -> Prompt, &str); 2] =
        [(&rename, " docs /plan"), (&to_the_top, " notes ")];
    for (change, now) in changes {
        // The second time a program has saved the file anew, so the undo asks.
        for asks in [false, true] {
            h.state_mut().change_entry(change())?;
            assert!(!dir.join(&old).exists());
            if asks {
                fs::write(dir.join("new"), "first")?;
                fs::rename(dir.join("new"), dir.join(now))?;
            }
            undo(&mut h);
            let asked = h.state_mut().prompt.take();
            assert_eq!(asked.is_some(), asks);
            if let Some(asked) = asked {
                h.state_mut().change_entry(asked)?;
            }
            assert_eq!(fs::read_to_string(dir.join(&old))?, "first");
            assert!(!dir.join(now).exists());
        }
    }
    Ok(())
}

#[test]
fn delete_by_key_asks_about_the_rows_in_the_tree_and_names_each_of_them() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, _) = window(root.path())?;
    let names: Vec<_> = (0..12).map(|n| format!("file {n:02}")).collect();
    for name in &names {
        fs::write(dir.join(name), "")?;
    }
    let tree = h.state_mut().explorer.as_mut().unwrap();
    tree.refresh_by_hand();
    tree.toggle(Path::new("docs"));
    crate::tests::tree_read(&mut h);
    let delete = |h: &mut Window, picked: &[&str]| {
        let app = h.state_mut();
        app.tree_selection = picked.iter().map(PathBuf::from).collect();
        app.tree_anchor = app.tree_selection.last().cloned();
        app.tree_keys = true;
        h.key_press(egui::Key::Delete);
        h.run_steps(2);
    };
    let asked = |h: &mut Window| {
        let asked = match h.state_mut().prompt.take() {
            Some(Prompt::Trash { path, .. }) => vec![path],
            Some(Prompt::TrashMany { paths, .. }) => paths,
            _ => vec![],
        };
        // The tree gets the keyboard back from the dialog.
        h.run_steps(8);
        asked
    };
    delete(&mut h, &["docs/guide.md", "notes"]);
    assert_eq!(asked(&mut h), ["docs/guide.md", "notes"].map(PathBuf::from));

    // What is folded away is no longer among the rows, nor is it what the keys are at.
    h.state_mut().explorer.as_mut().unwrap().collapse_all();
    h.run_steps(2);
    delete(&mut h, &["docs/guide.md", "notes"]);
    assert_eq!(asked(&mut h), [PathBuf::from("notes")]);
    delete(&mut h, &["notes", "docs/guide.md"]);
    assert_eq!(asked(&mut h), [PathBuf::from("notes")]);
    delete(&mut h, &["docs/guide.md"]);
    assert!(asked(&mut h).is_empty());
    // A row that was only just taken out of the selection is not the one meant.
    delete(&mut h, &["notes"]);
    asked(&mut h);
    h.state_mut().tree_anchor = Some("docs".into());
    h.key_press(egui::Key::Delete);
    h.run_steps(2);
    assert_eq!(asked(&mut h), [PathBuf::from("notes")]);

    let picked: Vec<_> = names.iter().map(String::as_str).collect();
    delete(&mut h, &picked);
    for name in &names {
        assert!(h.query_all_by_value(name).next().is_some(), "{name}");
    }
    assert_eq!(asked(&mut h).len(), names.len());
    Ok(())
}

/// Opens the workspace at `path` as a click on its card does.
fn visit(h: &mut Window, path: &Path) {
    let project = h.state().projects.iter().find(|p| p.path == path);
    let project = project.cloned().unwrap();
    h.state_mut().next = Some(crate::Navigation::Open(project, path.to_owned()));
    h.run_steps(3);
    assert_eq!(h.state().workspace.as_deref(), Some(path));
}

#[test]
fn each_workspace_keeps_its_own_last_change_to_undo() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let other = root.path().join("other");
    fs::create_dir(&other)?;
    fs::write(other.join("plan"), "other")?;
    Store::new(root.path().join("profile")).add(&other)?;
    let (mut h, _, _) = window(root.path())?;
    let paths = h.state().projects.iter().map(|p| p.path.clone());
    let paths: Vec<_> = paths.collect();
    let find = |name| paths.iter().find(|p| p.ends_with(name)).unwrap().clone();
    let (dir, other) = (find("project"), find("other"));
    visit(&mut h, &dir);
    throw(&mut h, &["notes"])?;

    // The other workspace undoes its own change alone, and once.
    visit(&mut h, &other);
    assert!(!h.state().tree_can_undo());
    undo(&mut h);
    h.state_mut().change_entry(Prompt::Rename {
        workspace: other.clone(),
        path: "plan".into(),
        name: "renamed".into(),
    })?;
    for _ in 0..2 {
        undo(&mut h);
        assert_eq!(h.state().error, None);
        assert!(other.join("plan").is_file() && !h.state().tree_can_undo());
    }
    assert!(!dir.join("notes").exists());

    // What cannot come back waits where it was deleted, whatever is open by then.
    visit(&mut h, &dir);
    fs::write(dir.join("notes"), "second")?;
    h.state_mut().tree_keys = true;
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.step();
    visit(&mut h, &other);
    crate::tests::tree_read(&mut h);
    let deadline = Instant::now() + Duration::from_secs(90);
    while h.state().putting_back.is_some() {
        assert!(Instant::now() < deadline, "the undo never finished");
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
    assert!(!h.state().tree_can_undo());
    assert_eq!(fs::read_to_string(dir.join("notes"))?, "second");
    fs::remove_file(dir.join("notes"))?;
    visit(&mut h, &dir);
    undo(&mut h);
    assert_eq!(h.state().error, None);
    assert_eq!(fs::read_to_string(dir.join("notes"))?, "first");
    Ok(())
}

#[test]
fn a_change_is_not_undone_in_another_folder_that_took_the_workspace_s_place() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let other = root.path().join("other");
    fs::create_dir(&other)?;
    Store::new(root.path().join("profile")).add(&other)?;
    let (mut h, _, _) = window(root.path())?;
    let paths = h.state().projects.iter().map(|p| p.path.clone());
    let paths: Vec<_> = paths.collect();
    let find = |name| paths.iter().find(|p| p.ends_with(name)).unwrap().clone();
    let (dir, other) = (find("project"), find("other"));
    visit(&mut h, &dir);
    throw(&mut h, &["notes"])?;
    visit(&mut h, &other);
    visit(&mut h, &dir);
    assert!(h.state().tree_can_undo());
    // Windows moves no folder that is in use.
    #[cfg(unix)]
    {
        visit(&mut h, &other);
        fs::rename(&dir, root.path().join("before"))?;
        fs::create_dir(&dir)?;
        visit(&mut h, &dir);
        assert!(!h.state().tree_can_undo());
        undo(&mut h);
        assert!(!dir.join("notes").exists());
        // It waits for the folder it was made in.
        visit(&mut h, &other);
        fs::remove_dir(&dir)?;
        fs::rename(root.path().join("before"), &dir)?;
        visit(&mut h, &dir);
        undo(&mut h);
        assert_eq!(h.state().error, None);
        assert!(dir.join("notes").is_file());
    }
    // Nor is it kept for a workspace that Ruca removed.
    fs::write(dir.join("notes"), "new")?;
    throw(&mut h, &["notes"])?;
    assert!(h.state().tree_can_undo());
    h.state_mut().let_go(&dir);
    assert!(h.state().tree_undo.is_empty());
    Ok(())
}

#[test]
fn a_dialog_without_the_focus_keeps_undo_from_the_explorer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, _) = window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    h.state_mut().change_entry(Prompt::Rename {
        workspace,
        path: "notes".into(),
        name: "renamed".into(),
    })?;
    h.state_mut().tree_keys = true;
    h.run_steps(2);
    assert!(h.state().tree_has_keys(&h.ctx));
    h.state_mut().open_project_form();
    h.run_steps(3);
    assert_eq!(h.ctx.memory(|m| m.focused()), None);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(3);
    assert!(dir.join("renamed").exists());
    Ok(())
}
