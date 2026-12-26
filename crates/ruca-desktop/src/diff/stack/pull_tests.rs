use super::{super::Position, *};
use crate::diff::Projection;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::github::pull_details::{Revision, files::listed as row};
use serde_json::{Value, json};

fn pull(rows: &[Value]) -> Stack {
    let item = json!({"number":7,"id":1,"head":{"sha":"a".repeat(40)},
        "base":{"sha":"b".repeat(40),"repo":{"full_name":"owner/repo"}}});
    let list = List {
        whole: Whole::Pull(Revision::from_item("owner/repo", 7, &item).unwrap()),
        files: rows.iter().filter_map(row).collect(),
        truncated: false,
    };
    Stack::new(Path::new("nowhere"), list)
}

/// Cards of a given height, which say where they are.
#[derive(Default)]
struct Notes(HashMap<u64, f32>);

impl Around for Notes {
    fn card(&mut self, ui: &mut Ui, key: u64, placed: bool) {
        ui.label(format!("card {key} {placed}"));
        ui.allocate_space(vec2(10.0, self.0[&key]));
    }

    fn above_tree(&mut self, _: &mut Ui) {}
}

type Pull = Harness<'static, (Stack, Notes)>;

fn window(mut stack: Stack, cards: &[(&str, u64, Option<Position>, f32)]) -> Pull {
    let mut notes = Notes::default();
    let mut places: HashMap<String, Vec<Card>> = HashMap::new();
    for (path, key, under, height) in cards {
        notes.0.insert(*key, *height);
        let card = Card::new(*key, *under);
        places.entry((*path).to_owned()).or_default().push(card);
    }
    stack.set_cards(&mut places);
    let mut h = Harness::builder()
        .with_size(vec2(980.0, 600.0))
        .build_state(
            |ctx, (stack, notes): &mut (Stack, Notes)| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    stack.show_with(ui, true, notes);
                });
            },
            (stack, notes),
        );
    crate::configure_style(&h.ctx);
    finish(&mut h);
    h
}

fn finish(h: &mut Pull) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    h.run_steps(2);
    while h.state().0.reading() {
        assert!(std::time::Instant::now() < deadline, "never read");
        std::thread::sleep(std::time::Duration::from_millis(3));
        h.step();
    }
    h.run_steps(6);
}

fn at(line: u32, left: bool) -> Option<Position> {
    Some(Position { line, left })
}

fn rect(h: &Pull, label: &str) -> Rect {
    h.get_by_label(label).rect()
}

#[test]
fn a_file_without_a_patch_says_why_and_is_read_on_request_only() {
    let sha = "c".repeat(40);
    let mut stack = pull(&[
        json!({"filename":"big.txt","status":"modified","sha":sha,"additions":4000,"deletions":2}),
        json!({"filename":"new","previous_filename":"old","status":"renamed","sha":sha,
            "additions":0,"deletions":0}),
        json!({"filename":"data.bin","status":"added","sha":sha,"additions":0,"deletions":0}),
        json!({"filename":"a.rs","status":"modified","sha":sha,"patch":"@@ -1 +1 @@\n-a\n+b"}),
    ]);
    stack.viewed.insert(0);
    let mut h = window(stack, &[]);
    h.get_by_label("GitHub leaves out the diff of this file because it is large.");
    h.get_by_label("This file was renamed. GitHub lists no changed lines in it.");
    h.get_by_label_contains("the file is binary or empty");
    h.get_by_label_contains("+b");
    let read = |h: &Pull| -> Vec<bool> {
        let sections = h.state().0.sections.iter();
        sections.map(|section| section.read()).collect()
    };
    assert_eq!(read(&h), [false, false, false, true]);
    assert!(h.query_by_label("Load diff: new").is_none());
    h.get_by_label("Load diff: big.txt").click();
    finish(&mut h);
    // Its commits are nowhere, and the mark is for a revision that cannot change.
    h.get_by_label("Retry: big.txt");
    assert_eq!(h.state().0.viewed, [0].into());
    // Once it was read and let go of, it is not asked for again without a click.
    let stack = &mut h.state_mut().0;
    let text = pull_text(
        &stack.whole,
        &stack.sections[0].file,
        "@@ -1 +1 @@\n-a\n+b\n",
    );
    let long = "x".repeat(TEXT);
    let view = Box::new(view_of(&stack.whole, &stack.sections[0].file, text + &long));
    let truncated = false;
    stack.take(0, Ok(Read { view, truncated }));
    assert!(stack.sections[0].read());
    stack.tidy(&(3..4), 0);
    assert!(!stack.sections[0].read() && !stack.sections[0].waits());
    assert_eq!(stack.viewed, [0].into());
}

#[test]
fn hidden_characters_are_written_out_and_the_comment_keeps_the_real_name() {
    let name = "src/a\n\u{202e}b.rs";
    let mut h = window(
        pull(&[json!({"filename":name,"status":"modified","sha":"c",
            "patch":"@@ -1,2 +1,2 @@\n-a\r\n+b\u{202e}c\r\n same\u{200b}\n"})]),
        &[],
    );
    let view = h.state().0.sections[0].view.as_ref().unwrap();
    assert!(!view.text.contains(['\u{202e}', '\u{200b}']));
    assert!(view.text.contains("-a\r\n+b⟨U+202E⟩c\r\n same⟨U+200B⟩\n"));
    assert_eq!(view.text.lines().count(), 5);
    let shown = "src/a\u{fffd}⟨U+202E⟩b.rs";
    assert_eq!(h.state().0.files[0].1, shown);
    h.get_by_label(&format!("Comment on {shown}:1")).click();
    h.run_steps(2);
    let picked = h.state_mut().0.picked.take();
    let end = at(1, false).unwrap();
    assert_eq!(picked, Some((name.to_owned(), Lines { start: None, end })));
    h.get_by_label(&format!("Copy path of {shown}")).click();
    h.run_steps(1);
    let copied = egui::OutputCommand::CopyText(name.to_owned());
    assert!(h.output().platform_output.commands.contains(&copied));
}

const PATCH: &str = "@@ -10,4 +20,4 @@\n same\n-gone\n-too\n+here\n+there\n last\n";

#[test]
fn cards_stand_below_their_lines_in_both_layouts_and_apart_if_there_is_none() {
    for split in [false, true] {
        let mut stack = pull(&[
            json!({"filename":"new.rs","previous_filename":"old.rs","status":"renamed","sha":"c",
                "additions":2,"deletions":2,"patch":PATCH}),
            json!({"filename":"next","status":"modified","sha":"c","patch":"@@ -1 +1 @@\n-a\n+b"}),
        ]);
        stack.split = split;
        let cards = [
            // Of the file's old name, and on the old side.
            ("old.rs", 1, at(11, true), 30.0),
            ("new.rs", 2, at(22, false), 60.0),
            // An unchanged line by its old number.
            ("new.rs", 3, at(13, true), 30.0),
            ("new.rs", 4, at(99, false), 30.0),
            ("new.rs", 5, None, 30.0),
        ];
        let mut h = window(stack, &cards);
        let line = |name: &str| format!("Comment on new.rs:{name}");
        let order = |h: &Pull, rows: &[&str]| {
            let rects: Vec<_> = rows.iter().map(|row| rect(h, row)).collect();
            for (i, pair) in rects.windows(2).enumerate() {
                assert!(
                    pair[0].bottom() <= pair[1].top() + 3.0,
                    "{split} {:?}",
                    rows[i + 1]
                );
            }
        };
        let (gone, too) = (line("11 (deleted line)"), line("12 (deleted line)"));
        let (there, last) = (line("22"), line("23"));
        let head = "Mark new.rs as viewed";
        let next = "Mark next as viewed";
        order(
            &h,
            &[head, "card 4 false", "card 5 false", &line("20"), &gone],
        );
        order(&h, &[&gone, "card 1 true", &too]);
        order(&h, &[&there, "card 2 true", &last, "card 3 true", next]);
        // The room is as high as the card, whatever was guessed.
        let gap = |h: &Pull| rect(h, &last).top() - rect(h, &there).bottom();
        let before = gap(&h);
        assert!((70.0..110.0).contains(&before), "{before}");
        h.state_mut().1.0.insert(2, 160.0);
        h.run_steps(4);
        assert_eq!(gap(&h), before + 100.0);
        // Folded, the file has none.
        h.get_by_label("Collapse new.rs").click();
        h.run_steps(4);
        assert!(h.query_by_label_contains("card ").is_none());
        let folded = rect(&h, next).top() - rect(&h, "Mark new.rs as viewed").top();
        assert!(folded < 30.0, "{folded}");
    }
}

#[test]
fn the_page_stays_at_its_line_when_a_card_comes_above_it() {
    let body: String = (1..=80).map(|n| format!("+line {n}\n")).collect();
    let patch = format!("@@ -0,0 +1,80 @@\n{body}");
    for split in [false, true] {
        let mut stack = pull(&[
            json!({"filename":"f","status":"added","sha":"c","additions":80,"deletions":0,
                "patch":patch}),
        ]);
        stack.split = split;
        let cards = [("f", 1, at(3, false), 40.0), ("f", 2, at(70, false), 500.0)];
        let mut h = window(stack, &cards);
        h.state_mut().0.goal = Some(Goal {
            section: 0,
            place: Place::Line(12),
        });
        h.run_steps(3);
        let before = rect(&h, "Comment on f:15").top();
        let mut more = HashMap::from([(
            "f".to_owned(),
            [(3, 1), (4, 9), (70, 2)]
                .map(|(line, key)| Card::new(key, at(line, false)))
                .into(),
        )]);
        h.state_mut().1.0.insert(9, 80.0);
        h.state_mut().0.set_cards(&mut more);
        h.run_steps(6);
        assert_eq!(rect(&h, "Comment on f:15").top(), before);
        assert!(more.is_empty());
        // Out of sight it was drawn to know its height, which is not the one guessed.
        let height = h.state().0.sections[0].cards[1].drawn;
        assert!(height.is_some_and(|height| (90.0..130.0).contains(&height) && height != 120.0));
        // Within a card that is higher than the view, the page can be moved.
        let row = h.state().0.row;
        h.state_mut().0.offset += 60.0 * f64::from(row) + 300.0;
        h.run_steps(3);
        let offset = h.state().0.offset;
        h.run_steps(3);
        assert_eq!(h.state().0.offset, offset);
        let i = h.state().0.section_at(offset);
        let (line, below) = h.state().0.line_at(i, offset).unwrap();
        assert!(line == 72 && below > f64::from(row), "{line} {below}");
        // Nor does it move when that card grows.
        h.state_mut().1.0.insert(2, 700.0);
        h.run_steps(4);
        assert_eq!(h.state().0.offset, offset);
    }
}

#[test]
fn a_card_is_not_folded_away_with_unchanged_lines() {
    let body: String = (1..=40).map(|n| format!(" line {n}\n")).collect();
    let text = format!("@@ -1,41 +1,41 @@\n{body}-a\n+b\n");
    let view = DiffView::new(text);
    let shown = |cards: &[usize]| {
        Projection::new(&view.text, &view.lines, false).visible(
            &view.text,
            &view.lines,
            &[],
            &Default::default(),
            Some(&[]),
            cards,
        )
    };
    assert!(!shown(&[]).text.contains("line 20\n"));
    let with = shown(&[20]);
    let row = with.raw.iter().position(|raw| *raw == 20).unwrap();
    assert_eq!(with.rooms, [(row + 1, 0)]);
    assert!(with.text.contains(" line 20\n \n line 21\n"));
}
