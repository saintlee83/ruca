//! A save that the window did not wait for: it lands later, or never if its edits were given up.
use super::super::held::Held;
use super::*;
use crate::reach::tests::quickly;
use std::{
    fs, thread,
    time::{Duration, Instant},
};

/// A file with edits whose save began and does not end yet.
fn saving(folder: &Path, name: &'static str) -> io::Result<(Dir, Document, Held)> {
    fs::write(folder.join(name), "one\n")?;
    let root = Dir::open_ambient_dir(folder, cap_std::ambient_authority())?;
    let mut doc = Document::open(&root, name.into())?;
    doc.text = "two".into();
    let held = Held::new(name);
    let error = doc
        .save_prepared(&root, folder, true, Some(true), None)
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::TimedOut);
    // What was prepared for the disk is not what the user typed.
    assert_eq!(doc.text, "two");
    assert!(doc.dirty() && !doc.stale && !doc.landed());
    assert_eq!(fs::read_to_string(folder.join(name))?, "one\n");
    Ok((root, doc, held))
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let limit = Instant::now() + Duration::from_secs(90);
    while !done() {
        assert!(Instant::now() < limit, "{what}");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_save_that_was_not_waited_for_lands_once_the_disk_is_back() -> io::Result<()> {
    let folder = tempfile::tempdir()?;
    let (path, name) = (folder.path(), "lands-late");
    quickly(|| {
        let (root, mut doc, held) = saving(path, name)?;
        // Another one does not begin beside it.
        let again = doc.save_prepared(&root, path, true, Some(true), None);
        assert_eq!(again.unwrap_err().kind(), ErrorKind::TimedOut);
        drop(held);
        until("it lands", || doc.landed());
        assert_eq!(fs::read(path.join(name))?, b"two\r\n");
        assert_eq!(doc.text, "two\n");
        assert!(!doc.dirty() && !doc.changed_on_disk(&root));

        // What came in between is still to be saved, and is.
        let (root, mut doc, held) = saving(path, name)?;
        doc.text = "two and three".into();
        assert!(doc.save_prepared(&root, path, true, None, None).is_err());
        drop(held);
        until("it lands", || doc.landed());
        assert_eq!(fs::read(path.join(name))?, b"two\r\n");
        assert_eq!(doc.text, "two and three");
        assert!(doc.dirty() && !doc.changed_on_disk(&root));
        doc.save_prepared(&root, path, false, Some(false), None)?;
        assert_eq!(fs::read(path.join(name))?, b"two and three");
        Ok(())
    })
}

#[test]
fn edits_given_up_while_their_save_waits_are_not_written_any_more() -> io::Result<()> {
    let folder = tempfile::tempdir()?;
    let (path, name) = (folder.path(), "given-up");
    quickly(|| {
        let (root, mut doc, held) = saving(path, name)?;
        doc.discard();
        assert_eq!(doc.text, "one\n");
        assert!(!doc.dirty());
        drop(held);
        until("the worker ends", || Arc::strong_count(&doc.identity) == 1);
        assert_eq!(fs::read_to_string(path.join(name))?, "one\n");
        assert!(!doc.changed_on_disk(&root));

        // The same when the tab is closed.
        let (_, doc, held) = saving(path, name)?;
        let identity = doc.identity.clone();
        drop(doc);
        drop(held);
        until("the worker ends", || Arc::strong_count(&identity) == 1);
        assert_eq!(fs::read_to_string(path.join(name))?, "one\n");
        Ok(())
    })
}

#[test]
fn a_file_on_a_disk_that_is_gone_is_neither_changed_nor_deleted() -> io::Result<()> {
    let folder = tempfile::tempdir()?;
    fs::write(folder.path().join("file"), "one")?;
    let root = Dir::open_ambient_dir(folder.path(), cap_std::ambient_authority())?;
    let mut doc = Document::open(&root, "file".into())?;
    doc.text = "two".into();
    for gone in [
        ErrorKind::HostUnreachable,
        ErrorKind::StaleNetworkFileHandle,
    ] {
        doc.take_in(Some(Err(gone.into())));
        assert!(!doc.stale && doc.dirty());
    }
    doc.take_in(Some(Err(io::Error::from_raw_os_error(libc::EIO))));
    assert!(!doc.stale && doc.dirty());
    doc.take_in(Some(Err(ErrorKind::NotFound.into())));
    assert!(doc.stale && doc.dirty());
    Ok(())
}

#[test]
fn a_file_that_hangs_while_it_is_compared_takes_one_thread_however_often_it_is_saved()
-> io::Result<()> {
    let folder = tempfile::tempdir()?;
    fs::write(folder.path().join("hangs"), "one")?;
    let mut e = crate::explorer::Explorer::open(folder.path())?;
    e.preview("hangs".into())?;
    e.documents[0].text = "two".into();
    let held = (Held::new("hangs"), Held::new("hangs/compared"));
    quickly(|| {
        for _ in 0..2 {
            let refused = e.save_all(false, None, None, |_, _| {}).unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::TimedOut);
            // The next one waits for this one.
            assert!(!e.documents[0].landed());
        }
    });
    drop(held);
    until("it lands", || e.documents[0].landed());
    assert!(!e.documents[0].dirty());
    Ok(())
}
