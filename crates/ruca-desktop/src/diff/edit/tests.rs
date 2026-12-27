use super::*;
use crate::diff::Stack;
use egui_kittest::{Harness, kittest::Queryable};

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
fn a_line_that_others_are_like_is_placed_by_those_that_are_there_once() {
    let line = |n: usize| match n % 10 {
        0 => "}".to_owned(),
        _ => format!("line {n}"),
    };
    // Of a long file the diff has the start and some lines around a change.
    let known = |from| (1..4).chain(from..55).map(|n| (n, line(n))).collect();
    let edit = |line, from| Edit {
        path: "f".into(),
        line,
        known: known(from),
    };
    let whole: Vec<_> = (1..=60).map(line).collect();
    // Ten lines more above, so that another bracket stands where this one was.
    let mut more = whole.clone();
    more.splice(20..20, (0..10).map(|n| format!("new {n}")));
    assert_eq!(edit(50, 50).place(&more.join("\n")), (60, true));
    // The first line around a change is another one now, or gone.
    let mut mine = whole.clone();
    mine[50] = "mine".into();
    assert_eq!(edit(51, 51).place(&mine.join("\n")), (51, false));
    mine.splice(20..20, ["new".to_owned()]);
    assert_eq!(edit(51, 51).place(&mine.join("\n")), (52, false));
    assert_eq!(edit(54, 51).place("line 1\nline 2"), (2, false));
    // What was removed at the end of what is shown is no line of the next part.
    let gone = Edit {
        path: "f".into(),
        line: 4,
        known: known(51),
    };
    assert_eq!(gone.place(&format!("new\n{}", whole.join("\n"))), (5, true));
}

#[test]
fn the_last_line_of_a_patch_that_was_cut_off_is_no_other_line() {
    let mut view = view("diff --git a/f b/f\nnew file\n@@ -0,0 +1,9 @@\n+one\n+two\n+thr");
    view.editing = Some(5);
    let edit = view.take_edit(&Context::default()).unwrap();
    assert_eq!(edit.place("one\ntwo\nthree\nfour"), (3, true));
}

#[test]
fn the_button_of_a_file_goes_to_a_change_that_is_only_spaces() {
    let mut view = view("diff --git a/f b/f\n@@ -1,3 +1,3 @@\n a\n b\n-c\n+  c\n");
    assert!(!view.projection.has_changes());
    view.editing = Some(0);
    let edit = view.take_edit(&Context::default()).unwrap();
    assert_eq!(edit.place("a\nb\n  c\n"), (3, true));
}

#[test]
fn enter_that_ends_a_field_does_not_open_the_editor_too() {
    let hunk = "@@ -1,2 +1,2 @@\n a\n-b\n+c\n";
    let patch = format!("diff --git a/f b/f\n--- a/f\n+++ b/f\n{hunk}");
    let mut page = Stack::of(&patch);
    page.notes = true;
    (page.views()).for_each(|view| view.editable(&Source::Unstaged));
    // A page of files, and the tab of one.
    let mut tab = view(&patch);
    tab.notes = true;
    let mut h = Harness::builder().build_state(
        |ctx, (page, tab, single, text): &mut (Stack, DiffView, bool, String)| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.text_edit_singleline(text);
                if *single {
                    tab.show(ui);
                } else {
                    page.show(ui, true);
                }
            });
        },
        (page, tab, false, String::new()),
    );
    crate::configure_style(&h.ctx);
    for single in [false, true] {
        h.state_mut().2 = single;
        h.run_steps(3);
        let ctx = h.ctx.clone();
        let asked = |h: &mut Harness<(Stack, DiffView, bool, String)>| {
            h.key_press(Key::Enter);
            h.run_steps(3);
            let (page, tab, ..) = h.state_mut();
            let edit = page.edit.take().or(tab.take_edit(&ctx));
            edit.map(|edit| edit.line)
        };
        h.key_press(Key::F7);
        h.run_steps(3);
        assert_eq!(asked(&mut h), Some(2), "{single}");
        h.get_by_role(egui::accesskit::Role::TextInput).focus();
        h.run_steps(3);
        assert!(h.ctx.memory(|memory| memory.focused().is_some()));
        assert_eq!(asked(&mut h), None, "{single}");
        // The field is left now, so the next one is for the diff.
        assert!(h.ctx.memory(|memory| memory.focused().is_none()));
        assert_eq!(asked(&mut h), Some(2), "{single}");
        h.get_by_role(egui::accesskit::Role::TextInput).focus();
        h.run_steps(3);
        h.ctx.memory_mut(|memory| memory.stop_text_input());
        h.run_steps(3);
    }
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
