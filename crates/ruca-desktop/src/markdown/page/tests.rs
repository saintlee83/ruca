use crate::markdown;
use eframe::egui::{self, Key, accesskit::Role};
use egui_commonmark::CommonMarkCache;
use egui_kittest::{
    Harness,
    kittest::{AccessKitNode, NodeT, Queryable},
};

fn page(text: &'static str) -> Harness<'static> {
    let mut cache = CommonMarkCache::default();
    let mut h = Harness::builder()
        .with_size(egui::vec2(600.0, 700.0))
        .build_ui(move |ui| markdown::text(ui, &mut cache, text));
    h.run_steps(2);
    h
}

/// The texts painted, from top to bottom, without the breaks between blocks.
fn words(h: &Harness<'_>) -> Vec<(String, egui::Pos2)> {
    let shapes = h.output().shapes.iter();
    let texts = shapes.filter_map(|shape| match &shape.shape {
        egui::Shape::Text(text) if !text.galley.text().trim().is_empty() => {
            Some((text.galley.text().to_owned(), text.pos))
        }
        _ => None,
    });
    texts.collect()
}

fn said(h: &Harness<'_>) -> Vec<String> {
    words(h).into_iter().map(|(text, _)| text).collect()
}

#[test]
fn a_section_opens_and_closes_by_pointer_and_keyboard_and_says_so() {
    let mut h = page(
        "before\n\n<details><summary>More <b>here</b></summary>\n\ninside\n\n\
         <details open>\n\nwithin\n\n</details>\n</details>\n\n\
         <details><summary>Second</summary>other</details>\n\nafter",
    );
    let folded = ["before", "More", "here", "Second", "after"];
    let open = [
        "before", "More", "here", "inside", "Details", "within", "Second", "after",
    ];
    assert_eq!(said(&h), folded);
    let expanded = |h: &Harness<'_>, name: &str| {
        let line = h.get_by_role_and_label(Role::Button, name);
        line.accesskit_node().data().is_expanded()
    };
    assert_eq!(expanded(&h, "More here"), Some(false));
    h.get_by_role_and_label(Role::Button, "More here").click();
    h.run_steps(3);
    assert_eq!(said(&h), open);
    assert_eq!(expanded(&h, "More here"), Some(true));
    assert_eq!(expanded(&h, "Details"), Some(true));
    // The section after it keeps its own state: they are told apart by their number.
    h.get_by_role_and_label(Role::Button, "Second").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(said(&h).len(), open.len() + 1);
    h.get_by_role_and_label(Role::Button, "More here").focus();
    h.run_steps(2);
    h.key_press(Key::Space);
    h.run_steps(3);
    assert_eq!(
        said(&h),
        ["before", "More", "here", "Second", "other", "after"]
    );
}

#[test]
fn sections_stand_in_lists_and_quotes_and_leave_the_rest_in_place() {
    let h = page(
        "- one\n\n  <details open><summary>a</summary>\n\n  - deep\n\n  </details>\n- two\n\n\
         > quoted\n>\n> <details open><summary>b</summary>\n>\n> 1. first\n> 2. second\n>\n> </details>\n\nend",
    );
    let words = words(&h);
    let at = |text: &str| {
        let found = words.iter().find(|(word, _)| word == text);
        found.unwrap_or_else(|| panic!("{text} in {words:?}")).1
    };
    let down = [
        "one", "a", "deep", "two", "quoted", "b", "first", "second", "end",
    ];
    for pair in down.windows(2) {
        assert!(at(pair[0]).y + 8.0 < at(pair[1]).y, "{pair:?} in {words:?}");
    }
    // What a section holds stands further in, and what follows does not.
    assert!(at("deep").x > at("a").x + 10.0);
    assert!((at("two").x - at("one").x).abs() < 1.0);
    assert!(at("first").x > at("b").x + 10.0);
    assert!(at("end").x < at("quoted").x);
}

#[test]
fn every_block_in_a_list_starts_a_line() {
    for text in [
        "1. one\n\n   two\n\n   > three\n\n   four\n2. five",
        "- one\n  > two\n- [ ] three\n\n  four\n- five",
        "- one\n\n  | two |\n  |-|\n  | three |\n\n  four\n- five",
        // HTML can have more than items in a list,
        "<ul>\n\none\n\ntwo\n\n### three\n\nfour\n<li>five</li></ul>",
        "<ul><b>one</b><li>two</li><li>three</li></ul>four\n\nfive",
        // and can leave it open.
        "<table><tr><td><ul><li>one</td></tr></table>\n\n## two\n\nthree\n\n## four\n\nfive",
    ] {
        let words = words(&page(text));
        let at = |text: &str| words.iter().find(|(word, _)| word == text).unwrap().1.y;
        for pair in ["one", "two", "three", "four", "five"].windows(2) {
            assert!(at(pair[0]) + 8.0 < at(pair[1]), "{pair:?} in {words:?}");
        }
    }
}

#[test]
fn raised_and_lowered_text_is_small_and_off_the_line() {
    let h = page("x<sup>up</sup> y<sub>down</sub> z");
    let glyph = |text: &str| {
        let shapes = &h.output().shapes;
        let found = shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == text => {
                let glyph = t.galley.rows[0].glyphs[0];
                Some((t.pos.y + glyph.pos.y, glyph.font_height))
            }
            _ => None,
        });
        found.unwrap()
    };
    // Where they stand, and how tall they are.
    let ((x, tall), (up, small), (down, _)) = (glyph("x"), glyph("up"), glyph("down"));
    assert!(small < tall, "{small} of {tall}");
    assert!(up < x - 1.0, "{up} is not above {x}");
    assert!(down > x + 1.0, "{down} is not below {x}");
}

#[test]
fn a_cell_of_a_table_breaks_its_lines_and_keeps_its_row() {
    let h = page("| a | b |\n|-|-|\n| one<br>two | three |\n| four | five |");
    let words = words(&h);
    let at = |text: &str| words.iter().find(|(word, _)| word == text).unwrap().1;
    assert!((at("one").x - at("two").x).abs() < 0.5);
    assert!(at("one").y + 8.0 < at("two").y);
    assert!(at("two").y + 8.0 < at("four").y);
    assert!(at("three").x > at("one").x + 10.0);
}

#[test]
fn a_form_that_is_being_sent_still_shows_what_stands_for_a_picture() {
    let mut cache = CommonMarkCache::default();
    let text = "![shot](https://a.example/1.png)\n\n<details>\n\ntext\n\n</details>";
    let mut h = Harness::new_ui(move |ui| {
        ui.disable();
        markdown::text(ui, &mut cache, text);
    });
    h.run_steps(2);
    assert_eq!(said(&h), ["shot", "a.example", "Load image", "Details"]);
}

#[test]
fn a_link_says_where_it_leads_whatever_its_text_names() {
    let mut h = page(
        "[https://bank.example](https://xn--bnk-qla.example/a) then [two](https://bänk.example)",
    );
    for (text, url) in [
        ("https://bank.example", "https://xn--bnk-qla.example/a"),
        ("two", "https://xn--bnk-qla.example/"),
    ] {
        assert!(!said(&h).iter().any(|said| said == url));
        h.get_by_role_and_label(Role::Link, text).hover();
        h.run_steps(8);
        assert!(said(&h).iter().any(|said| said == url), "{:?}", said(&h));
        let away = egui::Event::PointerMoved(egui::pos2(300.0, 600.0));
        h.input_mut().events.push(away);
        h.run_steps(4);
    }
}

#[test]
fn a_link_of_a_comment_leads_to_the_web_or_nowhere() {
    let mut h = page(
        "<a href=\"https://x.example/\">web</a> <a href=\"file:///Applications/Calculator.app\">file</a> \
         [script](javascript:alert)",
    );
    for (role, name, url) in [
        (Role::Link, "web", Some("https://x.example/")),
        (Role::Label, "file", None),
        (Role::Label, "script", None),
    ] {
        let same = |node: &AccessKitNode<'_>| {
            node.role() == role && node.label().or(node.value()).as_deref() == Some(name)
        };
        h.get_by(same).click();
        let mut opened = vec![];
        for _ in 0..3 {
            h.step();
            let commands = &h.output().platform_output.commands;
            opened.extend(commands.iter().filter_map(|command| match command {
                egui::OutputCommand::OpenUrl(open) => Some(open.url.clone()),
                _ => None,
            }));
        }
        assert_eq!(opened, url.into_iter().collect::<Vec<_>>(), "{name}");
    }
}
