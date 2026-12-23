use super::super::classify;
use super::*;
use eframe::egui;

const PATCH: &str =
    "@@ -1,3 +1,3 @@\n fn a() {\n-    let old = \"x\"; /* open\n+    let new = \"x\";\n }\n";

/// The job a patch is drawn from, in a theme.
fn drawn(patch: &str, path: &str, dark: bool) -> (LayoutJob, Palette) {
    let p = Palette::resolve(dark, None);
    let ctx = egui::Context::default();
    ctx.set_visuals(if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    });
    let mut made = None;
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let font = FontId::monospace(12.0);
            made = Some(job(ui, &p, patch, &classify(patch), path, font));
        });
    });
    (made.unwrap(), p)
}

/// The ink and the mark behind the first place `word` stands at.
fn at(job: &LayoutJob, word: &str) -> (Color32, Color32) {
    let at = job.text.find(word).unwrap();
    let section = job.sections.iter().find(|s| s.byte_range.contains(&at));
    let format = &section.unwrap().format;
    (format.color, format.background)
}

fn marked<'a>(text: &'a str, ranges: &[Range<usize>]) -> Vec<&'a str> {
    ranges.iter().map(|range| &text[range.clone()]).collect()
}

#[test]
fn code_takes_its_colours_and_a_removed_line_leaves_the_next_ones_alone() {
    let (job, p) = drawn(PATCH, "src/a.rs", true);
    assert_eq!(job.text, PATCH);
    assert_eq!(at(&job, "+ ").0, p.git_added);
    let (keyword, string) = (at(&job, "let new").0, at(&job, "\"x\";\n").0);
    assert!(keyword != p.git_added && string != keyword);
    // The comment the removed line opens does not reach into the new text.
    let added = &job.text[job.text.find("+ ").unwrap()..];
    let after = job.text.len() - added.len();
    let brace = job.sections.iter().rfind(|s| s.byte_range.start > after);
    let comment = at(&job, "open").0;
    assert_ne!(brace.unwrap().format.color, comment);
    assert_ne!(string, comment);
}

#[test]
fn unknown_files_and_very_long_lines_keep_the_diff_s_own_colours() {
    let long = format!(
        "@@ -1,1 +1,1 @@\n-let a = 1;\n+let {} = 1;\n",
        "b".repeat(1200)
    );
    for (patch, path) in [(PATCH, "LICENSE"), (PATCH, "a.nosuch"), (&long, "a.rs")] {
        let (job, p) = drawn(patch, path, true);
        assert_eq!(job.text, patch);
        let own = [
            p.git_added,
            p.git_deleted,
            p.link,
            p.muted_foreground,
            Color32::PLACEHOLDER,
        ];
        let mut inks = job.sections.iter().map(|s| s.format.color);
        assert!(inks.all(|ink| own.contains(&ink)), "{path}");
    }
}

#[test]
fn every_colour_can_be_read_on_its_line() {
    let patch = "@@ -1,2 +1,3 @@\n-// a comment\n+// the comment\n+let s = \"text\"; // 12\n \
                 pub struct A(u8, &'static str);\n";
    for dark in [true, false] {
        let (job, p) = drawn(patch, "a.rs", dark);
        for section in &job.sections {
            let format = &section.format;
            let text = job.text[section.byte_range.clone()].trim();
            let own = [p.link, p.git_added, p.git_deleted, Color32::PLACEHOLDER];
            if text.is_empty() || own.contains(&format.color) {
                continue;
            }
            let line = job.text[..section.byte_range.start].matches('\n').count();
            let behind = tint(classify(patch).get(line), &p).unwrap_or_default();
            let on = p.card.blend(behind).blend(format.background);
            assert!(contrast(format.color, on) >= CONTRAST, "{dark} {text}");
        }
    }
}

#[test]
fn changed_words_are_marked_in_replaced_lines_only() {
    let (job, _) = drawn(PATCH, "a.txt", true);
    let none = Color32::TRANSPARENT;
    assert_ne!(at(&job, "old").1, none);
    assert_ne!(at(&job, "new").1, none);
    assert_eq!(at(&job, "let").1, none);
    assert_eq!(at(&job, "fn").1, none);
    // The note between two last lines without an end does not part them.
    let last = "@@ -1,1 +1,1 @@\n-one two\n\\ No newline at end of file\n+one 2\n";
    let (job, _) = drawn(last, "a.txt", true);
    assert_ne!(at(&job, "two").1, none);
    let alone = "@@ -1,1 +1,2 @@\n one\n+one two\n";
    let (job, _) = drawn(alone, "a.txt", true);
    assert_eq!(at(&job, "two").1, none);
}

#[test]
fn words_are_compared_whole_and_a_rewritten_or_long_line_has_no_marks() {
    let (old, new) = ("let größe = a + b;", "let grösse = a - long name;");
    let (gone, come) = changed_words(old, new);
    assert_eq!(marked(old, &gone), ["größe", "+ b"]);
    assert_eq!(marked(new, &come), ["grösse", "- long name"]);
    assert_eq!(changed_words("a = 1;", "b * 2;"), Default::default());
    assert_eq!(changed_words("", "a"), Default::default());
    let long = "word ".repeat(80);
    assert_eq!(changed_words(&long, "word"), Default::default());
}
