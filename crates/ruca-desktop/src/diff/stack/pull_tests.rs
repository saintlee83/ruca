use super::{super::Position, *};
use crate::diff::Projection;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::github::pull_details::{Revision, files::listed as row_of};
use serde_json::{Value, json};

fn pull(rows: &[Value]) -> Stack {
    let item = json!({"number":7,"id":1,"head":{"sha":"a".repeat(40)},
        "base":{"sha":"b".repeat(40),"repo":{"full_name":"owner/repo"}}});
    let list = List {
        whole: Whole::Pull(Revision::from_item("owner/repo", 7, &item).unwrap()),
        files: rows.iter().filter_map(row_of).collect(),
        truncated: false,
    };
    Stack::new(Path::new("nowhere"), list)
}

/// Cards of a given height, which say where they are.
#[derive(Default)]
struct Notes(HashMap<u64, f32>);

impl Around for Notes {
    fn card(&mut self, ui: &mut Ui, key: u64, placed: bool, _: Option<&mut InCard>) {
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
    h.get_by_label("GitHub leaves out this diff because the file or the pull request is large.");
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
    let left_out = json!({"filename":name,"status":"modified","additions":9,"deletions":0});
    let h = window(pull(&[left_out]), &[]);
    h.get_by_label(&format!("Load diff: {shown}"));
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
            // On the old side.
            ("new.rs", 1, at(11, true), 30.0),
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
fn a_card_is_only_at_a_line_of_the_file_that_has_its_name_now() {
    let row = |name: &str, status: &str, before: Option<&str>| {
        json!({"filename":name,"previous_filename":before,"status":status,"sha":"c",
            "additions":1,"deletions":0,"patch":"@@ -0,0 +1 @@\n+b"})
    };
    let moved = row("lib/util.rs", "renamed", Some("util.rs"));
    let cards = [("util.rs", 1, at(1, false), 30.0)];
    let mut h = window(pull(std::slice::from_ref(&moved)), &cards);
    // Said of the old name, it is at no line of the new one.
    assert!(rect(&h, "card 1 false").top() < rect(&h, "Comment on lib/util.rs:1").top());
    // Another file with that name comes with a later page.
    let stack = &mut h.state_mut().0;
    let next = row("util.rs", "added", None);
    let list = List {
        whole: stack.whole.clone(),
        files: [moved, next].iter().filter_map(row_of).collect(),
        truncated: false,
    };
    stack.refresh(list);
    let card = Card::new(1, at(1, false));
    stack.set_cards(&mut HashMap::from([("util.rs".to_owned(), vec![card])]));
    finish(&mut h);
    assert!(rect(&h, "Comment on util.rs:1").top() < rect(&h, "card 1 true").top());
}

/// Eighty new lines in one file.
fn long() -> Stack {
    let body: String = (1..=80).map(|n| format!("+line {n}\n")).collect();
    pull(&[
        json!({"filename":"f","status":"added","sha":"c","additions":80,"deletions":0,
            "patch":format!("@@ -0,0 +1,80 @@\n{body}")}),
    ])
}

#[test]
fn another_text_size_leaves_a_card_its_room_and_the_page_at_its_line() {
    let mut settings = crate::state::Settings::default();
    for split in [false, true] {
        let mut stack = long();
        stack.split = split;
        let cards = [("f", 1, at(3, false), 200.0), ("f", 2, at(14, false), 60.0)];
        let mut h = window(stack, &cards);
        h.state_mut().0.goal = Some(Goal {
            section: 0,
            place: Place::Line(12),
        });
        h.run_steps(3);
        let (above, below) = ("Comment on f:14", "Comment on f:15");
        let room = |h: &Pull| rect(h, below).top() - rect(h, above).bottom();
        let (before, row) = (room(&h), h.state().0.row);
        for (size, height) in [(24.0, 1.0), (24.0, 1.8), (13.0, 1.0)] {
            settings.editor_font_size = size;
            settings.editor_line_height = height;
            crate::editor_text::share(&h.ctx, &settings);
            h.run_steps(4);
            let stack = &h.state().0;
            assert_eq!(stack.row > row, size > 13.0);
            // The page draws its rows in whole points.
            assert!((rect(&h, above).height() - stack.row).abs() <= 0.5);
            assert!((room(&h) - before).abs() < 0.1, "{split} {size} {height}");
            assert!(rect(&h, above).bottom() <= rect(&h, "card 2 true").top());
            assert_eq!(stack.line_at(0, stack.offset).unwrap().0, 12);
        }
    }
}

#[test]
fn the_page_stays_at_its_line_when_a_card_comes_above_it() {
    for split in [false, true] {
        let mut stack = long();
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

#[test]
fn find_goes_on_from_a_card_that_went_and_past_no_other() {
    for split in [false, true] {
        goes_on_from_a_card_that_went(split);
    }
}

fn goes_on_from_a_card_that_went(split: bool) {
    use crate::find::{Ask, Place, ask, offer};
    let same = " same\n".repeat(200);
    let patch = format!("@@ -1,201 +1,201 @@\n{same}-old\n+new\n");
    let rows = [json!({"filename":"a.rs","status":"modified","patch":patch})];
    let cards = |keys: &[u64]| {
        let card = |key: &u64| {
            let said = std::iter::once("needle".to_owned());
            Card::new(*key, at(150, false)).saying(said)
        };
        HashMap::from([("a.rs".to_owned(), keys.iter().map(card).collect())])
    };
    let mut stack = pull(&rows);
    stack.split = split;
    stack.set_cards(&mut cards(&[1, 2, 3]));
    let notes = Notes([1, 2, 3].map(|key| (key, 20.0)).into());
    let mut h = Harness::builder()
        .with_size(vec2(980.0, 600.0))
        .build_state(
            |ctx, (stack, notes): &mut (Stack, Notes)| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    offer(ctx, Place::Front, || stack.show_with(ui, true, notes));
                });
            },
            (stack, notes),
        );
    crate::configure_style(&h.ctx);
    finish(&mut h);
    ask(&h.ctx, Place::Front, Ask::Open);
    h.run_steps(2);
    h.input_mut()
        .events
        .push(egui::Event::Text("needle".into()));
    let searched = |h: &mut Pull| {
        crate::job::calm::settle(h);
        h.run_steps(3);
    };
    searched(&mut h);
    let step = |h: &mut Pull| {
        h.key_press(egui::Key::Enter);
        h.run_steps(4);
    };
    step(&mut h);
    step(&mut h);
    h.get_by_label("2 of 3");
    let window = Rect::from_min_size(egui::Pos2::ZERO, vec2(980.0, 600.0));
    assert!(window.contains_rect(rect(&h, "card 2 true")), "{split}");
    h.state_mut().0.set_cards(&mut cards(&[1, 3]));
    searched(&mut h);
    h.get_by_label("2 found");
    step(&mut h);
    h.get_by_label("2 of 2");
}
