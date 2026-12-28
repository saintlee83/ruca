use super::*;
use crate::markdown::page::Site;
use eframe::egui::{Pos2, accesskit::Role, vec2};
use egui_kittest::{Harness, kittest::Queryable};

struct Shown {
    text: Text,
    /// How far it is scrolled, and how tall it is.
    at: f32,
    height: f32,
    /// Every section that folds is open, as while Find looks through them.
    unfold: bool,
    /// Draws all of it in every frame, as if no size was known.
    whole: bool,
    /// The bytes a part has at least.
    part: usize,
}

type Window = Harness<'static, Shown>;

fn parsed(text: &str, part: usize) -> Parsed {
    Parsed::new(&text.into(), Path::new("/w"), Path::new("note.md"), part)
}

fn page() -> Page {
    Page {
        id: Id::new("note"),
        site: Site::Workspace,
        first: 0,
        unfold: false,
    }
}

fn window(text: &str, part: usize, whole: bool) -> Window {
    let mut cache = CommonMarkCache::default();
    let shown = Shown {
        text: text.into(),
        at: 0.0,
        height: 0.0,
        unfold: false,
        whole,
        part,
    };
    let mut h = Harness::builder()
        .with_size(vec2(600.0, 700.0))
        .build_ui_state(
            move |ui, shown: &mut Shown| {
                let area = egui::ScrollArea::vertical().vertical_scroll_offset(shown.at);
                let area = area.show(ui, |ui| {
                    let (workspace, path) = (Path::new("/w"), Path::new("note.md"));
                    let parsed = if shown.part == PART {
                        kept(ui.ctx(), page().id, &shown.text, workspace, path)
                    } else {
                        Arc::new(parsed(&shown.text, shown.part))
                    };
                    if shown.whole {
                        parsed.rooms.lock().unwrap().all_until = u64::MAX;
                    }
                    let page = Page {
                        unfold: shown.unfold,
                        ..page()
                    };
                    parsed.draw(ui, page, &mut cache, None);
                });
                shown.height = area.content_size.y;
            },
            shown,
        );
    h.run_steps(4);
    h
}

/// The texts in view and where they stand.
fn words(h: &Window) -> Vec<(String, Pos2)> {
    let shapes = h.output().shapes.iter();
    let texts = shapes.filter_map(|shape| match &shape.shape {
        egui::Shape::Text(text) if !text.galley.text().trim().is_empty() => {
            let rect = Rect::from_min_size(text.pos, text.galley.size());
            let seen = shape.clip_rect.intersects(rect);
            seen.then(|| (text.galley.text().to_owned(), text.pos))
        }
        _ => None,
    });
    texts.collect()
}

#[track_caller]
fn assert_same(one: &[(String, Pos2)], other: &[(String, Pos2)], what: &str) {
    assert!(!one.is_empty(), "{what}");
    let texts = |words: &[(String, Pos2)]| -> Vec<String> {
        words.iter().map(|(text, _)| text.clone()).collect()
    };
    assert_eq!(texts(one), texts(other), "{what}");
    for ((text, a), (_, b)) in one.iter().zip(other) {
        assert!(
            (*a - *b).length() < 0.6,
            "{text:?} at {a} and {b} in {what}"
        );
    }
}

/// What each kind of block looks like.
const BLOCKS: [&str; 14] = [
    "Plain *text* with a [link](https://example.org) and `code`.",
    "- one\n- two\n  - deeper\n\n    in a line of its own\n- [ ] to do",
    "3. three\n4. four",
    "> quoted\n>\n> twice",
    "> [!NOTE]\n> An alert.",
    "```rust\nfn main() {}\n```",
    "    indented code",
    "| a | much wider |\n|---|---|\n| 1 | 2 |",
    "---",
    "A term\n: What it means",
    "<details>\n<summary>See</summary>\n\nfolded\n\n</details>",
    "<details open>\n<summary>See more</summary>\n\nunfolded\n\n</details>",
    "<h3>From HTML</h3>\n<p align=center>in the middle</p>",
    "With a note[^1].\n\n[^1]: That is below.",
];

#[test]
fn parts_stand_where_the_blocks_of_a_whole_document_do() {
    let follow = |first: &str, then: &str| format!("# Title\n\n{first}\n\n{then}\n\nThe end.\n");
    let mut texts = vec![format!("{}\n", BLOCKS.join("\n\n"))];
    for block in BLOCKS {
        texts.push(follow(block, "Between."));
        texts.push(follow("Between.", block));
        texts.push(follow(block, "* list"));
        texts.push(follow("|x|\n|-|\n|y|", block));
        texts.push(follow("***", block));
    }
    let [mut whole, mut cut] = [usize::MAX, 0].map(|part| window("", part, true));
    for text in &texts {
        for h in [&mut whole, &mut cut] {
            h.state_mut().text = text.as_str().into();
            h.run_steps(4);
        }
        assert_same(&words(&whole), &words(&cut), text);
        assert!(
            (whole.state().height - cut.state().height).abs() < 0.6,
            "{text}"
        );
    }
    let cut = parsed(&texts[0], 0);
    assert!(cut.parts.len() > 8, "{}", cut.parts.len());
    assert_eq!(parsed(&texts[0], usize::MAX).parts.len(), 1);
}

fn long() -> String {
    let sections = (0..60).map(|n| {
        let words = format!(
            "{}\n\n",
            "Words that fill some lines of the page. ".repeat(12)
        );
        let blocks = BLOCKS.join("\n\n").replace("[^1]", &format!("[^{n}]"));
        let blocks = if n % 10 == 0 { blocks } else { words.repeat(3) };
        format!("## Section {n}\n\n{blocks}\n\n{words}The last of {n}.\n\n")
    });
    sections.collect()
}

#[test]
fn a_long_document_is_parsed_once_and_only_what_is_in_view_is_laid_out() {
    let text = long();
    let parts = parsed(&text, PART).parts;
    let most = 9;
    assert!(parts.len() > 100, "{}", parts.len());
    PARSED.set(0);
    let mut h = window(&text, PART, false);
    assert_eq!(PARSED.get(), 1);
    let mut whole = window(&text, PART, true);
    let laid_out = |h: &mut Window| {
        LAID_OUT.set(0);
        h.run_steps(1);
        LAID_OUT.get()
    };
    assert_eq!(laid_out(&mut whole), parts.len());
    let same = |h: &Window, whole: &Window, what: &str| {
        assert_same(&words(whole), &words(h), what);
        assert!(
            (h.state().height - whole.state().height).abs() < 0.6,
            "{what}"
        );
    };
    let both = |h: &mut Window, whole: &mut Window, change: &dyn Fn(&mut Window)| {
        change(h);
        change(whole);
        h.run_steps(3);
        whole.run_steps(3);
    };
    PARSED.set(0);
    for at in [0.0, 700.0, 9_000.0, 9_100.0, 20_000.0, 300.0] {
        both(&mut h, &mut whole, &|h| h.state_mut().at = at);
        same(&h, &whole, &at.to_string());
        let laid_out = laid_out(&mut h);
        assert!(laid_out < most, "{laid_out} at {at}");
    }
    assert_eq!(PARSED.get(), 0, "nothing was typed");

    // A letter typed somewhere else.
    let at = text.find("The last of 35").unwrap();
    h.state_mut().text.insert(at, '+');
    let laid_out_for_it = laid_out(&mut h);
    assert!(laid_out_for_it < most, "{laid_out_for_it}");
    assert_eq!(PARSED.get(), 1);
    whole.state_mut().text.insert(at, '+');
    // A paragraph that grows moves what is below it, and so does one that is new.
    both(&mut h, &mut whole, &|h| {
        let text = &mut h.state_mut().text;
        text.insert_str(at, &"more words ".repeat(80));
        text.insert_str(0, "Before all.\n\n");
    });
    same(&h, &whole, "above the edit");
    both(&mut h, &mut whole, &|h| h.state_mut().at = 15_000.0);
    same(&h, &whole, "below the edit");

    // What opens takes more room, one by hand or all of them for Find.
    both(&mut h, &mut whole, &|h| h.state_mut().at = 0.0);
    both(&mut h, &mut whole, &|h| {
        let mut buttons = h.get_all_by_role_and_label(Role::Button, "See");
        buttons.next().unwrap().click_accesskit();
    });
    h.get_by_label("folded");
    same(&h, &whole, "one opened");
    for unfold in [true, false] {
        both(&mut h, &mut whole, &|h| h.state_mut().unfold = unfold);
        both(&mut h, &mut whole, &|h| h.state_mut().at = 11_000.0);
        same(&h, &whole, "all opened, and closed again");
        both(&mut h, &mut whole, &|h| h.state_mut().at = 0.0);
    }
    // One more above it: the open one is closed now, by its number, and that out of view.
    both(&mut h, &mut whole, &|h| h.state_mut().at = 13_000.0);
    both(&mut h, &mut whole, &|h| {
        let more = "<details>\n\nfirst\n\n</details>\n\n";
        h.state_mut().text.insert_str(0, more);
    });
    same(&h, &whole, "another one above");

    // Another width is another height.
    both(&mut h, &mut whole, &|h| _ = h.set_size(vec2(400.0, 700.0)));
    both(&mut h, &mut whole, &|h| h.state_mut().at = 12_000.0);
    same(&h, &whole, "in a narrow window");
    let laid_out = laid_out(&mut h);
    assert!(laid_out < most, "{laid_out}");
}

#[test]
fn the_keyboard_and_a_screen_reader_reach_what_is_out_of_view() {
    let filler = "Words that fill some lines of the page. ".repeat(30);
    let text = format!(
        "Above\n\n{}[far away](https://example.org) it is\n\n{filler}\n",
        format!("{filler}\n\n").repeat(40)
    );
    let mut h = window(&text, PART, false);
    let drawn = |h: &Window, text: &str| h.query_all_by_label(text).count();
    assert_eq!(drawn(&h, "far away"), 0, "it is out of view");
    h.get_by_label_contains("far away it is");
    // The first one goes to what scrolls.
    for _ in 0..2 {
        h.key_press(Key::Tab);
        h.run_steps(4);
    }
    assert!(h.get_by_label("far away").is_focused());
    // As egui draws it, the keyboard stays there however often a frame is drawn.
    h.run_steps(10);
    assert!(h.get_by_label("far away").is_focused());
    LAID_OUT.set(0);
    h.run_steps(1);
    assert!(LAID_OUT.get() < 10, "{}", LAID_OUT.get());
}

#[test]
fn tables_of_two_sections_have_columns_of_their_own() {
    let table = |a: &str| format!("|{a}|b|\n|-|-|\n|1|2|\n");
    let (wide, narrow) = (table("a very much wider column than below"), table("a"));
    let both = window(&format!("# A\n\n{wide}\n# B\n\n{narrow}"), PART, false);
    let alone = window(&format!("# B\n\n{narrow}"), PART, false);
    let columns = |h: &Window| -> Vec<f32> {
        let words = words(h);
        words.iter().rev().take(4).map(|(_, pos)| pos.x).collect()
    };
    assert_eq!(columns(&both), columns(&alone));
}

#[test]
fn a_picture_is_read_once_whether_it_is_there_or_not() {
    let ctx = Context::default();
    let page = parsed("![a](a.png) ![b](b.png) ![a](a.png) `![c](c.png)`", PART);
    let (mut given, read) = (HashMap::new(), std::cell::RefCell::new(vec![]));
    let give = |given: &mut _| {
        page.give_pictures(&ctx, given, |path| {
            read.borrow_mut().push(path.to_owned());
            (path == Path::new("a.png")).then(|| (vec![1], None))
        });
    };
    let stamp = page.stamp();
    for _ in 0..3 {
        give(&mut given);
    }
    assert_eq!(*read.borrow(), ["a.png", "b.png"].map(PathBuf::from));
    assert!(ctx.try_load_bytes("bytes://workspace/w/a.png").is_ok());
    assert!(ctx.try_load_bytes("bytes://workspace/w/b.png").is_err());
    // The page looks different with a picture in it.
    assert_ne!(page.stamp(), stamp);
    // The window lets go of what changed on disk.
    given.remove("bytes://workspace/w/b.png");
    give(&mut given);
    assert_eq!(read.borrow().len(), 3);
}
