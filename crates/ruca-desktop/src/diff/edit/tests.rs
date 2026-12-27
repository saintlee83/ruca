use super::*;

fn view(patch: &str) -> DiffView {
    let mut view = DiffView::for_file(patch.to_owned(), "f");
    view.editable(&Source::Unstaged);
    view
}

fn at(line: usize, shown: &[(usize, &str)]) -> Edit {
    Edit {
        path: "f".into(),
        line,
        known: (shown.iter().map(|(n, text)| (*n, (*text).to_owned()))).collect(),
    }
}

fn whole(lines: &[&str]) -> Vec<(usize, String)> {
    (1..).zip(lines.iter().map(|l| (*l).to_owned())).collect()
}

#[test]
fn a_line_is_found_again_in_a_text_that_changed_meanwhile() {
    let lines = [
        "fn a() {", "    x", "}", "", "fn b() {", "    x", "}", "", "end",
    ];
    let edit = |line| Edit {
        path: "f".into(),
        line,
        known: whole(&lines),
    };
    let text = lines.join("\n");
    for line in 1..=lines.len() {
        assert_eq!(edit(line).place(&text), (line, true));
    }
    // What is below does not count, and the editor keeps some line endings.
    assert_eq!(edit(3).place("fn a() {\r\n    x\r\n}\r\nnew"), (3, true));
    // Lines above that look like those of the diff.
    let more = format!("fn new() {{\n    x\n}}\n\n{text}\n");
    for line in 1..=lines.len() {
        assert_eq!(edit(line).place(&more), (line + 4, true), "{line}");
    }
    // The line itself is another one, or gone.
    let changed = text.replace("fn b() {", "new\nfn c() {");
    assert_eq!(edit(5).place(&changed), (5, false));
    assert_eq!(edit(6).place(&changed), (7, true));
    let gone = "fn a() {\n    x\n}\n\n    x\n}\n\nend";
    assert_eq!(edit(5).place(gone), (5, false));
    assert_eq!(edit(9).place(gone), (8, true));
    assert_eq!(edit(9).place(""), (1, false));
}

#[test]
fn a_line_is_found_again_with_only_some_of_the_file_in_the_diff() {
    let line = |n: usize| match n % 3 {
        0 => "}".to_owned(),
        _ => format!("line {n}"),
    };
    let known = (100..107).chain(500..507).map(|n| (n, line(n)));
    let known: Vec<_> = known.collect();
    let text = |from: usize| (from..=600).map(line).collect::<Vec<_>>().join("\n");
    for n in [100, 103, 105, 502, 506] {
        let edit = Edit {
            path: "f".into(),
            line: n,
            known: known.clone(),
        };
        assert_eq!(edit.place(&text(1)), (n, true));
        // Without the first ten lines, whether or not the line is like others.
        assert_eq!(edit.place(&text(11)), (n - 10, true), "{n}");
    }
    // Where lines were removed at the end, there may be none to go to.
    assert_eq!(at(3, &[(1, "a"), (2, "b")]).place("a\nb"), (2, true));
    assert_eq!(at(1, &[]).place(""), (1, true));
}

#[test]
fn a_patch_names_the_line_on_its_new_side() {
    let patch = concat!(
        "diff --git a/f b/f\nindex 1..2 100644\n--- a/f\n+++ b/f\n",
        "@@ -1,3 +1,3 @@\n \u{feff}one\r\n-two\r\n+TWO\r\n three\r\n",
        "@@ -9,3 +9,2 @@\n nine\n-ten\n eleven\n\\ No newline at end of file\n",
    );
    let ctx = Context::default();
    let mut view = view(patch);
    assert_eq!(view.edits.refused, None);
    let mut ask = |raw, stepped| {
        (view.editing, view.at) = (Some(raw), stepped);
        view.take_edit(&ctx).map(|edit| edit.line)
    };
    assert_eq!([5, 7, 8].map(|raw| ask(raw, None)), [1, 2, 3].map(Some));
    // The header is for the change last gone to, or for the first. A removed line is where
    // it was.
    assert_eq!(ask(0, None), Some(2));
    assert_eq!(ask(0, Some(0)), Some(2));
    assert_eq!(ask(0, Some(11)), Some(10));
    assert_eq!(ask(0, Some(99)), Some(2));
    assert_eq!(ask(12, None), Some(10));
    view.editing = Some(0);
    let edit = view.take_edit(&ctx).unwrap();
    assert!(view.take_edit(&ctx).is_none());
    let known: Vec<_> = (edit.known.iter())
        .map(|(n, text)| (*n, text.as_str()))
        .collect();
    let shown = [
        (1, "one"),
        (2, "TWO"),
        (3, "three"),
        (9, "nine"),
        (10, "eleven"),
    ];
    assert_eq!(known, shown);
}

#[test]
fn only_text_files_on_disk_are_edited_and_the_diff_says_why_not() {
    let hunk = "@@ -1 +1 @@\n-a\n+b\n";
    let head = "diff --git a/f b/f\n";
    let why = |rest: &str| view(&format!("{head}{rest}")).edits.refused;
    let text = format!("index 1..2 100644\n--- a/f\n+++ b/f\n{hunk}");
    assert_eq!(why(&text), None);
    assert_eq!(
        why(&format!("old mode 100644\nnew mode 100755\n{text}")),
        None
    );
    // A link that became a file.
    let link = "deleted file mode 120000\nindex 1..0\n--- a/f\n+++ /dev/null\n@@ -1 +0,0 @@\n-a\n";
    let file = format!("{head}new file mode 100644\nindex 0..2\n@@ -0,0 +1 @@\n+b\n");
    assert_eq!(why(&format!("{link}{file}")), None);
    for (patch, reason) in [
        (link.to_owned(), "deleted"),
        (format!("index 1..2 120000\n{hunk}"), "link"),
        (
            format!("{link}{}", file.replace("100644", "120000")),
            "link",
        ),
        (format!("index 1..2 160000\n{hunk}"), "submodule"),
        ("Binary files a/f and b/f differ\n".into(), "text file"),
        ("old mode 100644\nnew mode 100755\n".into(), "no lines"),
        (String::new(), "no lines"),
    ] {
        let why = why(&patch).unwrap();
        assert!(why.contains(reason), "{patch}: {why}");
    }
    let conflict =
        "diff --cc f\nindex 1,2..0\n--- a/f\n+++ b/f\n@@@ -1,1 -1,1 +1,2 @@@\n +a\n+ b\n";
    assert_eq!(view(conflict).edits.refused, Some(CONFLICT));

    let ctx = Context::default();
    let mut staged = view(&format!("{head}{text}"));
    staged.editable(&Source::Staged);
    staged.editing = Some(0);
    assert!(staged.take_edit(&ctx).is_none());
    assert!(
        staged
            .edits
            .label("f")
            .starts_with("Edit f: This is what is staged.")
    );
    // A diff that nobody said this of is no file on disk.
    assert!(
        DiffView::new(format!("{head}{text}"))
            .edits
            .refused
            .is_some()
    );
}
