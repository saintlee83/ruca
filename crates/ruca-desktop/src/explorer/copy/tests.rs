use super::*;
use std::fs;

fn picked(explorer: &Explorer, names: &[&str]) -> io::Result<Selection> {
    let paths: Vec<_> = names.iter().map(PathBuf::from).collect();
    let source = Selection::new(explorer, &paths)?;
    source.prepare()?;
    Ok(source)
}

#[test]
fn folders_and_files_copy_across_workspaces_once_and_never_replace_a_sibling() -> io::Result<()> {
    let a = tempfile::tempdir()?;
    let b = tempfile::tempdir()?;
    fs::create_dir_all(a.path().join("folder/sub"))?;
    fs::write(a.path().join("folder/sub/문서"), [0, 255, 16])?;
    fs::write(a.path().join(".env"), "secret")?;
    fs::write(a.path().join("a.test.rs"), "new")?;
    let source = picked(
        &Explorer::open(a.path())?,
        &["folder/sub/문서", "folder", "a.test.rs", ".env", "folder"],
    )?;
    assert_eq!(source.files().len(), 3);
    fs::create_dir(b.path().join("folder"))?;
    fs::write(b.path().join("a.test.rs"), "existing")?;
    fs::write(b.path().join(".env"), "existing")?;
    let into = Explorer::open(b.path())?;
    let paste = || source.paste(Destination::new(&into, Path::new(""))?);
    let first = paste()?;
    assert_eq!(
        first,
        ["folder copy", "a.test copy.rs", ".env copy"].map(PathBuf::from)
    );
    assert_eq!(
        fs::read(b.path().join("folder copy/sub/문서"))?,
        [0, 255, 16]
    );
    assert_eq!(fs::read_to_string(b.path().join("a.test.rs"))?, "existing");
    assert_eq!(fs::read_to_string(b.path().join(".env"))?, "existing");
    let second = paste()?;
    assert_eq!(
        second,
        ["folder copy 2", "a.test copy 2.rs", ".env copy 2"].map(PathBuf::from)
    );
    Ok(())
}

#[test]
fn changed_sources_rollback_only_the_new_entries() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    fs::create_dir_all(path.join("one/sub"))?;
    fs::create_dir(path.join("into"))?;
    fs::write(path.join("one/sub/first"), "one")?;
    fs::write(path.join("second"), "two")?;
    fs::write(path.join("into/one"), "untouched")?;
    let explorer = Explorer::open(path)?;
    let selection = picked(&explorer, &["one", "second"])?;
    fs::remove_file(path.join("second"))?;
    fs::write(path.join("second"), "new")?;
    assert!(
        selection
            .paste(Destination::new(&explorer, Path::new("into"))?)
            .is_err()
    );
    assert_eq!(fs::read_dir(path.join("into"))?.count(), 1);
    assert_eq!(fs::read_to_string(path.join("into/one"))?, "untouched");
    let selection = picked(&explorer, &["one"])?;
    fs::write(path.join("one/sub/first"), "changed")?;
    assert!(
        selection
            .paste(Destination::new(&explorer, Path::new("into"))?)
            .is_err()
    );
    assert_eq!(fs::read_dir(path.join("into"))?.count(), 1);
    Ok(())
}

#[test]
fn folders_cannot_go_into_themselves_or_a_nested_workspace() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    fs::create_dir_all(root.path().join("src/sub"))?;
    let explorer = Explorer::open(root.path())?;
    let source = picked(&explorer, &["src"])?;
    let nested = Explorer::open(&root.path().join("src/sub"))?;
    assert!(
        source
            .paste(Destination::new(&nested, Path::new(""))?)
            .is_err()
    );
    for name in ["src", "src/sub", "SRC", "../src", "/", "src/../src"] {
        let target = Destination::new(&explorer, Path::new(name));
        assert!(
            target.and_then(|dest| source.paste(dest)).is_err(),
            "{name}"
        );
    }
    assert_eq!(fs::read_dir(root.path().join("src/sub"))?.count(), 0);
    for name in ["", "..", "/tmp", "../src", ".git"] {
        assert!(picked(&explorer, &[name]).is_err());
    }
    Ok(())
}

#[test]
fn a_replaced_target_never_receives_the_paste() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let base = root.path();
    fs::write(base.join("x"), "source")?;
    fs::create_dir(base.join("into"))?;
    let explorer = Explorer::open(base)?;
    let selection = picked(&explorer, &["x"])?;
    let target = Destination::new(&explorer, Path::new("into"))?;
    let target = match fs::rename(base.join("into"), base.join("moved")) {
        Ok(()) => {
            fs::create_dir(base.join("into"))?;
            target
        }
        #[cfg(windows)]
        Err(error)
            if error.raw_os_error()
                == Some(windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION as i32) =>
        {
            // cap-std pins a Windows directory without FILE_SHARE_DELETE.
            // Confirm the move was blocked, then exercise the same identity
            // mismatch with a different path and the original open handle.
            target.check()?;
            assert!(!base.join("moved").try_exists()?);
            fs::create_dir(base.join("moved"))?;
            Destination {
                path: "moved".into(),
                ..target
            }
        }
        Err(error) => return Err(error),
    };
    assert!(selection.paste(target).is_err());
    assert_eq!(fs::read_dir(base.join("moved"))?.count(), 0);
    assert_eq!(fs::read_dir(base.join("into"))?.count(), 0);
    Ok(())
}

#[test]
fn a_workspace_that_is_shown_and_copied_from_can_be_deleted() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("topic");
    fs::create_dir(&path)?;
    fs::write(path.join("one"), "x")?;
    let explorer = Explorer::open(&path)?;
    let copied = picked(&explorer, &["one"])?;
    fs::remove_dir_all(&path)?;
    assert!(!path.exists());
    drop((explorer, copied));
    Ok(())
}

#[test]
fn an_open_missing_document_reserves_its_name_during_paste() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let base = root.path();
    fs::write(base.join("x"), "source")?;
    fs::create_dir(base.join("into"))?;
    let mut explorer = Explorer::open(base)?;
    let selection = picked(&explorer, &["x"])?;
    fs::write(base.join("into/x"), "draft")?;
    explorer.preview("into/x".into())?;
    explorer.documents[0].text.push('!');
    fs::remove_file(base.join("into/x"))?;
    let paths = selection.paste(Destination::new(&explorer, Path::new("into"))?)?;
    assert_eq!(paths, [PathBuf::from("into/x copy")]);
    assert!(!base.join("into/x").exists());
    assert_eq!(explorer.documents[0].text, "draft!");
    Ok(())
}

#[cfg(unix)]
#[test]
fn symlinks_never_supply_source_bytes_or_select_a_destination() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir()?;
    let base = root.path();
    fs::create_dir(base.join("real"))?;
    fs::create_dir(base.join("into"))?;
    fs::write(base.join("real/file"), "untouched")?;
    symlink(base.join("real"), base.join("alias"))?;
    symlink(base.join("real/file"), base.join("link"))?;
    let explorer = Explorer::open(base)?;
    assert!(picked(&explorer, &["link"]).is_err());
    assert!(picked(&explorer, &["alias/file"]).is_err());
    assert!(Destination::new(&explorer, Path::new("alias")).is_err());
    let source = picked(&explorer, &["real/file"])?;
    symlink(base.join("real/file"), base.join("into/file"))?;
    let names = source.paste(Destination::new(&explorer, Path::new("into"))?)?;
    assert_eq!(names, [PathBuf::from("into/file copy")]);
    assert!(picked(&explorer, &["into"]).is_err());
    assert_eq!(fs::read_to_string(base.join("real/file"))?, "untouched");
    Ok(())
}

#[test]
fn copy_suffixes_keep_unicode_stems_and_extensions_within_name_limits() {
    for (name, ending) in [
        ("한".repeat(83) + ".rs", " copy 2.rs"),
        ("z.".to_owned() + &"x".repeat(253), " copy 2"),
    ] {
        let next = candidate(&name, 2);
        assert!(next.len() <= 255);
        assert!(next.ends_with(ending));
    }
}

#[test]
fn rollback_keeps_a_replaced_file_and_never_removes_unowned_children() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::write(root.join("new"), "copy")?;
    fs::create_dir(root.join("folder"))?;
    let tree = Explorer::open(root)?;
    let created = |name: &str| -> io::Result<Written> {
        Ok(Written {
            path: name.into(),
            revision: Entry::open(&tree.root, OsStr::new(name))?.revision()?,
        })
    };
    let file = created("new")?;
    let dir = created("folder")?;
    fs::write(root.join("foreign"), "replacement")?;
    fs::remove_file(root.join("new"))?;
    fs::rename(root.join("foreign"), root.join("new"))?;
    fs::write(root.join("folder/foreign"), "keep")?;
    assert!(file.remove(&tree.root).is_err());
    assert!(dir.remove(&tree.root).is_err());
    assert_eq!(fs::read_to_string(root.join("new"))?, "replacement");
    assert_eq!(fs::read_to_string(root.join("folder/foreign"))?, "keep");
    Ok(())
}

#[test]
fn saved_bytes_take_a_free_name_inside_the_folder_and_nothing_else() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("project");
    fs::create_dir_all(root.join("notes"))?;
    fs::write(root.join("notes/a.png"), "first")?;
    fs::write(root.join("notes/draft copy.md"), "")?;
    let mut explorer = Explorer::open(&root)?;
    explorer.preview("notes/draft copy.md".into())?;
    // Its text is still in the window.
    fs::remove_file(root.join("notes/draft copy.md"))?;
    fs::write(root.join("notes/draft.md"), "")?;
    let to = Destination::new(&explorer, Path::new("notes"))?;
    assert_eq!(to.save("a.png", b"second")?, "a copy.png");
    assert_eq!(to.save("b.png", b"new")?, "b.png");
    assert_eq!(to.save("draft.md", b"new")?, "draft copy 2.md");
    assert_eq!(fs::read(root.join("notes/a.png"))?, b"first");
    assert_eq!(fs::read(root.join("notes/a copy.png"))?, b"second");
    for name in ["", "..", "../c.png", "x/c.png", ".git"] {
        assert!(to.save(name, b"no").is_err(), "{name}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        // A link that leads nowhere yet is a taken name, not a way out.
        symlink("../../out.png", root.join("notes/c.png"))?;
        assert_eq!(to.save("c.png", b"in")?, "c copy.png");
        assert!(!dir.path().join("out.png").exists());
        symlink(dir.path(), root.join("up"))?;
        assert!(Destination::new(&explorer, Path::new("up")).is_err());
    }
    let count = fs::read_dir(root.join("notes"))?.count();
    let moved = fs::rename(root.join("notes"), root.join("moved"));
    if cfg!(windows) {
        // A folder that is open stays where it is.
        assert!(moved.is_err());
        return Ok(());
    }
    moved?;
    fs::create_dir(root.join("notes"))?;
    assert!(to.save("late.png", b"no").is_err());
    assert_eq!(fs::read_dir(root.join("moved"))?.count(), count);
    assert_eq!(fs::read_dir(root.join("notes"))?.count(), 0);
    Ok(())
}

#[test]
fn a_saved_file_has_its_name_only_once_it_is_whole() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let explorer = Explorer::open(dir.path())?;
    let to = Destination::new(&explorer, Path::new(""))?;
    let bytes = vec![7; 64 * 1024 * 1024];
    let at = dir.path().join("large.png");
    std::thread::scope(|scope| {
        let save = scope.spawn(|| to.save("large.png", &bytes));
        while !save.is_finished() {
            if let Ok(file) = fs::metadata(&at) {
                assert_eq!(file.len(), bytes.len() as u64);
            }
        }
        save.join().unwrap()
    })?;
    // Too long for a name, so it is known only when all is written.
    let long = format!("{}.png", "x".repeat(300));
    assert!(to.save(&long, b"no").is_err());
    let names = fs::read_dir(dir.path())?.map(|file| Ok(file?.file_name()));
    assert_eq!(names.collect::<io::Result<Vec<_>>>()?, ["large.png"]);
    Ok(())
}
