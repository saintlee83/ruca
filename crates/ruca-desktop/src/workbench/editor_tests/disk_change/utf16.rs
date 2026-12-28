use super::*;

fn encoded(text: &str, little: bool) -> Vec<u8> {
    format!("\u{feff}{text}")
        .encode_utf16()
        .flat_map(|word| {
            if little {
                word.to_le_bytes()
            } else {
                word.to_be_bytes()
            }
        })
        .collect()
}

fn open(root: &Path, bytes: &[u8]) -> io::Result<(Window, PathBuf)> {
    let mut h = split(root, [("a.txt", "one"), ("b.txt", "two")], false)?;
    let workspace = h.state().workspace.clone().unwrap();
    let file = workspace.join("wide.txt");
    fs::write(&file, bytes)?;
    h.state_mut().next = Some(Navigation::FileInGroup {
        workspace,
        path: "wide.txt".into(),
        second: false,
    });
    h.run_steps(5);
    Ok((h, file))
}

fn active(h: &Window) -> &crate::document::Document {
    let e = h.state().explorer.as_ref().unwrap();
    &e.documents[e.active]
}

#[test]
fn compare_rechecks_encoding_and_undo_recovers_the_draft_in_its_original_format() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let (mut h, file) = open(temp.path(), &encoded("원본🦀\r\n", true))?;
    assert_eq!(active(&h).text, "원본🦀\n");
    command(&mut h, Key::A);
    type_text(&mut h, "초안🙂\n끝");
    h.key_press(Key::ArrowLeft);
    h.run_steps(2);
    fs::write(&file, encoded("변경🎉\n", false))?;
    refresh(&mut h)?;
    compare(&mut h);
    let disk = h.get_by_label("UTF-16BE · LF").rect();
    let draft = h.get_by_label("UTF-16LE · CRLF").rect();
    assert!(disk.right() < draft.left());
    // Same inode, text and endings. The BOM and byte order alone changed.
    fs::write(&file, "\u{feff}변경🎉\n")?;
    choose(&mut h, "Reload from Disk");
    wait(&mut h, "UTF-8 BOM · LF");
    h.get_by_label_contains("The file changed again.");
    assert_eq!(active(&h).text, "초안🙂\n끝");
    choose(&mut h, "Reload from Disk");
    assert_eq!(active(&h).text, "변경🎉\n");
    assert_eq!(active(&h).format_label(), "UTF-8 BOM · LF");
    refresh(&mut h)?;
    h.get_by_label("Undo").click();
    h.run_steps(4);
    assert!(active(&h).stale);
    assert!(source(&h, "wide.txt").has_focus());
    type_text(&mut h, "한");
    assert_eq!(active(&h).text, "초안🙂\n한끝");
    compare(&mut h);
    choose(&mut h, "Keep My Edits");
    assert_eq!(fs::read(&file)?, "\u{feff}변경🎉\n".as_bytes());
    command(&mut h, Key::S);
    assert_eq!(fs::read(&file)?, encoded("초안🙂\r\n한끝", true));
    assert!(!active(&h).dirty());
    Ok(())
}

#[test]
fn autosave_and_clean_refresh_use_the_current_endianness_even_when_text_did_not_change()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, file) = open(temp.path(), &encoded("기본", false))?;
    command(&mut h, Key::A);
    type_text(&mut h, "한글𐐷\n");
    due(&mut h);
    assert_eq!(fs::read(&file)?, encoded("한글𐐷\n", false));
    fs::write(&file, encoded("한글𐐷\n", true))?;
    refresh(&mut h)?;
    assert_eq!(active(&h).format_label(), "UTF-16LE · LF");
    command(&mut h, Key::A);
    type_text(&mut h, "다음🙂");
    due(&mut h);
    assert_eq!(fs::read(&file)?, encoded("다음🙂", true));
    Ok(())
}

#[test]
fn invalid_utf16_offers_read_only_recovery_and_retry_decodes_the_fixed_file() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, file) = open(temp.path(), b"\xff\xfeA")?;
    h.get_by_label("This file is not valid UTF-16 text.");
    h.get_by_label("Open anyway");
    fs::write(&file, encoded("복구", false))?;
    h.get_by_label("Retry").click();
    h.run_steps(4);
    assert_eq!(active(&h).text, "복구");
    assert!(source(&h, "wide.txt").has_focus());
    assert!(!active(&h).read_only);
    Ok(())
}

#[test]
fn a_malformed_replacement_after_keep_blocks_autosave_and_overwrite() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, file) = open(temp.path(), &encoded("original", true))?;
    command(&mut h, Key::A);
    type_text(&mut h, "내 글🙂");
    fs::write(&file, encoded("reviewed", false))?;
    refresh(&mut h)?;
    h.get_by_label("Keep My Edits").click();
    h.run_steps(4);
    let malformed = b"\xfe\xff\xd8\0";
    fs::write(&file, malformed)?;
    due(&mut h);
    assert!(active(&h).stale);
    h.get_by_label("Overwrite").click();
    h.run_steps(4);
    assert_eq!(active(&h).text, "내 글🙂");
    assert_eq!(fs::read(&file)?, malformed);
    assert!(active(&h).stale && active(&h).dirty());
    Ok(())
}

#[test]
fn a_file_opened_anyway_takes_no_edits_and_still_follows_the_disk() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, file) = open(temp.path(), b"head\0head")?;
    h.state_mut().open_failed = None;
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.open_in_slot("wide.txt".into(), None, true)?;
    let workspace = h.state().workspace.clone().unwrap();
    h.state_mut()
        .benches
        .get_mut(&workspace)
        .unwrap()
        .reveal(Tab::File("wide.txt".into()));
    h.run_steps(4);
    h.get_by_label("Read-only");
    let before = active(&h).text.clone();
    click_source(&mut h, "wide.txt");
    type_text(&mut h, "typed");
    assert_eq!(active(&h).text, before);
    command(&mut h, Key::F);
    type_text(&mut h, "head");
    h.get_by_label("Replace all").click();
    h.run_steps(3);
    assert_eq!(active(&h).text, before);

    fs::write(&file, b"tail\0")?;
    refresh(&mut h)?;
    assert!(active(&h).read_only && active(&h).text.starts_with("tail"));
    fs::write(&file, b"next\0")?;
    h.state_mut().explorer.as_mut().unwrap().reload()?;
    assert!(active(&h).text.starts_with("next"));
    // One that nobody wrote is not decoded again for a change elsewhere.
    let until = Instant::now() + Duration::from_secs(90);
    loop {
        refresh(&mut h)?;
        let explorer = h.state().explorer.as_ref().unwrap();
        if active(&h).look().run(&explorer.root).is_none() {
            break;
        }
        assert!(Instant::now() < until, "it is read again and again");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Once the editor can read it, it is a document like any other.
    click_source(&mut h, "wide.txt");
    h.run_steps(4);
    fs::write(&file, "plain")?;
    refresh(&mut h)?;
    assert!(!active(&h).read_only);
    // Undo does not bring back what was shown for the bytes that could not be read.
    h.run_steps(90);
    command(&mut h, Key::Z);
    assert_eq!(active(&h).text, "plain");
    assert!(source(&h, "wide.txt").has_focus());
    // Asked for once more, the choice makes no readable file read-only.
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.documents.pop();
    explorer.open_in_slot("wide.txt".into(), None, true)?;
    assert!(!active(&h).read_only);
    Ok(())
}
