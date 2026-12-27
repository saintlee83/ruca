//! What is said is read from the tree of the window, as the system hands it to a screen reader.
use crate::controls::{PaletteRow, palette, say_loading, say_row};
use eframe::egui::{Id, Key, TextEdit, Ui, accesskit::Live, accesskit::Role};
use egui_kittest::{Harness, kittest::NodeT};

/// What a screen reader says in the next `steps` frames: each live node that comes with a text,
/// or gets another one. One that only turns live is said by macOS and Windows, but not by Linux.
pub(crate) fn heard<S>(h: &mut Harness<'_, S>, steps: usize) -> Vec<String> {
    let shown = |h: &Harness<'_, S>| {
        let nodes = h.root().children_recursive().map(|node| {
            let node = node.accesskit_node();
            let speaks = !node.is_hidden() && node.role() != Role::TextRun;
            let text = node.value().filter(|text| speaks && !text.is_empty())?;
            Some(((node.id(), text), node.live() != Live::Off))
        });
        nodes.flatten().collect::<Vec<_>>()
    };
    let (mut before, mut heard) = (shown(h), vec![]);
    for _ in 0..steps {
        h.step();
        let now = shown(h);
        let new = now
            .iter()
            .filter(|(said, live)| *live && !before.iter().any(|(shown, _)| shown == said));
        heard.extend(new.map(|((_, text), _)| text.clone()));
        before = now;
    }
    heard
}

struct List {
    row: &'static str,
    at: usize,
    count: usize,
    shown: bool,
}

#[test]
fn the_marked_row_is_said_once_and_again_only_as_the_mark_moves() {
    // Once with each frame laid out twice.
    for twice in [false, true] {
        let mut h = Harness::new_ui_state(
            move |ui, list: &mut List| {
                if twice && ui.ctx().current_pass_index() == 0 {
                    ui.ctx().request_discard("a test");
                }
                if list.shown {
                    say_row(ui, Id::new("list"), list.row, list.at, list.count);
                }
            },
            List {
                row: "one",
                at: 0,
                count: 9,
                shown: false,
            },
        );
        h.state_mut().shown = true;
        assert_eq!(heard(&mut h, 8), ["one, 1 of 9"]);
        // Letters are typed, and fewer rows are left below it.
        for count in [7, 5, 6] {
            h.state_mut().count = count;
            assert!(heard(&mut h, 4).is_empty());
        }
        // The mark goes past a row faster than it can be read out.
        (h.state_mut().row, h.state_mut().at) = ("two", 1);
        assert!(heard(&mut h, 1).is_empty());
        (h.state_mut().row, h.state_mut().at) = ("three", 2);
        assert_eq!(heard(&mut h, 8), ["three, 3 of 6"]);
        // Two rows can be called the same.
        h.state_mut().at = 3;
        assert_eq!(heard(&mut h, 8), ["three, 4 of 6"]);
        // The list opens anew at the same row.
        h.state_mut().shown = false;
        assert!(heard(&mut h, 2).is_empty());
        h.state_mut().shown = true;
        assert_eq!(heard(&mut h, 8), ["three, 4 of 6"]);
    }
}

struct Wait {
    loading: bool,
    end: &'static str,
    shown: bool,
}

#[test]
fn a_wait_is_said_once_with_its_end_and_a_short_one_not_at_all() {
    let mut h = Harness::new_ui_state(
        |ui, wait: &mut Wait| {
            if wait.shown {
                let loading = wait.loading.then_some("Loading items");
                say_loading(ui, Id::new("items"), loading, wait.end);
            }
        },
        Wait {
            loading: false,
            end: "Two items",
            shown: true,
        },
    );
    assert!(heard(&mut h, 6).is_empty(), "nothing was waited for");
    h.state_mut().loading = true;
    assert!(heard(&mut h, 2).is_empty());
    h.state_mut().loading = false;
    assert!(heard(&mut h, 6).is_empty(), "it was over at once");
    for end in ["Three items", "Three items", "Could not load the items"] {
        h.state_mut().loading = true;
        assert_eq!(heard(&mut h, 30), ["Loading items"]);
        (h.state_mut().loading, h.state_mut().end) = (false, end);
        assert_eq!(heard(&mut h, 30), [end]);
    }
    h.state_mut().end = "Four items";
    assert!(heard(&mut h, 6).is_empty(), "nobody waits any more");
    // It ends out of view, and another list is there when it is back.
    h.state_mut().loading = true;
    assert_eq!(heard(&mut h, 6), ["Loading items"]);
    h.state_mut().shown = false;
    assert!(heard(&mut h, 2).is_empty());
    (h.state_mut().loading, h.state_mut().shown) = (false, true);
    assert!(heard(&mut h, 6).is_empty());
}

#[derive(Default)]
struct Palette {
    query: String,
    loading: bool,
    rows: &'static [(&'static str, &'static str)],
}

#[test]
fn a_palette_says_its_marked_row_what_it_waits_for_and_that_nothing_was_found() {
    let mut h = Harness::new_state(
        |ctx, s: &mut Palette| {
            let rows = s.rows;
            let field = |ui: &mut Ui, field: TextEdit<'_>| ui.add(field);
            let loading = Some(s.loading);
            palette(
                ctx,
                "p",
                "",
                "No matches",
                loading,
                &mut s.query,
                field,
                |_| {
                    let rows = rows.iter();
                    rows.map(|(title, detail)| PaletteRow::new(*title, *detail))
                        .collect()
                },
            );
        },
        Palette::default(),
    );
    heard(&mut h, 4);
    h.state_mut().loading = true;
    assert_eq!(heard(&mut h, 30), ["Loading search results"]);
    h.state_mut().loading = false;
    assert_eq!(heard(&mut h, 8), ["No matches"]);
    h.state_mut().rows = &[("one", "in src"), ("two", ""), ("three", "")];
    assert_eq!(heard(&mut h, 8), ["one, in src, 1 of 3"]);
    h.key_press(Key::ArrowDown);
    assert_eq!(heard(&mut h, 8), ["two, 2 of 3"]);
    h.key_press(Key::ArrowDown);
    h.key_press(Key::ArrowDown);
    assert_eq!(heard(&mut h, 8), ["one, in src, 1 of 3"]);
}
