//! What a look at the files of open documents reads, and what it does to them.
use super::*;

fn folder() -> io::Result<(tempfile::TempDir, Dir)> {
    let tmp = tempfile::tempdir()?;
    let root = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
    Ok((tmp, root))
}

/// Looks at them as the window has it done, and names those whose files were read.
fn read(root: &Dir, docs: &mut [Document]) -> Vec<String> {
    let looked = docs.iter_mut().filter_map(|doc| {
        let found = doc.look().run(root);
        let read = found.is_some();
        doc.take_in(found);
        read.then(|| doc.path.display().to_string())
    });
    looked.collect()
}

/// Looks until every file is known so long that it is not read any more.
fn settle(root: &Dir, docs: &mut [Document]) {
    let until = Instant::now() + Duration::from_secs(90);
    while !read(root, docs).is_empty() {
        assert!(Instant::now() < until, "files are read again and again");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn only_the_file_that_changed_is_read_again() -> io::Result<()> {
    let (tmp, root) = folder()?;
    let mut docs = vec![];
    for number in 0..20 {
        fs::write(tmp.path().join(number.to_string()), "text")?;
        docs.push(Document::open(&root, number.to_string().into())?);
    }
    fs::write(tmp.path().join("binary"), b"a\0b")?;
    docs.push(Document::open_as(&root, "binary".into(), true)?);
    // A write as fast as the file system's clock could be missed, so each is read once more.
    assert_eq!(read(&root, &mut docs).len(), 21);
    settle(&root, &mut docs);

    fs::write(tmp.path().join("7"), "more")?;
    assert_eq!(read(&root, &mut docs), ["7"]);
    assert_eq!(docs[7].text, "more");
    fs::write(tmp.path().join("7"), "late")?;
    assert_eq!(
        read(&root, &mut docs),
        ["7"],
        "a write right behind the last"
    );
    assert_eq!(docs[7].text, "late");
    settle(&root, &mut docs);

    // Another program can put a new file in the place of the old one. The text is the same one.
    let stamp = docs[3].text.stamp();
    fs::write(tmp.path().join("new"), "text")?;
    fs::rename(tmp.path().join("new"), tmp.path().join("3"))?;
    assert_eq!(read(&root, &mut docs), ["3"]);
    assert_eq!(docs[3].text.stamp(), stamp);
    assert!(!docs[3].changed_on_disk(&root));
    settle(&root, &mut docs);

    // One that goes stays as it was, and one that can be read as text again is an ordinary one.
    fs::remove_file(tmp.path().join("5"))?;
    fs::write(tmp.path().join("binary"), "words")?;
    assert_eq!(read(&root, &mut docs), ["5", "binary"]);
    assert_eq!((&*docs[5].text, docs[5].stale), (&"text".to_owned(), false));
    assert!(docs[20].text == "words" && !docs[20].read_only);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_file_of_the_same_size_and_time_is_still_seen_to_change() -> io::Result<()> {
    let (tmp, root) = folder()?;
    let path = tmp.path().join("file");
    fs::write(&path, "one")?;
    let mut docs = [Document::open(&root, "file".into())?];
    settle(&root, &mut docs);
    let modified = fs::metadata(&path)?.modified()?;
    fs::write(&path, "two")?;
    fs::File::options()
        .write(true)
        .open(&path)?
        .set_modified(modified)?;
    assert_eq!(read(&root, &mut docs).len(), 1);
    assert_eq!(docs[0].text, "two");
    Ok(())
}

#[test]
fn edits_stay_whatever_a_look_finds() -> io::Result<()> {
    let (tmp, root) = folder()?;
    let path = tmp.path().join("file");
    fs::write(&path, "base")?;
    let mut docs = [Document::open(&root, "file".into())?];
    settle(&root, &mut docs);
    docs[0].text.push_str(" mine");
    assert!(read(&root, &mut docs).is_empty());
    assert!(docs[0].dirty() && !docs[0].stale);
    let state = |docs: &[Document]| (docs[0].text.to_string(), docs[0].stale);
    for theirs in [Some("theirs"), None, Some("base again")] {
        match theirs {
            Some(text) => fs::write(&path, text)?,
            None => fs::remove_file(&path)?,
        }
        assert_eq!(read(&root, &mut docs).len(), 1);
        assert_eq!(state(&docs), ("base mine".into(), true), "{theirs:?}");
        assert!(docs[0].dirty());
    }
    // Without the edits it is again what is on disk.
    docs[0].discard();
    read(&root, &mut docs);
    assert_eq!(state(&docs), ("base again".into(), false));

    // The file has what it had when the edits began: there is nothing to decide any more.
    settle(&root, &mut docs);
    docs[0].text.push('!');
    fs::write(&path, "other")?;
    read(&root, &mut docs);
    assert!(docs[0].stale);
    fs::write(&path, "base again")?;
    read(&root, &mut docs);
    assert_eq!(state(&docs), ("base again!".into(), false));
    docs[0].save(&root)?;
    assert_eq!(fs::read_to_string(&path)?, "base again!");
    assert_eq!(read(&root, &mut docs).len(), 1, "it is another file now");
    Ok(())
}

#[test]
fn a_file_written_to_while_it_was_read_is_read_again() -> io::Result<()> {
    let (tmp, root) = folder()?;
    let path = tmp.path().join("file");
    fs::write(&path, "half")?;
    let torn = Document::read(&root, "file".into(), false, |file| {
        let half = Format::decode(&read_bytes(file)?)?;
        fs::write(&path, "half and the rest")?;
        Ok(half)
    })?;
    assert!(torn.seen.is_none());
    let mut docs = [torn];
    assert_eq!(read(&root, &mut docs).len(), 1);
    assert_eq!(docs[0].text, "half and the rest");
    Ok(())
}

#[test]
fn a_read_that_macos_refuses_does_not_tell_that_the_file_changed() -> io::Result<()> {
    use crate::refused_folder::{explain, stand_in};
    let (tmp, root) = folder()?;
    fs::write(tmp.path().join("file"), "text")?;
    let mut doc = Document::open(&root, "file".into())?;
    doc.text = "typed".into();
    stand_in::refuse(tmp.path());
    let refused = explain(tmp.path(), io::Error::other("no"));
    doc.take_in(Some(Err(refused)));
    assert!(!doc.stale && *doc.text == *"typed");
    // As the system says it itself. Elsewhere the number means something else.
    doc.take_in(Some(Err(io::Error::from_raw_os_error(1))));
    assert_eq!(doc.stale, !cfg!(target_os = "macos"));
    Ok(())
}
