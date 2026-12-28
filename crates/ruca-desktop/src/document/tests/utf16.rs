//! Byte fixtures use the on-disk representation independently of the codec.
use super::*;

fn utf16(text: &str, little: bool) -> Vec<u8> {
    std::iter::once(0xfeff)
        .chain(text.encode_utf16())
        .flat_map(|c| {
            if little {
                c.to_le_bytes()
            } else {
                c.to_be_bytes()
            }
        })
        .collect()
}

#[test]
fn byte_order_marks_are_metadata_and_survive_repeated_saves() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
    for little in [true, false] {
        let path = PathBuf::from("text");
        root.write(&path, utf16("첫🙂\r\n다음\r\n", little))?;
        let mut doc = Document::open(&root, path.clone())?;
        assert_eq!(doc.text, "첫🙂\n다음\n");
        assert!(!doc.changed_on_disk(&root) && !doc.dirty());
        doc.text.push_str("끝𝄞");
        doc.save_prepared(&root, tmp.path(), true, None, None)?;
        assert_eq!(root.read(&path)?, utf16("첫🙂\r\n다음\r\n끝𝄞\r\n", little));
        assert!(!doc.changed_on_disk(&root) && !doc.dirty());
        doc.text.push('!');
        doc.save_prepared(&root, tmp.path(), false, Some(false), None)?;
        assert_eq!(root.read(&path)?, utf16("첫🙂\n다음\n끝𝄞\n!", little));
        assert!(!doc.changed_on_disk(&root));
        doc.text.clear();
        doc.save(&root)?;
        assert_eq!(root.read(&path)?, utf16("", little));
        assert_eq!(Document::open(&root, path)?.text, "");
    }
    Ok(())
}

#[test]
fn utf8_bom_is_hidden_even_when_replacing_every_character() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
    for prefix in ["", "\u{feff}"] {
        root.write("text", format!("{prefix}한글\r\n"))?;
        let mut doc = Document::open(&root, "text".into())?;
        assert_eq!(doc.text, "한글\n");
        doc.text = "전체🙂\n".into();
        doc.save(&root)?;
        assert_eq!(root.read("text")?, format!("{prefix}전체🙂\r\n").as_bytes());
        assert!(!doc.changed_on_disk(&root));
    }
    Ok(())
}

#[test]
fn only_the_first_mark_is_metadata_and_mixed_endings_round_trip() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
    for little in [true, false] {
        let text = "\u{feff}한\r\n👋\n\r";
        root.write("text", utf16(text, little))?;
        let mut doc = Document::open(&root, "text".into())?;
        assert_eq!(doc.text, text);
        doc.text.push('!');
        doc.save(&root)?;
        assert_eq!(root.read("text")?, utf16(&format!("{text}!"), little));
    }
    Ok(())
}

#[test]
fn a_change_in_only_the_encoding_is_a_conflict_even_inside_the_save_lock() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
    let original = utf16("동일\r\n", true);
    let changed = utf16("동일\r\n", false);
    root.write("text", &original)?;
    let mut doc = Document::open(&root, "text".into())?;
    doc.text.push_str("편집");
    doc.check_save(&root, tmp.path())?;
    root.write("text", &changed)?;
    assert!(doc.changed_on_disk(&root));
    let disk = Document::open(&root, "text".into())?;
    assert!(!doc.same_disk(&disk));
    assert!(doc.save(&root).is_err());
    assert_eq!(root.read("text")?, changed);
    assert!(doc.stale);
    doc.adopt_disk(disk);
    assert!(!doc.changed_on_disk(&root));
    doc.save(&root)?;
    assert_eq!(root.read("text")?, utf16("동일\r\n편집", true));
    assert!(!doc.changed_on_disk(&root));
    Ok(())
}

#[test]
fn malformed_text_bomless_binary_and_utf32_never_become_writable() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
    let invalid: &[&[u8]] = &[
        b"\xff\xfeA",
        b"\xfe\xff\xd8\0",
        b"\xff\xfe\0\xdc",
        b"\xff\xfeA\0\0\0",
        b"\0\0\xfe\xff\0\0\0A",
        b"\xff\xfe\0\0A\0\0\0",
        b"\xef\xbb\xbf\xc0\x80",
        b"A\0B\0",
        b"head\0tail",
        b"\xe9",
    ];
    for &bytes in invalid {
        root.write("text", bytes)?;
        assert!(Document::open(&root, "text".into()).is_err(), "{bytes:?}");
        let mut preview = Document::open_anyway(&root, "text".into())?;
        assert!(preview.read_only);
        preview.text.push('!');
        assert!(preview.save(&root).is_err());
        assert_eq!(root.read("text")?, bytes);
    }
    Ok(())
}

#[test]
fn the_file_limit_counts_output_bytes_including_the_mark_and_surrogate_pairs() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
    root.write("text", utf16("ok", true))?;
    let mut doc = Document::open(&root, "text".into())?;
    doc.text = "A".repeat(MAX_BYTES / 2 - 2).into();
    doc.text.push('🙂');
    assert!(doc.save(&root).is_err());
    assert_eq!(root.read("text")?, utf16("ok", true));
    doc.text.remove(0);
    doc.save(&root)?;
    assert_eq!(root.metadata("text")?.len(), MAX_BYTES as u64);
    let reopened = Document::open(&root, "text".into())?;
    assert_eq!(reopened.text, doc.text);
    doc.text.push('\0');
    assert!(doc.save(&root).is_err());
    assert!(!doc.changed_on_disk(&root));
    Ok(())
}

#[test]
fn a_kept_draft_can_differ_only_in_encoding_and_discard_uses_the_reviewed_format() -> io::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let root = Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority())?;
    root.write("text", utf16("first\r\n", true))?;
    let mut doc = Document::open(&root, "text".into())?;
    doc.text = "변경\n".into();
    root.write("text", utf16("변경\r\n", false))?;
    doc.adopt_disk(Document::open(&root, "text".into())?);
    assert!(doc.dirty());
    doc.discard();
    assert!(!doc.dirty());
    doc.text.push('!');
    doc.save(&root)?;
    assert_eq!(root.read("text")?, utf16("변경\r\n!", false));
    Ok(())
}
