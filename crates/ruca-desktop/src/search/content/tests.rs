use super::*;
use std::fs;

/// Everything a search finds, as (path, line, column, the match as it is shown), and its end.
fn find_within(
    root: &Path,
    query: &str,
    options: &Options,
    limit: Duration,
) -> (Vec<(String, usize, usize, String)>, End) {
    let mut found = vec![];
    let running = AtomicBool::new(false);
    let end = scan(root, query, options, limit, &running, |hits| {
        found.extend(hits.into_iter().map(|hit| {
            let shown = hit.text[hit.found.clone()].to_owned();
            let path = crate::slash_path(&hit.path).into_owned();
            (path, hit.line, hit.column, shown)
        }));
    });
    (found, end.unwrap())
}

fn find(root: &Path, query: &str) -> (Vec<(String, usize, usize, String)>, End) {
    find_within(root, query, &Options::default(), TIME_LIMIT)
}

fn utf16(text: &str, unit: fn(u16) -> [u8; 2]) -> Vec<u8> {
    text.encode_utf16().flat_map(unit).collect()
}

#[test]
fn every_match_of_a_line_counts_and_one_far_to_the_right_is_kept_with_its_surroundings()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let far = format!("{}한 needle 글{}", "가".repeat(3_000), "나".repeat(3_000));
    fs::write(
        root.path().join("a.txt"),
        format!("  Needle, needle\r\n{far}\r\n"),
    )?;
    let (found, end) = find(root.path(), "needle");
    assert_eq!(end, End::default());
    let places: Vec<_> = found.iter().map(|(_, line, at, _)| (*line, *at)).collect();
    assert_eq!(places, [(1, 2), (1, 10), (2, 3 * 3_001 + 1)]);
    assert_eq!(found[0].3, "Needle");

    let line = far.trim_end();
    let at = line.find("needle").unwrap();
    let hit = Hit::of(Path::new("a.txt"), 2, line, at..at + 6);
    assert!(hit.cut && hit.text.len() <= CONTEXT);
    assert!(hit.text.contains("한 needle 글"), "{}", hit.text);
    assert_eq!(&hit.text[hit.found.clone()], "needle");
    // A line that fits is kept without its indentation.
    let hit = Hit::of(Path::new("a.txt"), 1, "  Needle, needle ", 10..16);
    assert_eq!(
        (hit.text.as_str(), hit.found, hit.cut),
        ("Needle, needle", 8..14, false)
    );
    // Of a match longer than that the beginning is kept.
    let hit = Hit::of(Path::new("a.txt"), 2, line, 3..line.len());
    assert!(hit.text.len() <= CONTEXT && hit.found == (0..hit.text.len()));
    assert_eq!(hit.len, line.len() - 3);

    let regex = Options {
        regex: true,
        ..Default::default()
    };
    // The ends of the text are those of the line, as in a search line by line.
    fs::write(root.path().join("a.txt"), "x\nneedle\nx\n")?;
    for pattern in [r"\Aneedle", r"needle\z", "(?i-m)^needle$"] {
        let (found, _) = find_within(root.path(), pattern, &regex, TIME_LIMIT);
        assert_eq!(found.len(), 1, "{pattern}");
    }
    // Places without a letter count once in a line.
    fs::write(root.path().join("a.txt"), "one\n\nxx\n")?;
    let (found, _) = find_within(root.path(), "^$", &regex, TIME_LIMIT);
    assert_eq!(found, [("a.txt".into(), 2, 0, String::new())]);
    let (found, _) = find_within(root.path(), "x*", &regex, TIME_LIMIT);
    let found: Vec<_> = found.iter().map(|(_, line, ..)| *line).collect();
    assert_eq!(found, [1, 2, 3]);
    Ok(())
}

#[test]
fn large_files_and_other_encodings_are_searched_or_named() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let write = |name: &str, bytes: &[u8]| fs::write(root.path().join(name), bytes);
    let mut text = "filler line\n".repeat(450_000);
    text.truncate(MAX_FILE_BYTES as usize - 7);
    write("large.log", format!("{text}\nneedle").as_bytes())?;
    write("larger.log", format!("{text}\nneedle\n").as_bytes())?;
    let mut film = vec![7; MAX_FILE_BYTES as usize + 1];
    film[100] = 0;
    write("film.mp4", &film)?;
    write("picture.png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR needle")?;
    write("bom.txt", b"\xef\xbb\xbfneedle")?;
    // A log goes on after a zero byte that a crash has left in it.
    let crash = [&b"x".repeat(HEAD)[..], b"\0\nneedle\n"].concat();
    write("crash.log", &crash)?;
    let little = utf16("\u{feff}x\r\nneedle 가\r\n", u16::to_le_bytes);
    write("le.txt", &little)?;
    write("be.txt", &utf16("\u{feff}needle", u16::to_be_bytes))?;
    write("latin.txt", b"caf\xe9 needle\n")?;
    write("unmarked.txt", &utf16("a needle\n", u16::to_le_bytes))?;
    write("utf32.txt", b"\xff\xfe\0\0n\0\0\0")?;

    let anchored = Options {
        regex: true,
        ..Default::default()
    };
    let (found, end) = find_within(root.path(), "^needle|needle$", &anchored, TIME_LIMIT);
    let names: Vec<_> = found
        .iter()
        .map(|(path, line, ..)| (path.as_str(), *line))
        .collect();
    let lines = text.matches('\n').count() + 2;
    assert_eq!(
        names,
        [
            ("be.txt", 1),
            ("bom.txt", 1),
            ("crash.log", 2),
            ("large.log", lines),
            ("latin.txt", 1),
            ("le.txt", 2),
        ]
    );
    let left = |end: End| -> Vec<(String, Why)> {
        assert_eq!(end.left_out, end.left.len());
        let left = end.left.into_iter();
        left.map(|(path, why)| (path.display().to_string(), why))
            .collect()
    };
    let mut expected = vec![
        ("larger.log".to_owned(), Why::Large),
        ("unmarked.txt".to_owned(), Why::Encoding),
        ("utf32.txt".to_owned(), Why::Encoding),
    ];
    assert_eq!(left(end), expected);
    // What is no ASCII can be in a file whose encoding nothing names.
    let (found, end) = find(root.path(), "café");
    assert!(found.is_empty());
    expected.insert(1, ("latin.txt".to_owned(), Why::Encoding));
    assert_eq!(left(end), expected);
    // A file left out by its name is not missed.
    let only = Options {
        include: "*.txt".into(),
        exclude: "u*".into(),
        ..Default::default()
    };
    let (_, end) = find_within(root.path(), "needle", &only, TIME_LIMIT);
    assert_eq!(end, End::default());
    Ok(())
}

#[test]
fn a_text_is_found_however_it_is_composed() -> io::Result<()> {
    use unicode_normalization::UnicodeNormalization;
    let root = tempfile::tempdir()?;
    let write = |text: &str| fs::write(root.path().join("a"), text);
    let composed = "한글 Café.";
    let apart: String = composed.nfd().collect();
    write(&format!("{composed}\n{apart}\n한글 Cafe.\n"))?;
    for query in ["한글 CAFÉ.", &apart] {
        let (found, _) = find(root.path(), query);
        let shown: Vec<_> = found.iter().map(|(.., shown)| shown.as_str()).collect();
        assert_eq!(shown, [composed, &apart], "{query:?}");
    }
    // The sign for ångström composes to the letter, and is found as it is.
    write("\u{212b}")?;
    assert_eq!(find(root.path(), "\u{212b}").0.len(), 1);
    Ok(())
}

#[test]
fn the_longest_text_that_may_be_searched_for_is_no_pattern_too_large() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    for c in ["s", "é", "한"] {
        let long = c.repeat(super::super::MAX_TEXT_BYTES / c.len());
        fs::write(root.path().join("a"), &long)?;
        assert_eq!(find(root.path(), &long).0.len(), 1, "{c}");
    }
    Ok(())
}

#[test]
fn a_whole_word_can_begin_and_end_with_a_sign() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let word = Options {
        word: true,
        ..Default::default()
    };
    fs::write(root.path().join("a"), "recall() call()er call(); $call")?;
    for (query, at) in [("call()", 18), ("$call", 26)] {
        let (found, _) = find_within(root.path(), query, &word, TIME_LIMIT);
        let places: Vec<_> = found.iter().map(|(_, _, at, _)| *at).collect();
        assert_eq!(places, [at], "{query}");
    }
    Ok(())
}

#[test]
fn a_cut_off_search_names_its_limit_and_lists_the_first_matches_in_order() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    for file in 0..100 {
        let folder = root.path().join(format!("{:02}", file % 10));
        fs::create_dir_all(&folder)?;
        // The first in order takes longest, so that the others are done before it.
        let filler = if file == 0 {
            "filler\n".repeat(200_000)
        } else {
            String::new()
        };
        let text = format!("{filler}{}", "needle needle\n".repeat(10));
        fs::write(folder.join(format!("{file:03}.txt")), text)?;
    }
    let ordered = |found: &[(String, usize, usize, String)]| {
        assert!(found.windows(2).all(|two| two[0] < two[1]));
    };
    let (found, end) = find(root.path(), "needle");
    assert_eq!((found.len(), end), (MAX_HITS, End::default()));
    ordered(&found);

    fs::write(root.path().join("00/000.txt"), "needle\n".repeat(21))?;
    let (more, end) = find(root.path(), "needle");
    assert_eq!((more.len(), end.cut), (MAX_HITS, Some(Cut::Matches)));
    ordered(&more);
    assert_eq!(more[21..], found[20..MAX_HITS - 1]);

    // One file alone can hold more than are listed.
    fs::write(root.path().join("00/000.txt"), "needle ".repeat(9_000))?;
    let (more, end) = find(root.path(), "needle");
    assert_eq!((more.len(), end.cut), (MAX_HITS, Some(Cut::Matches)));
    assert!(more.iter().all(|(path, ..)| path == "00/000.txt"));

    let (found, end) = find_within(root.path(), "needle", &Options::default(), Duration::ZERO);
    assert_eq!((found.len(), end.cut), (0, Some(Cut::Time)));
    // Nothing was left to search: that is no cut.
    let empty = tempfile::tempdir()?;
    let (_, end) = find_within(empty.path(), "needle", &Options::default(), Duration::ZERO);
    assert_eq!(end, End::default());

    assert_eq!(
        super::super::MATCHES_CUT,
        format!("Only the first {MAX_HITS} matches are listed")
    );
    let limit = format!("after {} seconds", TIME_LIMIT.as_secs());
    assert!(super::super::TIME_CUT.contains(&limit));
    assert_eq!(
        super::super::LEFT_CUT,
        format!("Only {MAX_LEFT} of these files are listed")
    );
    let names = format!("first {} files", super::super::MAX_FILES);
    let cut = super::super::NAMES_CUT.replace(',', "");
    assert!(cut.contains(&names));
    let best = format!("best {} of", super::super::NAMES_LISTED);
    let cut = super::super::BEST_CUT.replace(',', "");
    assert!(cut.contains(&best));
    Ok(())
}

#[test]
fn a_search_nobody_wants_any_more_stops() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    fs::write(root.path().join("a"), "needle\n".repeat(100_000))?;
    fs::write(root.path().join("b"), "needle\n")?;
    // Whoever looks at this one names it as not searched.
    fs::write(root.path().join("c"), utf16("a needle\n", u16::to_le_bytes))?;
    let cancelled = AtomicBool::new(false);
    let options = Options::default();
    let mut found = 0;
    // The one that asked is gone after the first file.
    scan(
        root.path(),
        "needle",
        &options,
        TIME_LIMIT,
        &cancelled,
        |hits| {
            found += hits.len();
            cancelled.store(true, Ordering::Relaxed);
        },
    )?;
    assert_eq!(found, MAX_HITS);
    let end = scan(
        root.path(),
        "needle",
        &options,
        TIME_LIMIT,
        &cancelled,
        |_| panic!("cancelled"),
    )?;
    assert_eq!(end, End::default());
    let text = "needle\n".repeat(3);
    let pattern = options.pattern("needle").unwrap();
    assert!(search(&pattern, Path::new("a"), &text, &cancelled).is_empty());
    Ok(())
}

#[test]
fn lines_are_counted_across_the_blocks_of_a_long_file() {
    let mut text = String::new();
    let mut expected = vec![];
    for line in 1..=60_000 {
        if line % 9_973 == 0 {
            text.push_str("한글 needle\r\n");
            expected.push((line, 7));
        } else {
            text.push_str("filler filler\r\n");
        }
    }
    assert!(text.len() > 3 * BLOCK);
    let pattern = Options::default().pattern("needle").unwrap();
    let hits = search(&pattern, Path::new("a"), &text, &AtomicBool::new(false));
    let found: Vec<_> = hits.iter().map(|hit| (hit.line, hit.column)).collect();
    assert_eq!(found, expected);
}

#[cfg(unix)]
#[test]
fn links_and_special_files_are_left_alone_and_a_closed_folder_is_named() -> io::Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    fs::write(outside.path().join("secret"), "needle")?;
    let inside = root.path().join("work");
    fs::create_dir_all(inside.join("closed"))?;
    fs::write(inside.join("closed/a"), "needle")?;
    fs::write(inside.join("open"), "needle")?;
    symlink(outside.path(), inside.join("folder"))?;
    symlink(outside.path().join("secret"), inside.join("file"))?;
    // Nobody writes to it: whoever opens it like a file waits forever.
    let pipe = std::ffi::CString::new(inside.join("pipe").display().to_string()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    let _socket = std::os::unix::net::UnixListener::bind(inside.join("s"))?;

    let (found, end) = find(&inside, "needle");
    let names: Vec<_> = found.iter().map(|(path, ..)| path.as_str()).collect();
    assert_eq!(names, ["closed/a", "open"]);
    assert_eq!(end, End::default());

    // One that takes a file's place once the walk has seen it is not opened either.
    let folder = crate::explorer::open_root(&inside)?;
    for name in ["pipe", "file", "folder/secret"] {
        assert_eq!(
            text(&folder, &mut None, Path::new(name), &mut vec![]).err(),
            Some(Why::Unreadable),
            "{name}"
        );
    }
    assert!(matches!(
        text(&folder, &mut None, Path::new("gone"), &mut vec![]),
        Ok(None)
    ));

    let mode = |mode| fs::set_permissions(inside.join("closed"), fs::Permissions::from_mode(mode));
    mode(0o000)?;
    let root_user = fs::read_dir(inside.join("closed")).is_ok();
    let (found, end) = find(&inside, "needle");
    // Whoever leaves the folder out does not miss it.
    let without = |exclude: &str| {
        let exclude = exclude.to_owned();
        let options = Options {
            exclude,
            ..Default::default()
        };
        find_within(&inside, "needle", &options, TIME_LIMIT).1
    };
    let ends = ["closed", "closed/", "closed/**", "open"].map(without);
    mode(0o700)?;
    if !root_user {
        assert_eq!(found.len(), 1);
        assert_eq!(end.left, [("closed".into(), Why::Unreadable)]);
        assert_eq!(ends.map(|end| end.left_out), [0, 0, 0, 1]);
    }
    Ok(())
}

#[test]
fn a_match_is_found_again_in_a_text_that_changed() {
    let before = "fn 첫째() {\n    let 값 = needle(needle);\n}\n";
    let row = before.lines().nth(1).unwrap();
    let at = row.rfind("needle").unwrap();
    let hit = Hit::of(Path::new("a.rs"), 2, row, at..at + 6);
    let shown = |now: &str| {
        let range = hit.place(now);
        (range.start, now[range].to_owned())
    };
    let second = |now: &str| now.rfind("needle").unwrap();
    assert_eq!(shown(before), (second(before), "needle".into()));
    // Lines came in above it, and its own went further in.
    let moved = format!("{}{}", "// needle\n".repeat(900), before);
    let moved = moved.replace("    let", "\t\tlet");
    assert_eq!(shown(&moved), (second(&moved), "needle".into()));
    // Its line was changed: the word is still close by.
    let changed = before.replace("값 = needle(", "이름 = other(");
    assert_eq!(shown(&changed), (second(&changed), "needle".into()));
    // It is gone, and the same word far away is another match.
    let gone = format!("one\ntwo\nthree\n{}needle\n", "filler\n".repeat(2_000));
    assert_eq!(shown(&gone), (4, String::new()));
    assert_eq!(shown(""), (0, String::new()));
    assert_eq!(shown("one"), (0, String::new()));

    // The same text many times over: it is the one that was chosen.
    let zeros = "0".repeat(5_000);
    let hit = Hit::of(Path::new("a"), 1, &zeros, 3_001..3_003);
    assert_eq!(hit.place(&zeros), 3_001..3_003);
    // A match longer than what was kept of it is selected as a whole.
    let hit = Hit::of(Path::new("a"), 1, &zeros, 0..5_000);
    assert_eq!(hit.place(&zeros), 0..5_000);
    let shorter = "0".repeat(4_000);
    assert_eq!(hit.place(&shorter), 0..CONTEXT);
    // An empty line is a place.
    let hit = Hit::of(Path::new("a"), 2, "", 0..0);
    assert_eq!(hit.place("one\n\ntwo"), 4..4);
}
