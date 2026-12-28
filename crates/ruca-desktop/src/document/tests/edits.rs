//! Whether a document has unsaved edits. To say "saved" when it is not loses what was typed.
use super::*;
use eframe::egui::TextBuffer;

/// Whether there are edits, how often the texts were compared for that, and that it is true.
#[track_caller]
fn dirty(doc: &Document) -> (bool, usize) {
    COMPARES.set(0);
    let dirty = doc.dirty();
    let truth = *doc.text != *doc.saved || doc.format != doc.disk_format;
    assert_eq!(dirty, truth, "{:?} over {:?}", doc.text, doc.saved);
    for _ in 0..10 {
        assert_eq!(doc.dirty(), truth);
    }
    (dirty, COMPARES.get())
}

fn open(text: &str) -> io::Result<(tempfile::TempDir, Dir, Document)> {
    let tmp = tempfile::tempdir()?;
    let root = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
    fs::write(tmp.path().join("file"), text)?;
    let doc = Document::open(&root, "file".into())?;
    Ok((tmp, root, doc))
}

#[test]
fn no_way_to_change_the_text_goes_unnoticed() -> io::Result<()> {
    let (_tmp, _root, mut doc) = open("one\ntwo\n")?;
    assert_eq!(dirty(&doc), (false, 0), "just opened");
    let ways: [fn(&mut Text); 9] = [
        |text| text.push('!'),
        |text| text.insert(0, '한'),
        |text| text.replace_range(0..3, "ONE"),
        |text| _ = text.insert_text("x", 2),
        |text| text.delete_char_range(1..2),
        |text| text.replace_with("one\n"),
        |text| TextBuffer::clear(text),
        |text| _ = TextBuffer::take(text),
        |text| *text = "three".into(),
    ];
    for (at, change) in ways.into_iter().enumerate() {
        change(&mut doc.text);
        assert_eq!(dirty(&doc), (true, 1), "way {at}");
        // Undo puts the text back that there was, letter by letter or as a whole.
        doc.text.replace_with("one\ntwo\n");
        assert_eq!(dirty(&doc), (false, 1), "way {at} undone");
        change(&mut doc.text);
        assert_eq!(dirty(&doc), (true, 1), "way {at} redone");
        doc.discard();
        assert_eq!(dirty(&doc), (false, 0), "way {at} discarded");
    }
    // A field asks for a text that it could change in every frame.
    let text: &mut dyn TextBuffer = &mut doc.text;
    assert_eq!((text.is_mutable(), text.as_str().len()), (true, 8));
    assert_eq!(dirty(&doc), (false, 0));
    Ok(())
}

#[test]
fn saves_and_what_happens_on_disk_leave_the_edits_right() -> io::Result<()> {
    let (tmp, root, mut doc) = open("one\n")?;
    let path = tmp.path().join("file");
    doc.text.push_str("two");
    assert!(doc.dirty());
    doc.save_prepared(&root, tmp.path(), true, None, None)?;
    assert_eq!(dirty(&doc), (false, 0), "saved");
    // Back to what the file had before it was saved is an edit now.
    doc.text.replace_with("one\ntwo");
    assert!(dirty(&doc).0);
    doc.text.push('\n');
    assert!(!dirty(&doc).0);

    // The line ends alone make an edit, and so does their way back.
    doc.prepare(false, Some(true));
    assert_eq!(dirty(&doc), (true, 0), "other line ends");
    doc.prepare(false, Some(false));
    assert_eq!(dirty(&doc), (false, 0));
    doc.prepare(false, Some(true));
    doc.save(&root)?;
    assert_eq!(fs::read_to_string(&path)?, "one\r\ntwo\r\n");
    assert_eq!(dirty(&doc), (false, 0));

    // A save that fails takes back what it prepared, and the edits stay edits.
    doc.text.push_str("three");
    fs::write(&path, "theirs")?;
    for formatted in [None, Some("formatted\n".to_owned())] {
        let saved = doc.save_prepared(&root, tmp.path(), true, Some(false), formatted);
        assert!(saved.is_err());
        assert_eq!(doc.text, "one\ntwo\nthree");
        assert!(dirty(&doc).0 && doc.stale);
    }
    // Kept over the other version, or the same by chance.
    doc.adopt_disk(Document::open(&root, "file".into())?);
    assert!(dirty(&doc).0);
    doc.text.replace_with("theirs");
    assert!(dirty(&doc).0, "the line ends are others");
    doc.prepare(false, Some(false));
    assert!(!dirty(&doc).0);

    // The same letters in another encoding are an edit once they are to be written so.
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend("theirs".encode_utf16().flat_map(u16::to_le_bytes));
    fs::write(&path, bytes)?;
    doc.text.push('!');
    doc.adopt_disk(Document::open(&root, "file".into())?);
    doc.text.pop();
    assert!(dirty(&doc).0, "UTF-8 over UTF-16");
    doc.discard();
    assert!(!dirty(&doc).0);
    Ok(())
}
