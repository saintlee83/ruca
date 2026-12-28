use super::*;
use crate::controls::spoken::tests::heard;
use egui::{Event, ImeEvent, Pos2, accesskit::Toggled};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};

#[derive(Default)]
struct Page {
    text: String,
    /// The button is in a dialog, and the dialog was closed.
    dialog: bool,
    closed: bool,
    /// What the picker left of the keys for what is under it.
    left: Vec<Key>,
}

type Window = Harness<'static, Page>;

/// A page or a dialog with the button, and the picker opened with the keys.
fn open(dialog: bool) -> Window {
    let mut h = Harness::new_state(
        |ctx, page: &mut Page| {
            crate::focus::begin(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.button("Under it").clicked();
                if !page.dialog {
                    emoji_picker(ui, &mut page.text);
                }
            });
            if page.dialog && !page.closed {
                let dialog = egui::Modal::new("dialog".into())
                    .show(ctx, |ui| emoji_picker(ui, &mut page.text));
                page.closed = dialog.should_close();
            }
            ctx.input(|i| {
                page.left
                    .extend(i.events.iter().filter_map(|event| match event {
                        Event::Key { key, pressed, .. } => pressed.then_some(*key),
                        _ => None,
                    }));
            });
            crate::focus::finish(ctx, false);
        },
        Page {
            dialog,
            ..Page::default()
        },
    );
    crate::configure_style(&h.ctx);
    show(&mut h);
    h
}

fn show(h: &mut Window) {
    h.get_by_label("Add emoji").focus();
    h.run_steps(2);
    press(h, Key::Enter);
    assert!(is_open(h));
    h.state_mut().left.clear();
}

fn is_open(h: &Window) -> bool {
    h.query_by_label("Search emoji").is_some()
}

fn press(h: &mut Window, key: Key) {
    h.key_press(key);
    h.run_steps(3);
}

fn write(h: &mut Window, text: &str) {
    h.input_mut().events.push(Event::Text(text.into()));
    h.run_steps(3);
}

fn searched(h: &Window) -> String {
    let field = h.get_by_label("Search emoji");
    assert!(field.is_focused(), "the keyboard stays in the search");
    field.accesskit_node().value().unwrap_or_default()
}

/// The marked emoji and where it is.
fn marked(h: &Window) -> Option<(String, Pos2)> {
    let mut nodes = h.root().children_recursive();
    let node = nodes.find(|node| node.accesskit_node().toggled() == Some(Toggled::True))?;
    Some((node.accesskit_node().label()?, node.rect().center()))
}

fn name_of(h: &Window) -> Option<String> {
    marked(h).map(|(name, _)| name)
}

#[test]
fn tab_and_the_arrows_go_through_the_grid_and_enter_takes_the_marked_one() {
    let mut h = open(false);
    // Enter, which opened it, takes nothing, nor does it before there is a mark.
    press(&mut h, Key::Enter);
    assert!(is_open(&h) && h.state().text.is_empty());
    assert_eq!(marked(&h), None);
    let named = |at: usize| emojis::iter().nth(at).unwrap().name();
    press(&mut h, Key::Tab);
    let (first, start) = marked(&h).unwrap();
    assert_eq!(first, named(0));
    press(&mut h, Key::ArrowRight);
    let (second, right) = marked(&h).unwrap();
    assert_eq!(second, named(1));
    assert!(right.y == start.y && right.x > start.x);
    // Straight down, and back up to where it came from.
    press(&mut h, Key::ArrowDown);
    let (_, below) = marked(&h).unwrap();
    assert!(
        below.y > right.y && (below.x - right.x).abs() < 14.,
        "{below}"
    );
    press(&mut h, Key::ArrowUp);
    assert_eq!(name_of(&h).as_deref(), Some(named(1)));
    press(&mut h, Key::ArrowLeft);
    press(&mut h, Key::ArrowLeft);
    assert_eq!(name_of(&h).as_deref(), Some(named(0)), "no further");
    assert_eq!(searched(&h), "");
    // Out of the grid above its first row, and with Shift+Tab.
    press(&mut h, Key::ArrowUp);
    assert_eq!(marked(&h), None);
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Tab);
    assert_eq!(name_of(&h).as_deref(), Some(named(1)));
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(3);
    assert_eq!(marked(&h), None);
    assert!(is_open(&h));
    // The end of the grid is the end.
    press(&mut h, Key::Tab);
    for _ in 0..40 {
        press(&mut h, Key::ArrowDown);
    }
    let last = name_of(&h);
    press(&mut h, Key::ArrowDown);
    assert_eq!(name_of(&h), last);
    for _ in 0..40 {
        press(&mut h, Key::ArrowUp);
    }
    press(&mut h, Key::Tab);
    press(&mut h, Key::ArrowRight);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().text, emojis::iter().nth(1).unwrap().as_str());
    assert!(!is_open(&h));
    assert!(h.state().left.is_empty(), "nothing under it saw the keys");
    // The keyboard is where it was, and the next visit starts over.
    assert!(h.get_by_label("Add emoji").is_focused());
    show(&mut h);
    assert!(searched(&h).is_empty() && marked(&h).is_none());
}

#[test]
fn a_low_window_scrolls_the_grid_after_the_mark_and_keeps_the_search() {
    let mut h = open(false);
    h.set_size(egui::vec2(380.0, 240.0));
    h.run_steps(4);
    let whole = |h: &Window| {
        let field = h.get_by_label("Search emoji").rect();
        assert!(h.ctx.screen_rect().contains_rect(field), "{field:?}");
        field
    };
    whole(&h);
    press(&mut h, Key::Tab);
    for _ in 0..8 {
        press(&mut h, Key::ArrowDown);
    }
    h.run_steps(20);
    let field = whole(&h);
    let (name, at) = marked(&h).unwrap();
    assert_ne!(name, emojis::iter().next().unwrap().name());
    assert!(at.y > field.bottom() && at.y < 230.0, "{name} at {at:?}");
}

#[test]
fn the_grid_is_as_high_as_before_once_the_search_is_empty_again() {
    let mut h = open(false);
    let high = |h: &Window| {
        let field = h.get_by_label("Search emoji").rect();
        let layer = h.ctx.layer_id_at(field.center()).unwrap();
        h.ctx.memory(|m| m.area_rect(layer.id)).unwrap().height()
    };
    let whole = high(&h);
    write(&mut h, "cat");
    assert!(high(&h) < whole / 2.0, "{} of {whole}", high(&h));
    for _ in 0..3 {
        press(&mut h, Key::Backspace);
    }
    assert!(searched(&h).is_empty());
    assert_eq!(high(&h), whole);
}

#[test]
fn typing_goes_on_searching_wherever_the_mark_is() {
    let mut h = open(false);
    press(&mut h, Key::Tab);
    press(&mut h, Key::ArrowRight);
    write(&mut h, "ct");
    // The mark is out of the grid again, where the arrows are the search's.
    press(&mut h, Key::ArrowLeft);
    write(&mut h, "a");
    assert_eq!(searched(&h), "cat");
    // What was found first is marked, so that Enter takes it.
    let found: Vec<_> = emojis::iter()
        .filter(|e| e.name().contains("cat") || e.shortcodes().any(|code| code.contains("cat")))
        .collect();
    assert_eq!(name_of(&h).as_deref(), Some(found[0].name()));
    press(&mut h, Key::Tab);
    assert_eq!(name_of(&h).as_deref(), Some(found[1].name()));
    press(&mut h, Key::ArrowLeft);
    assert_eq!(name_of(&h).as_deref(), Some(found[0].name()));
    press(&mut h, Key::ArrowRight);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().text, found[1].as_str());

    show(&mut h);
    write(&mut h, "no emoji is called so");
    h.get_by_label("No emoji found");
    for key in [Key::Tab, Key::ArrowDown, Key::Enter] {
        press(&mut h, key);
    }
    assert!(is_open(&h));
    assert_eq!(h.state().text, found[1].as_str());
}

#[test]
fn escape_closes_the_picker_and_nothing_under_it() {
    for (dialog, inside) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut h = open(dialog);
        if inside {
            press(&mut h, Key::Tab);
        }
        press(&mut h, Key::Escape);
        assert!(!is_open(&h) && !h.state().closed);
        assert!(h.state().left.is_empty());
        assert!(h.state().text.is_empty());
        assert!(h.get_by_label("Add emoji").is_focused());
        press(&mut h, Key::Escape);
        assert_eq!(h.state().closed, dialog);
    }
}

#[test]
fn keys_that_belong_to_a_syllable_do_nothing_else() {
    let mut h = open(true);
    let composing = |text: &str| Event::Ime(ImeEvent::Preedit(text.into()));
    let events = [Event::Ime(ImeEvent::Enabled), composing("고")];
    h.input_mut().events.extend(events);
    h.run_steps(2);
    for key in [Key::Tab, Key::ArrowDown, Key::Enter, Key::Escape] {
        press(&mut h, key);
        assert!(is_open(&h) && marked(&h).is_none() && h.state().text.is_empty());
    }
    // The key that ends it comes with the text.
    let end = Event::Ime(ImeEvent::Commit("cat".into()));
    h.input_mut().events.push(end);
    press(&mut h, Key::Enter);
    assert!(is_open(&h) && h.state().text.is_empty());
    assert_eq!(searched(&h), "cat");
    press(&mut h, Key::Enter);
    assert!(!is_open(&h) && !h.state().text.is_empty());
}

#[test]
fn the_marked_emoji_is_said_by_its_name() {
    let mut h = open(false);
    assert!(heard(&mut h, 6).is_empty());
    h.key_press(Key::Tab);
    let first = emojis::iter().next().unwrap().name();
    assert_eq!(heard(&mut h, 6), [format!("{first}, 1 of 96")]);
    h.input_mut().events.push(Event::Text("nothing so".into()));
    assert_eq!(heard(&mut h, 6), ["No emoji found"]);
}
