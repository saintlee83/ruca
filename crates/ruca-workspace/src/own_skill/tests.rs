use super::*;
use std::fs;

/// The folder for Codex in a home folder that has nothing yet.
fn place(home: &Path) -> Place {
    Place {
        base: home.to_owned(),
        folder: ".codex/skills",
        confined: false,
    }
}

/// What the skills folder has under any name.
fn names(place: &Place) -> io::Result<Vec<String>> {
    let entries = fs::read_dir(place.path())?;
    let names = entries.map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()));
    names.collect()
}

#[test]
fn it_is_written_once_and_taken_away_whole() -> io::Result<()> {
    let home = tempfile::tempdir()?;
    let place = place(home.path());
    let seen = look(&place)?;
    assert_eq!(seen.held, Held::Missing);
    // Looking makes nothing.
    assert_eq!(fs::read_dir(home.path())?.count(), 0);
    write(&place, &seen)?;
    let there = look(&place)?;
    assert_eq!(there.held, Held::Current);
    assert!(fs::read_to_string(there.folder.join(DOC))?.starts_with(&text()));
    assert_eq!(names(&place)?, [NAME]);
    // What was seen before is over.
    assert!(write(&place, &seen).is_err() && remove(&place, &seen).is_err());
    assert_eq!(look(&place)?, there);
    assert!(remove(&place, &there)?);
    assert_eq!(names(&place)?, [""; 0]);
    Ok(())
}

#[test]
fn one_of_another_version_is_renewed_and_a_changed_one_is_known() -> io::Result<()> {
    let home = tempfile::tempdir()?;
    let place = place(home.path());
    let folder = place.path().join(NAME);
    let doc = folder.join(DOC);
    fs::create_dir_all(&folder)?;
    fs::write(folder.join("mine.md"), "mine")?;
    let old = marked("---\nname: ruca-cli\n---\nEarlier\n");
    for (text, held) in [
        (old.clone(), Held::Older),
        (old.replace('\n', "\r\n"), Held::Older),
        (marked(&text()).replace('\n', "\r\n"), Held::Current),
        (old.replace("Earlier", "My words"), Held::Changed),
        // An editor's byte order mark, or an end without a line break.
        (format!("\u{feff}{old}"), Held::Changed),
        (old.trim_end().to_owned(), Held::Changed),
        (format!("{old}\nMy words\n"), Held::Changed),
        ("---\nname: ruca-cli\n---\n".to_owned(), Held::Foreign),
        (String::new(), Held::Foreign),
    ] {
        fs::write(&doc, &text)?;
        let seen = look(&place)?;
        assert_eq!(seen.held, held, "{text}");
        // Written to after it was shown: nothing is lost.
        fs::write(&doc, format!("{text}now"))?;
        assert!(write(&place, &seen).is_err() && remove(&place, &seen).is_err());
        assert_eq!(fs::read_to_string(&doc)?, format!("{text}now"));
        fs::write(&doc, &text)?;
        if held == Held::Foreign {
            assert!(remove(&place, &seen).is_err());
        }
        write(&place, &seen)?;
        assert_eq!(look(&place)?.held, Held::Current);
        assert_eq!(names(&place)?, [NAME]);
    }
    // Only Ruca's own file goes.
    assert!(!remove(&place, &look(&place)?)?);
    assert!(!doc.exists());
    assert_eq!(fs::read_to_string(folder.join("mine.md"))?, "mine");
    let seen = look(&place)?;
    assert!(seen.held == Held::Foreign && !seen.has_doc());
    fs::write(folder.join(DOC), [0xff, 0xfe])?;
    let seen = look(&place)?;
    assert!(seen.held == Held::Foreign && seen.has_doc());
    Ok(())
}

#[test]
fn an_empty_folder_is_filled_and_odd_things_are_left() -> io::Result<()> {
    let home = tempfile::tempdir()?;
    let place = place(home.path());
    let folder = place.path().join(NAME);
    fs::create_dir_all(&folder)?;
    fs::write(folder.join(".DS_Store"), "")?;
    let seen = look(&place)?;
    assert_eq!(seen.held, Held::Missing);
    write(&place, &seen)?;
    assert_eq!(look(&place)?.held, Held::Current);
    fs::remove_file(folder.join(DOC))?;
    fs::create_dir(folder.join(DOC))?;
    assert!(look(&place).is_err());
    fs::remove_dir_all(&folder)?;
    fs::write(&folder, "a file")?;
    assert!(look(&place).is_err());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_link_is_neither_followed_nor_replaced() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let home = tempfile::tempdir()?;
    let place = place(home.path());
    let folder = place.path().join(NAME);
    let elsewhere = home.path().join("elsewhere");
    fs::create_dir_all(&elsewhere)?;
    let theirs = marked("theirs");
    fs::write(elsewhere.join(DOC), &theirs)?;
    fs::create_dir_all(place.path())?;
    let left = |seen: &Found| -> io::Result<()> {
        assert_eq!(seen.held, Held::Link);
        assert!(write(&place, seen).is_err() && remove(&place, seen).is_err());
        assert_eq!(fs::read_to_string(elsewhere.join(DOC))?, theirs);
        assert_eq!(fs::read_dir(&elsewhere)?.count(), 1);
        Ok(())
    };
    symlink(&elsewhere, &folder)?;
    left(&look(&place)?)?;
    fs::remove_file(&folder)?;
    fs::create_dir(&folder)?;
    symlink(elsewhere.join(DOC), folder.join(DOC))?;
    left(&look(&place)?)?;
    // The folder became a link after it was shown.
    fs::remove_dir_all(&folder)?;
    let seen = look(&place)?;
    symlink(&elsewhere, &folder)?;
    assert!(write(&place, &seen).is_err());
    left(&look(&place)?)?;
    // A repository cannot lead it out of itself.
    let work = Place {
        base: home.path().join("work"),
        confined: true,
        ..place.clone()
    };
    fs::create_dir_all(work.base.join(".codex"))?;
    symlink(&elsewhere, work.path())?;
    assert!(look(&work).is_err());
    assert_eq!(fs::read_dir(&elsewhere)?.count(), 1);
    Ok(())
}
