use super::*;
use std::time::{Duration, Instant};

fn paths(files: &[&str]) -> Vec<PathBuf> {
    files.iter().map(PathBuf::from).collect()
}

/// `text` after these moves, which left `files`, or None if none of its links had to change.
fn after(text: &str, files: &[&str], moves: &[(&str, &str)]) -> Option<String> {
    let moves = moves.iter().map(|(from, to)| (from.into(), to.into()));
    let moved = Moved::new(&paths(files), &moves.collect::<Vec<_>>())?;
    let anew = moved.rewrite(text, None).unwrap()?;
    let back = take_back(&anew.text, &anew.names).unwrap().unwrap();
    assert_eq!(back.text, text, "and back");
    Some(anew.text)
}

#[test]
fn a_link_follows_its_note_and_keeps_how_it_was_written() {
    let files = ["New.md", "docs/Deep.md", "start.md"];
    for (text, expected) in [
        ("[[Old]]", "[[New]]"),
        (
            "a [[old]] b [[Old|the old]] c",
            "a [[New]] b [[New|the old]] c",
        ),
        ("[[ Old | x ]]\r\n[[Old]]\n", "[[ New | x ]]\r\n[[New]]\n"),
        ("[[Old#A part|x]] [[Old #B]]", "[[New#A part|x]] [[New #B]]"),
        ("[[Old.md]] [[OLD.md#A]]", "[[New.md]] [[New.md#A]]"),
        ("# On [[Old]]\n\n- *[[Old]]*", "# On [[New]]\n\n- *[[New]]*"),
        (
            "| a |\n|-|\n| [[Old\\|x]] |\n",
            "| a |\n|-|\n| [[New\\|x]] |\n",
        ),
        ("[[O&#108;d]] R&D", "[[New]] R&D"),
        (
            "---\ntitle: \"[[Old]]\"\n---\n[[Old]]",
            "---\ntitle: \"[[Old]]\"\n---\n[[New]]",
        ),
        (
            "`[[Old]]` [[Old]]\n\n```\n[[Old]]\n```\n\n    [[Old]]\n\n<!-- [[Old]] -->\n",
            "`[[Old]]` [[New]]\n\n```\n[[Old]]\n```\n\n    [[Old]]\n\n<!-- [[Old]] -->\n",
        ),
    ] {
        let found = after(text, &files, &[("Old.md", "New.md")]);
        assert_eq!(found.as_deref(), Some(expected));
    }
    for text in [
        "",
        "Old",
        "[Old](Old.md) [[Older]] [[docs/Old]] [[Deep]] [[#Old]] \\[[Old]]",
        "[a [[Old]]](https://a.example)",
    ] {
        assert_eq!(after(text, &files, &[("Old.md", "New.md")]), None, "{text}");
    }
}

#[test]
fn a_folder_that_moves_takes_the_links_with_it() {
    let files = ["papers/Deep.md", "papers/in/Deeper.md", "start.md"];
    let text = "[[docs/Deep]] [[Deep]] [[docs/in/Deeper.md#A]] [[docs\\in\\Deeper]] [[docs/No]]";
    let found = after(text, &files, &[("docs", "papers")]);
    let expected =
        "[[papers/Deep]] [[Deep]] [[papers/in/Deeper.md#A]] [[papers/in/Deeper]] [[docs/No]]";
    assert_eq!(found.as_deref(), Some(expected));
    let files = ["docs/pictures/a.png.md"];
    assert!(Moved::new(&paths(&files), &[("src".into(), "lib".into())]).is_none());
}

#[test]
fn two_notes_of_one_name_are_told_apart() {
    // The note itself stayed, but its name alone means two now.
    let files = ["a/Note.md", "b/Note.md"];
    let found = after("[[Solo]] [[Note]]", &files, &[("a/Solo.md", "a/Note.md")]);
    assert_eq!(found.as_deref(), Some("[[a/Note]] [[b/Note]]"));
    // It meant neither before, so nobody can say which one was meant.
    let files = ["a/Other.md", "b/Note.md"];
    let moves = [("a/Note.md", "a/Other.md")];
    let found = after("[[Note]] [[a/Note|Note]]", &files, &moves);
    assert_eq!(found.as_deref(), Some("[[Note]] [[a/Other|Note]]"));
}

#[test]
fn a_file_that_becomes_a_note_was_none_before() {
    for was in ["a.txt", ".old/a.md", "in/node_modules/a.md"] {
        let found = after("[[a]] [[a.txt]]", &["a.md", "b/a.md"], &[(was, "a.md")]);
        assert_eq!(found.as_deref(), Some("[[b/a]] [[a.txt]]"), "{was}");
    }
    let found = after("[[.github/a]]", &["a.md"], &[(".github/a.md", "a.md")]);
    assert_eq!(found.as_deref(), Some("[[a]]"));
}

#[test]
fn several_moves_are_followed_to_their_end() {
    let moves = [("A.md", "T.md"), ("B.md", "A.md"), ("T.md", "B.md")];
    let found = after("[[A]] [[B|b]] [[C]]", &["A.md", "B.md", "C.md"], &moves);
    assert_eq!(found.as_deref(), Some("[[B]] [[A|b]] [[C]]"));
    let moves = [("A.md", "in/A.md"), ("in", "out"), ("out/A.md", "out/Z.md")];
    let found = after("[[A]] [[in/A]]", &["out/Z.md"], &moves);
    assert_eq!(found.as_deref(), Some("[[Z]] [[in/A]]"));
    let back = [("A.md", "B.md"), ("B.md", "A.md")];
    assert_eq!(after("[[A]]", &["A.md"], &back), None);
}

#[test]
fn letter_case_and_hangul_do_not_hide_a_link() {
    let composed = "회의록";
    let decomposed: String = composed.nfd().collect();
    let was = format!("{decomposed}.md");
    for text in [composed, &decomposed] {
        let found = after(&format!("[[{text}]]"), &["기록.md"], &[(&was, "기록.md")]);
        assert_eq!(found.as_deref(), Some("[[기록]]"));
        // The disk has it another way than it was typed, and a link is written as it is typed.
        let moves = [("Old.md", &*format!("{composed}.md"))];
        let found = after("[[Old]]", &[&was], &moves);
        assert_eq!(found.as_deref(), Some("[[회의록]]"));
    }
    let found = after("[[docs/A]]", &["Papers/A.md"], &[("docs", "papers")]);
    assert_eq!(found.as_deref(), Some("[[Papers/A]]"));
    // Another letter case leads to the same note.
    assert_eq!(
        after("[[plan]]", &["Plan.md"], &[("plan.md", "Plan.md")]),
        None
    );
}

#[test]
fn a_name_is_written_so_that_it_leads_there() {
    for (now, expected) in [
        ("a_b *c*.md", "[[a\\_b \\*c\\*#A|x]]"),
        ("`x`.md", "[[\\`x\\`#A|x]]"),
        ("R&amp;D.md", "[[R\\&amp;D#A|x]]"),
        ("<b>.md", "[[\\<b>#A|x]]"),
        ("C#.md", "[[C#.md#A|x]]"),
    ] {
        let found = after("[[Old#A|x]]", &[now], &[("Old.md", now)]);
        assert_eq!(found.as_deref(), Some(expected));
        let found = after(expected, &["Old.md"], &[(now, "Old.md")]).unwrap();
        assert!(
            ["[[Old#A|x]]", "[[Old.md#A|x]]"].contains(&&*found),
            "{found}"
        );
    }
    let found = after("[[Old]] and [[Old]]", &["a*b.md"], &[("Old.md", "a*b.md")]);
    assert_eq!(found.as_deref(), Some("[[a\\*b]] and [[a\\*b]]"));
    // No link can have such a name, so the old ones stay for the user to change.
    assert_eq!(
        after("[[Old]]", &["a [b].md"], &[("Old.md", "a [b].md")]),
        None
    );
}

#[test]
fn nothing_is_changed_if_another_link_would_come_out() {
    let now = |now: &str| write_anew("[[A]] b", |_, _| Some((1, now.to_owned())));
    assert_eq!(now("x]] [[y"), Err(ODD));
    assert_eq!(now("x\ny"), Err(ODD));
    assert_eq!(now("x").unwrap().unwrap().text, "[[x]] b");
}

#[test]
fn taking_back_leaves_what_was_changed_since() {
    let moved = Moved::new(&paths(&["New.md"]), &[("Old.md".into(), "New.md".into())]).unwrap();
    let text = "[[old]] [[Old.md#A]] [[Old|x]]";
    let anew = moved.rewrite(text, None).unwrap().unwrap();
    assert_eq!(anew.text, "[[New]] [[New.md#A]] [[New|x]]");
    let since = "Written since. [[Else#A]] [[New.md|x]] [[New]]";
    let back = take_back(since, &anew.names).unwrap().unwrap();
    assert_eq!(back.text, "Written since. [[Else#A]] [[Old.md|x]] [[old]]");
    assert_eq!(take_back("[[Newer]]", &anew.names), Ok(None));

    // The way back of the note itself finds the names again as they were.
    let flip = |name: &Renamed| Renamed {
        was: name.now.clone(),
        now: name.was.clone(),
    };
    let home = Moved::new(&paths(&["Old.md"]), &[("New.md".into(), "Old.md".into())]).unwrap();
    let again = home.rewrite(&anew.text, Some(anew.names.clone()));
    let again = again.unwrap().unwrap();
    let other = [&anew.text, " [[New#since]]"].concat();
    let other = home
        .rewrite(&other, Some(anew.names.clone()))
        .unwrap()
        .unwrap();
    assert_eq!(
        other.text,
        [text, " [[New#since]]"].concat(),
        "only the known ones"
    );
    assert_eq!(again.text, text);
    assert_eq!(again.names, anew.names.iter().map(flip).collect::<Vec<_>>());
}

#[test]
fn a_large_workspace_is_looked_through_soon() {
    let files: Vec<_> = (0..20_000)
        .map(|n| format!("docs/{}/Note {n}.md", n % 100))
        .collect();
    let files: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
    let began = Instant::now();
    // Many files can be dragged at once, and not all of them are notes.
    let several = (0..2_000).map(|n| {
        let kind = if n % 2 == 0 { "md" } else { "png" };
        let name = format!("Note {n}.{kind}");
        (
            name.clone().into(),
            format!("docs/{}/{name}", n % 100).into(),
        )
    });
    let mut moves: Vec<_> = several.collect();
    moves.push(("old".into(), "docs".into()));
    let moved = Moved::new(&files, &moves).unwrap();
    let text = "A line of text. [[old/7/Note 107]] `[[Note 1]]`\n".repeat(2_000);
    let anew = moved.rewrite(&text, None).unwrap().unwrap();
    assert_eq!(anew.names.len(), 2_000);
    let took = began.elapsed();
    assert!(took < Duration::from_secs(30), "{took:?}");
}
