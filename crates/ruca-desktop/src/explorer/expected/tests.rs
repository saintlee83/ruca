use super::*;
use std::fs;

fn settle(e: &mut Explorer) {
    let ctx = eframe::egui::Context::default();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    e.poll_expected(&ctx);
    while e.expected.reading.is_some() {
        assert!(std::time::Instant::now() < until);
        std::thread::yield_now();
        e.poll_expected(&ctx);
    }
}

/// By name: which of them was read first is up to the worker.
fn open(e: &Explorer) -> Vec<(&str, &str)> {
    let docs = e.documents.iter();
    let docs = docs.map(|d| (d.path.to_str().unwrap(), d.text.as_str()));
    let mut docs: Vec<_> = docs.collect();
    docs.sort_unstable();
    docs
}

#[test]
fn files_open_beside_the_frames_and_what_was_done_to_them_meanwhile_holds() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    for name in ["a", "b", "c", "d"] {
        fs::write(temp.path().join(name), name)?;
    }
    let mut e = Explorer::open(temp.path())?;
    for name in ["a", "b", "c", "d", "gone"] {
        e.expect(name.into());
        e.expect(name.into());
    }
    e.poll_expected(&Default::default());
    assert!(e.documents.is_empty());
    // Renamed, closed and opened before the answer is taken in.
    e.rename("a".as_ref(), "a2")?;
    assert!(e.close_saved("b".as_ref()));
    e.preview("c".into())?;
    settle(&mut e);
    assert_eq!(open(&e), [("a2", "a"), ("c", "c"), ("d", "d")]);
    let front = e.documents[e.active].path.as_path();
    assert_eq!(front, "c", "What the user opened stays in front.");
    let gone = Path::new("gone");
    assert!(e.expects(gone) && e.why_not_open(gone).is_some());
    // Nobody else gets its name, and it does not get in the way of a new visit.
    assert!(e.rename("d".as_ref(), "gone").is_err());
    settle(&mut e);
    assert!(e.expects(gone));
    fs::write(temp.path().join("gone"), "back")?;
    e.refresh();
    settle(&mut e);
    assert_eq!(open(&e)[3], ("gone", "back"));
    Ok(())
}

#[test]
fn a_file_changed_after_it_was_read_opens_as_it_is_now() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("file");
    fs::write(&file, "old")?;
    let mut e = Explorer::open(temp.path())?;
    e.expect("file".into());
    e.expected.files[0].due = false;
    let read = Document::open_as(&e.root, "file".into(), false);
    fs::write(&file, "newer")?;
    e.refresh();
    e.arrived(vec![("file".into(), Some(read))]);
    e.settle()?;
    assert_eq!(open(&e), [("file", "newer")]);
    Ok(())
}

#[test]
fn a_file_that_waits_counts_as_open() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    fs::write(temp.path().join("new"), "")?;
    let mut e = Explorer::open(temp.path())?;
    for i in 0..MAX_DOCUMENTS {
        e.expect(format!("gone {i}").into());
    }
    settle(&mut e);
    assert!(e.preview("new".into()).is_err());
    assert!(e.close_saved("gone 0".as_ref()));
    e.preview("new".into())
}

#[cfg(unix)]
#[test]
fn a_file_waited_for_in_vain_is_not_waited_for_again() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    fs::write(temp.path().join("slow-again"), "late")?;
    let mut e = Explorer::open(temp.path())?;
    e.expect("slow-again".into());
    let held = crate::document::held::Held::new("slow-again");
    crate::reach::tests::quickly(|| e.preview("slow-again".into()))?;
    assert!(e.expected.files[0].slow);
    drop(held);
    settle(&mut e);
    assert_eq!(open(&e), [("slow-again", "late")]);
    Ok(())
}

#[test]
fn kept_text_that_waits_counts_as_unsaved_edits() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    fs::create_dir(temp.path().join("dir"))?;
    fs::write(temp.path().join("dir/file"), "text")?;
    let mut e = Explorer::open(temp.path())?;
    let path = Path::new("dir/file");
    e.preview(path.into())?;
    e.documents[0].text = "typed".into();
    let kept = e.documents[0].keep(temp.path(), "one".into(), vec![]);
    let kept = Arc::new(kept.unwrap());
    // Read beside the frames, opened by the user, or closed by the user before it was there.
    for way in 0..3 {
        e.documents.clear();
        e.expect_kept(path.into(), kept.clone());
        e.expect(path.into());
        assert!(e.removable(Path::new("dir")).is_err());
        match way {
            0 => settle(&mut e),
            1 => e.preview(path.into())?,
            _ => assert!(!e.close_saved(path)),
        }
        assert_eq!(open(&e), [("dir/file", "typed")]);
        assert!(e.documents[0].dirty() && !e.documents[0].stale);
        assert!(!e.expects(path));
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn kept_text_waits_for_a_disk_that_does_not_answer() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    fs::write(temp.path().join("slow-kept"), "text")?;
    let mut e = Explorer::open(temp.path())?;
    let path = Path::new("slow-kept");
    e.preview(path.into())?;
    e.documents[0].text = "typed".into();
    let kept = e.documents[0].keep(temp.path(), "one".into(), vec![]);
    e.documents.clear();
    e.expect_kept(path.into(), Arc::new(kept.unwrap()));
    let held = crate::document::held::Held::new("slow-kept");
    // Its tab comes in view, then the user opens it from the tree.
    crate::reach::tests::quickly(|| {
        e.open_expected(path);
        e.preview(path.into())
    })?;
    assert!(e.documents.is_empty() && e.why_not_open(path).is_none());
    assert!(e.waits_unsaved(path) && e.kept_of(path).is_some());
    drop(held);
    settle(&mut e);
    assert_eq!(open(&e), [("slow-kept", "typed")]);
    assert!(e.documents[0].dirty() && !e.documents[0].stale);
    Ok(())
}
