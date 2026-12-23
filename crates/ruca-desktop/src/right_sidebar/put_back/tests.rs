use super::*;
use crate::{Store, configure_style};
use egui_kittest::Harness;
use std::fs;
use std::time::{Duration, Instant};

type Window = Harness<'static, Desktop>;

/// A trash in a folder, which numbers what it holds and takes nothing else back.
fn bin(folder: PathBuf) -> Bin {
    let count = std::sync::atomic::AtomicUsize::new(0);
    Arc::new(move |path| {
        let n = count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (at, to) = (folder.join(n.to_string()), path.to_owned());
        ruca_workspace::rename_new(path, &at)?;
        Ok(Arc::new(move || {
            if !at.exists() {
                return Err(gone());
            }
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
    Ok((h, dir, trash))
}

fn undo(h: &mut Window) {
    h.state_mut().error = None;
    h.state_mut().tree_keys = true;
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(2);
    let deadline = Instant::now() + Duration::from_secs(30);
    while h.state().putting_back.is_some() {
        assert!(Instant::now() < deadline, "the undo never finished");
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
}

fn throw(h: &mut Window, paths: &[&str]) -> io::Result<()> {
    let paths = paths.iter().map(PathBuf::from).collect();
    h.state_mut().change_entry(Prompt::TrashMany(paths))
}

#[test]
fn undo_puts_back_a_deleted_file_and_a_batch_with_a_folder() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, trash) = window(root.path())?;
    h.state_mut().change_entry(Prompt::Trash("notes".into()))?;
    assert!(!dir.join("notes").exists());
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
    assert!(h.state().tree_undo.is_none());
    Ok(())
}

#[test]
fn a_batch_that_stops_part_way_can_be_undone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir, _) = window(root.path())?;
    assert!(throw(&mut h, &["notes", "missing"]).is_err());
    assert!(!dir.join("notes").exists());
    h.state_mut().prompt = None;
    undo(&mut h);
    assert_eq!(fs::read_to_string(dir.join("notes"))?, "first");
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
    assert!(h.state().tree_undo.is_some());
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
    assert!(h.state().tree_undo.is_none());

    throw(&mut h, &["docs/guide.md"])?;
    fs::remove_dir(dir.join("docs"))?;
    undo(&mut h);
    let error = h.state().error.clone().unwrap();
    assert!(error.contains("folder it was in is gone"), "{error}");
    // Nor does it follow a link that took the folder's place.
    #[cfg(unix)]
    {
        let other = root.path().join("other");
        fs::create_dir(&other)?;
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
    let id = identity(&at)?;
    fs::write(&to, "new")?;
    assert!(take(&at, id, &to).is_err());
    assert_eq!(fs::read_to_string(&to)?, "new");
    fs::remove_file(&to)?;
    let kept = root.path().join("elsewhere");
    fs::rename(&at, &kept)?;
    fs::write(&at, "another")?;
    let error = take(&at, id, &to).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(!to.exists());
    fs::rename(&kept, &at)?;
    take(&at, id, &to)?;
    assert_eq!(fs::read_to_string(&to)?, "mine");
    Ok(())
}
