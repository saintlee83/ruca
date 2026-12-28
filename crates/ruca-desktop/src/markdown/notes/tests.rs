use super::*;
use crate::markdown::{anchored, events, is_code, plain_events, search_text, sections};
use std::{fs, time::Instant};

/// Each link to a note in the text, and what is shown for it.
fn links(text: &str) -> Vec<(String, String)> {
    let mut found = vec![];
    let mut events = events(text).into_iter();
    while let Some((event, _)) = events.next() {
        if let Event::Start(Tag::Link { dest_url, .. }) = event
            && let Some(target) = target(&dest_url)
        {
            let Some((Event::Text(label), _)) = events.next() else {
                panic!("a link to a note has one text");
            };
            found.push((target.to_owned(), label.to_string()));
        }
    }
    found
}

fn index(files: &[&str]) -> Notes {
    Notes::new(files.iter().map(PathBuf::from).collect())
}

#[test]
fn double_brackets_are_a_link_only_in_the_text_of_the_document() {
    for (text, target, label) in [
        ("See [[Plan]].", "Plan", "Plan"),
        ("[[ my plan | the plan ]]", "my plan", "the plan"),
        ("[[docs/회의록#안건|a|b]]", "docs/회의록#안건", "a|b"),
        (
            "[[../../etc/passwd]]",
            "../../etc/passwd",
            "../../etc/passwd",
        ),
        ("[[[x]]]", "x", "x"),
        ("[[a [[x]]", "x", "x"),
        ("*[[a_b_c]]*", "a_b_c", "a_b_c"),
        ("# On [[x]]", "x", "x"),
        ("|a|\n|-|\n|[[x\\|y]]|", "x", "y"),
        ("<details>\n<summary>[[x]]</summary>\n</details>", "x", "x"),
        ("\\\\[[x]]", "x", "x"),
        ("a &amp; [[x &amp; y]]", "x & y", "x & y"),
    ] {
        let expected = [(target.to_owned(), label.to_owned())];
        assert_eq!(links(text), expected, "{text}");
    }
    for text in [
        "`[[x]]`",
        "    [[x]]",
        "```sh\nif [[ -f x ]]; then [[y]]\n```",
        "[see [[x]] there](https://a.example)",
        "[[x]](https://a.example)",
        "[[x]]\n\n[x]: https://a.example",
        "![a [[x]]](b.png)",
        "<code>[[x]]</code>",
        "\\[[x]]",
        "[\\[x]]",
        "[[x\\]]",
        "[[x\ny]]",
        "[[]]",
        "[[ | x]]",
        "[[x|]]",
        "[[^1]]\n\n[^1]: note",
        "[x]]",
    ] {
        assert_eq!(links(text), [], "{text}");
        assert_eq!(events(text), plain_events(text), "{text}");
    }
    let long = format!("[[{}]]", "x".repeat(MAX_TARGET + 1));
    assert_eq!(links(&long), []);
}

#[test]
fn the_text_around_a_link_keeps_its_place() {
    let text = "# A [[p|one]] b\n\nc \\* [[q]] d *e [[r]]*\nf &lt; [[s]] g\n";
    let mut shown = String::new();
    for (event, place) in events(text) {
        if let Event::Text(part) = event {
            shown.push_str(&part);
            assert!(text.get(place.clone()).is_some());
            if !part.contains('<') && !text[place.clone()].contains(['[', '\\']) {
                assert_eq!(*part, text[place]);
            }
        }
    }
    assert_eq!(shown, "A one bc * q d e rf < s g");
    // What stands for the link is what is searched, listed and linked to.
    assert_eq!(search_text(text, true), "A one b\nc * q d e r f < s g\n");
    assert!(search_text(text, false).starts_with("A [[p|one]] b\n"));
    assert_eq!(sections(text, &events(text), 1)[0].title, "A one b");
    assert_eq!(anchored(text, 1, "a-one-b"), Some((0, 1)));
}

#[test]
fn a_document_full_of_brackets_is_read_in_one_go() {
    let began = Instant::now();
    assert_eq!(links(&"[[a]] ".repeat(60_000)).len(), 60_000);
    assert_eq!(links(&"[[".repeat(200_000)), []);
    assert_eq!(links(&"[[a".repeat(100_000)), []);
    assert!(began.elapsed().as_secs() < 20, "{:?}", began.elapsed());
}

#[test]
fn a_name_leads_to_the_one_note_it_can_mean() {
    let decomposed: String = "docs/회의록.md".nfd().collect();
    let notes = index(&[
        "Plan.md",
        "docs/Plan.md",
        "docs/Setup Guide.markdown",
        "docs/deep/Only.mdx",
        &decomposed,
        "Same.md",
        "same.md",
        "C#.md",
        "C.md",
        "v1.2.md",
        "a[b].md",
    ]);
    let found = |target| {
        let found = notes.find(target);
        found.map(|(note, heading)| (note.shown.as_str(), heading))
    };
    for (target, path, heading) in [
        // The one in the root of the workspace has this whole path.
        ("Plan", "Plan.md", None),
        ("plan.MD", "Plan.md", None),
        ("docs/plan", "docs/Plan.md", None),
        ("./docs/Plan.md", "docs/Plan.md", None),
        ("docs\\Plan", "docs/Plan.md", None),
        // Another ending than the file has.
        ("docs/Plan.mdx", "docs/Plan.md", None),
        ("Plan.mdx#Goal", "Plan.md", Some("Goal")),
        ("docs/deep/only.markdown", "docs/deep/Only.mdx", None),
        ("setup guide", "docs/Setup Guide.markdown", None),
        ("Only # One two ", "docs/deep/Only.mdx", Some("One two")),
        ("Only#", "docs/deep/Only.mdx", None),
        ("Only#a#b", "docs/deep/Only.mdx", Some("a#b")),
        ("회의록#안건", "docs/회의록.md", Some("안건")),
        ("Same", "Same.md", None),
        ("same", "same.md", None),
        ("C#", "C#.md", None),
        ("C#.md", "C#.md", None),
        ("C#x", "C.md", Some("x")),
        ("v1.2", "v1.2.md", None),
    ] {
        assert_eq!(found(target), Ok((path, heading)), "{target}");
    }
    let path = &notes.find("회의록").unwrap().0.path;
    assert_eq!(path, Path::new(&decomposed), "as it is on the disk");
    for (target, why) in [
        ("SAME", SEVERAL),
        ("Nope", MISSING),
        ("../Plan", MISSING),
        ("docs/../Plan", MISSING),
        ("/Plan.md", MISSING),
        ("docs/Plan.txt", MISSING),
        ("https://a.example", MISSING),
        ("#Heading", MISSING),
        ("a[b]", MISSING),
        ("", MISSING),
    ] {
        assert_eq!(found(target), Err(why), "{target}");
    }
    let two = index(&["a/Note.md", "b/Note.md"]);
    assert_eq!(two.find("Note").err(), Some(SEVERAL));
    assert_eq!(two.find("b/Note").unwrap().0.path, Path::new("b/Note.md"));
    // The file that has the ending goes before another one.
    let kinds = index(&["a/Note.md", "a/Note.mdx"]);
    let path = |target| kinds.find(target).map(|(note, _)| note.shown.as_str());
    assert_eq!(path("a/Note.mdx"), Ok("a/Note.mdx"));
    assert_eq!(path("a/Note.markdown"), Err(SEVERAL));
}

#[test]
fn what_is_offered_leads_back_to_the_same_note() {
    let decomposed: String = "회의.md".nfd().collect();
    let notes = index(&[
        "b/Road.md",
        "a/longer/Road.md",
        "Roadmap.md",
        "Abroad.md",
        "road/Other.md",
        "Else.md",
        "Twin.md",
        "Twin.markdown",
        "C#.md",
        &decomposed,
    ]);
    let offered = |typed, limit| {
        let (rows, total) = notes.offer(typed, limit);
        let rows: Vec<_> = rows.into_iter().map(|at| notes.link(at)).collect();
        (rows, total)
    };
    let all = vec!["b/Road", "Roadmap", "a/longer/Road", "Abroad", "Other"];
    assert_eq!(offered("ROAD", 9), (all.clone(), 5));
    assert_eq!(offered(" road", 2), (all[..2].to_vec(), 5));
    assert_eq!(offered("longer/r", 9), (vec!["a/longer/Road"], 1));
    assert_eq!(offered("twin", 9), (vec!["Twin.md", "Twin.markdown"], 2));
    assert_eq!(offered("c", 9), (vec!["C#.md"], 1));
    assert_eq!(offered("nothing", 9), (vec![], 0));
    // It is written as it is typed, however the disk has it.
    assert_eq!(offered("회", 9), (vec!["회의"], 1));
    for at in 0..10 {
        let (note, heading) = notes.find(notes.link(at)).unwrap();
        assert_eq!((&note.path, heading), (&notes.get(at).path, None));
    }
}

#[test]
fn notes_that_git_ignores_are_found_but_no_link_and_no_hidden_folder() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("project");
    for folder in [
        ".git",
        ".github",
        ".cache",
        "node_modules/x",
        "private",
        "a.md",
    ] {
        fs::create_dir_all(root.join(folder))?;
    }
    fs::write(root.join(".gitignore"), "private\n")?;
    fs::write(dir.path().join("outside.md"), "")?;
    for file in [
        "One.md",
        ".hidden.md",
        "a.md/Two.MARKDOWN",
        "private/Three.mdx",
        ".github/Four.md",
        ".git/no.md",
        ".cache/no.md",
        "node_modules/x/no.md",
        "no.txt",
    ] {
        fs::write(root.join(file), "")?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("../outside.md", root.join("link.md"))?;
        std::os::unix::fs::symlink("..", root.join("up"))?;
    }
    let mut found: Vec<_> = crate::search::notes(&root, &Default::default()).collect();
    found.sort();
    let expected = [
        ".github/Four.md",
        ".hidden.md",
        "One.md",
        "a.md/Two.MARKDOWN",
        "private/Three.mdx",
    ];
    assert_eq!(found, expected.map(PathBuf::from));
    assert!(found.iter().all(|path| crate::search::finds_note(path)));
    Ok(())
}

#[test]
fn code_is_told_from_text() {
    let text = "a `b` c\n\n```toml\n[[d]]\n```\n\n    e\n\nf `g";
    for (c, code) in [
        ('a', false),
        ('b', true),
        ('c', false),
        ('d', true),
        ('e', true),
        ('f', false),
        ('g', false),
    ] {
        // The language of the block holds no letter that is looked for before it.
        let at = text.rfind(c).unwrap();
        assert_eq!(is_code(text, at), code, "{c}");
    }
    let open = "text\n\n~~~\n[[";
    assert!(is_code(open, open.len() - 1));
}

#[test]
fn a_link_to_a_heading_that_is_offered_leads_to_it() {
    let decomposed: String = "안건".nfd().collect();
    let text = format!(
        "---\ntitle: x\n# no heading\n---\n# First\n\n## The *second* [one](a.md) | `a|b`\n\n\
        # Same\n\ntext\n\n# Same\n\n```\n# code\n```\n\n# {decomposed}\n\n# C# & a_b_c **x**\n\n\
        Under it\nas well\n---\n\n#\n\n> ### In a quote\n\n# Same-1\n\n# ❤\n\n# [[Plan]] <b>\n"
    );
    let headings = headings(&text);
    let shown: Vec<_> = headings.iter().map(|h| (&*h.title, h.level)).collect();
    assert_eq!(
        shown,
        [
            ("First", 1),
            ("The second one | a|b", 2),
            ("Same", 1),
            ("Same", 1),
            ("안건", 1),
            ("C# & a_b_c x", 1),
            ("Under it as well", 2),
            ("In a quote", 3),
            ("Same-1", 1),
            ("❤", 1),
            ("Plan ", 1),
        ]
    );
    let (_, body) = super::super::split_front_matter(&text);
    let mut before = 0;
    for offered in &headings {
        let link = format!("[[Note#{}|x]]", offered.name);
        let [(target, label)] = &links(&link)[..] else {
            panic!("{link}");
        };
        assert_eq!(label, "x", "{link}");
        let name = super::super::anchor(heading(&target["Note".len()..]).unwrap());
        let line = anchored(body, 1, &name).map(|(_, line)| line);
        let first = offered.title.split([' ', '-']).next().unwrap();
        let first = match first {
            "안건" => &decomposed,
            // The part of the document that the quote is in.
            "In" => "#",
            first => first,
        };
        let line = line.unwrap_or_else(|| panic!("{link} leads nowhere"));
        assert!(line >= before, "{link}: {line} after {before}");
        let there = body.lines().nth(line - 1).unwrap();
        assert!(there.contains(first), "{link}: {there}");
        before = line;
    }
    let own = anchored(body, 1, &decomposed);
    assert!(own.is_some(), "an address in the document's own letters");
    let names: Vec<_> = headings.iter().map(|h| &*h.name).collect();
    assert_eq!(names[1..4], ["The second one  ab", "Same", "Same-1"]);
}
