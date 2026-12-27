use super::*;
use egui::accesskit::Role;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};

fn press<S>(h: &mut Harness<'_, S>, pos: Pos2, button: PointerButton) {
    h.input_mut().events.push(Event::PointerMoved(pos));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.step();
    }
}

pub(crate) fn right_click<S>(h: &mut Harness<'_, S>, pos: Pos2) {
    press(h, pos, PointerButton::Secondary);
    h.run_steps(3);
}

/// Clicks an entry and leaves the frame that hands it to the field as the last one drawn.
pub(crate) fn choose<S>(h: &mut Harness<'_, S>, label: &str) {
    let pos = entry(h, label).expect("menu entry").0;
    press(h, pos, PointerButton::Primary);
    h.step();
}

pub(crate) fn asked_to_paste<S>(h: &Harness<'_, S>) -> bool {
    h.output()
        .viewport_output
        .values()
        .any(|view| view.commands.contains(&egui::ViewportCommand::RequestPaste))
}

pub(crate) fn empty_clipboard(ctx: &Context) {
    egui_winit::clipboard::capture_requested_text(ctx, || None);
}

fn entry<S>(h: &Harness<'_, S>, label: &str) -> Option<(Pos2, bool)> {
    h.query_all_by_role(Role::Button)
        .find(|node| {
            let name = node.accesskit_node().label().unwrap_or_default();
            name.starts_with(label)
        })
        .map(|node| (node.rect().center(), !node.accesskit_node().is_disabled()))
}

fn copied<S>(h: &Harness<'_, S>) -> Option<String> {
    h.output()
        .platform_output
        .commands
        .iter()
        .find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
}

#[derive(Default)]
struct Dialog {
    text: String,
    password: bool,
    read_only: bool,
    popover: bool,
    closed: bool,
    left: usize,
}

const FIELD: &str = "dialog field";

fn dialog(state: Dialog) -> Harness<'static, Dialog> {
    let mut h = Harness::builder()
        .with_size(egui::vec2(600., 400.))
        .build_state(
            |ctx, state: &mut Dialog| {
                let draw = |ui: &mut Ui, state: &mut Dialog| {
                    let mut fixed = state.text.as_str();
                    let text: &mut dyn egui::TextBuffer = if state.read_only {
                        &mut fixed
                    } else {
                        &mut state.text
                    };
                    let field = ui.add(
                        TextEdit::singleline(text)
                            .id(Id::new(FIELD))
                            .hint_text("wrld")
                            .password(state.password),
                    );
                    state.left += usize::from(field.lost_focus());
                };
                if state.popover {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let button = ui.button("Open");
                        let shown = Popup::menu(&button)
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                            .show(|ui| draw(ui, state));
                        state.closed = shown.is_none();
                    });
                } else {
                    let shown = egui::Modal::new(Id::new("dialog")).show(ctx, |ui| {
                        draw(ui, state);
                        let _ = ui.button("Next field");
                    });
                    state.closed |= shown.should_close();
                }
            },
            state,
        );
    install(&h.ctx);
    h.run_steps(3);
    if h.state().popover {
        h.get_by_label("Open").click();
        h.run_steps(3);
    }
    h
}

fn hello() -> Dialog {
    Dialog {
        text: "hello world".into(),
        ..Default::default()
    }
}

fn select<S>(h: &mut Harness<'_, S>, id: Id, from: usize, to: usize) {
    h.ctx.memory_mut(|m| m.request_focus(id));
    h.run_steps(2);
    let mut edit = TextEdit::load_state(&h.ctx, id).unwrap();
    edit.cursor.set_char_range(Some(CCursorRange::two(
        CCursor::new(from),
        CCursor::new(to),
    )));
    edit.store(&h.ctx, id);
    h.run_steps(2);
}

fn range<S>(h: &Harness<'_, S>, id: Id) -> std::ops::Range<usize> {
    selection(&h.ctx, id).unwrap().as_sorted_char_range()
}

/// Just inside the first character, and past the last one.
fn ends(h: &Harness<'_, Dialog>) -> (Pos2, Pos2) {
    let rect = h.ctx.read_response(Id::new(FIELD)).unwrap().rect;
    (
        rect.left_center() + egui::vec2(8., 0.),
        rect.right_center() - egui::vec2(8., 0.),
    )
}

#[test]
fn a_dialog_field_keeps_its_selection_and_focus_through_every_entry() {
    let id = Id::new(FIELD);
    let mut h = dialog(hello());
    select(&mut h, id, 0, 5);
    let (inside, outside) = ends(&h);

    right_click(&mut h, inside);
    assert_eq!(range(&h, id), 0..5);
    choose(&mut h, "Copy");
    assert_eq!(copied(&h).as_deref(), Some("hello"));
    h.run_steps(2);
    assert_eq!(range(&h, id), 0..5);

    right_click(&mut h, inside);
    choose(&mut h, "Paste");
    assert!(asked_to_paste(&h));
    h.input_mut().events.push(Event::Paste("a\nb".into()));
    h.run_steps(2);
    assert_eq!(h.state().text, "a b world");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert_eq!(h.state().text, "hello world");

    select(&mut h, id, 0, 5);
    right_click(&mut h, inside);
    choose(&mut h, "Cut");
    assert_eq!(copied(&h).as_deref(), Some("hello"));
    assert_eq!(h.state().text, " world");

    right_click(&mut h, outside);
    assert_eq!(range(&h, id), 6..6);
    assert!(!entry(&h, "Cut").unwrap().1 && !entry(&h, "Copy").unwrap().1);
    choose(&mut h, "Select All");
    h.run_steps(2);
    assert_eq!(range(&h, id), 0..6);

    assert!(h.ctx.memory(|m| m.has_focus(id)));
    assert_eq!(h.state().left, 0, "the field never lost its focus");
    assert!(!h.state().closed);
    assert!(entry(&h, "Paste").is_none());
}

/// A syllable is selected only while it is composed, and on macOS a press ends that.
#[test]
fn a_right_click_on_a_syllable_being_composed_selects_nothing() {
    use crate::input_method_tests::{Mac, korean};
    let id = Id::new(FIELD);
    let mut h = dialog(Dialog::default());
    select(&mut h, id, 0, 0);
    let mut mac = Mac::new(&h.ctx);
    mac.types(&mut h, &korean("한"), 1);
    assert_eq!(range(&h, id), 0..1);
    let (inside, _) = ends(&h);
    assert!(mac.adapter.leave_composition(true));
    right_click(&mut h, inside);
    assert!(range(&h, id).is_empty());
    assert_eq!(h.state().text, "한");
}

#[test]
fn dismissing_the_menu_leaves_the_dialog_or_popover_behind_it_open() {
    for popover in [false, true] {
        let id = Id::new(FIELD);
        let mut h = dialog(Dialog { popover, ..hello() });
        assert!(!h.state().closed);
        select(&mut h, id, 0, 5);
        let (inside, _) = ends(&h);
        right_click(&mut h, inside);
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert!(entry(&h, "Paste").is_none());
        right_click(&mut h, inside);
        press(&mut h, egui::pos2(590., 390.), PointerButton::Primary);
        h.run_steps(3);
        assert!(entry(&h, "Paste").is_none());
        right_click(&mut h, inside);
        choose(&mut h, "Copy");
        assert_eq!(copied(&h).as_deref(), Some("hello"));
        h.run_steps(3);
        assert!(!h.state().closed);
        assert!(h.ctx.memory(|m| m.has_focus(id)));
        assert_eq!(range(&h, id), 0..5);
        // The next Escape is the dialog's again.
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert!(h.state().closed);
    }
}

#[test]
fn a_password_never_offers_copy_or_cut_and_read_only_text_never_edits() {
    let id = Id::new(FIELD);
    let mut h = dialog(Dialog {
        password: true,
        ..hello()
    });
    select(&mut h, id, 0, 5);
    let (inside, _) = ends(&h);
    right_click(&mut h, inside);
    assert!(entry(&h, "Cut").is_none() && entry(&h, "Copy").is_none());
    assert!(entry(&h, "Paste").is_some() && entry(&h, "Select All").is_some());

    let mut h = dialog(Dialog {
        read_only: true,
        ..hello()
    });
    select(&mut h, id, 0, 5);
    right_click(&mut h, inside);
    assert!(entry(&h, "Cut").is_none() && entry(&h, "Paste").is_none());
    assert!(entry(&h, "Select All").is_some());
    choose(&mut h, "Copy");
    assert_eq!(copied(&h).as_deref(), Some("hello"));
}

#[test]
fn an_empty_clipboard_disables_paste() {
    let mut h = dialog(hello());
    let (inside, _) = ends(&h);
    right_click(&mut h, inside);
    assert!(entry(&h, "Paste").unwrap().1);
    empty_clipboard(&h.ctx);
    h.run_steps(2);
    assert!(!entry(&h, "Paste").unwrap().1);
}

#[test]
fn shift_f10_opens_the_menu_and_the_arrow_keys_run_it() {
    // One event a frame: the harness's own key press spreads over several.
    fn key(h: &mut Harness<'_, Dialog>, key: Key, modifiers: Modifiers) {
        h.input_mut().events.push(Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });
        h.step();
        h.step();
    }
    let id = Id::new(FIELD);
    let mut h = dialog(hello());
    select(&mut h, id, 0, 5);
    key(&mut h, Key::F10, Modifiers::SHIFT);
    // From Cut, the first entry, to Copy.
    key(&mut h, Key::ArrowDown, Modifiers::NONE);
    key(&mut h, Key::Enter, Modifiers::NONE);
    assert_eq!(copied(&h).as_deref(), Some("hello"));
    key(&mut h, Key::F10, Modifiers::SHIFT);
    // Up from the first entry goes around to Select All.
    key(&mut h, Key::ArrowUp, Modifiers::NONE);
    key(&mut h, Key::Enter, Modifiers::NONE);
    h.run_steps(2);
    assert_eq!(range(&h, id), 0..11);
    assert_eq!(h.state().text, "hello world");
    assert!(h.ctx.memory(|m| m.has_focus(id)));
    assert_eq!(h.state().left, 0);
}

use super::spelling::system::{ASKED, LEARNED};

#[test]
fn a_misspelled_word_offers_guesses_and_the_dictionary_only_from_the_menu() {
    let id = Id::new(FIELD);
    let mut h = dialog(Dialog {
        text: "hello wrld".into(),
        ..Default::default()
    });
    select(&mut h, id, 10, 10);
    h.input_mut().events.push(Event::Text("!".into()));
    h.run_steps(3);
    assert!(ASKED.with_borrow(Vec::is_empty), "typing asked");
    let (inside, _) = ends(&h);
    // A word spelled right has nothing to offer.
    right_click(&mut h, inside);
    assert_eq!(ASKED.take(), ["hello"]);
    assert!(entry(&h, "Add to Dictionary").is_none());
    h.key_press(Key::Escape);
    h.run_steps(3);

    // Between the letters of the second word, with the caret elsewhere before the click.
    select(&mut h, id, 0, 0);
    let wrong = inside + egui::vec2(45., 0.);
    right_click(&mut h, wrong);
    assert_eq!(ASKED.take(), ["wrld"]);
    assert!(entry(&h, "wild").is_some());
    choose(&mut h, "world");
    h.run_steps(2);
    assert_eq!(h.state().text, "hello world!");
    assert_eq!(range(&h, id), 11..11);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert_eq!(h.state().text, "hello wrld!");

    assert!(LEARNED.with_borrow(Vec::is_empty));
    right_click(&mut h, wrong);
    choose(&mut h, "Add to Dictionary");
    h.run_steps(2);
    assert_eq!(LEARNED.take(), ["wrld"]);
    assert_eq!(h.state().text, "hello wrld!");
    assert_eq!(h.state().left, 0);
}

#[test]
fn a_password_a_hint_and_read_only_text_are_never_spelled() {
    for state in [
        Dialog {
            password: true,
            text: "wrld".into(),
            ..Default::default()
        },
        Dialog {
            read_only: true,
            text: "wrld".into(),
            ..Default::default()
        },
        // The empty field shows its hint.
        Dialog::default(),
    ] {
        let mut h = dialog(state);
        let (inside, _) = ends(&h);
        right_click(&mut h, inside);
        assert!(entry(&h, "Select All").is_some());
        assert!(ASKED.take().is_empty());
        assert!(entry(&h, "Format").is_none(), "not a Markdown field");
    }
}

/// A Markdown field, whose own menu holds the shared entries when `own` is set.
fn source(text: &str, own: bool) -> Harness<'static, String> {
    let mut h = Harness::builder()
        .with_size(egui::vec2(700., 700.))
        // Fast enough that egui has not made an undo step of what was just typed.
        .with_step_dt(0.005)
        .build_ui_state(
            move |ui, text: &mut String| {
                let output = TextEdit::multiline(text)
                    .id(Id::new(FIELD))
                    .desired_width(300.)
                    .show(ui);
                drawn(&output, true, false);
                if own {
                    output
                        .response
                        .context_menu(|ui| entries(ui, &output.response));
                }
            },
            text.to_owned(),
        );
    install(&h.ctx);
    h.run_steps(2);
    h
}

#[test]
fn a_format_entry_keeps_the_selection_and_is_undone_in_one_step() {
    let id = Id::new(FIELD);
    for own in [false, true] {
        let mut h = source("hello 세계\nnext", own);
        select(&mut h, id, 6, 8);
        // Typing right before must not be undone with it.
        h.input_mut().events.push(Event::Text("땅".into()));
        h.run_steps(2);
        select(&mut h, id, 6, 7);
        let inside = h.ctx.read_response(id).unwrap().rect.left_top() + egui::vec2(47., 9.);
        right_click(&mut h, inside);
        assert_eq!(range(&h, id), 6..7);
        choose(&mut h, "Format");
        h.run_steps(3);
        choose(&mut h, "Bold");
        h.run_steps(3);
        assert_eq!(h.state(), "hello **땅**\nnext");
        assert_eq!(range(&h, id), 8..9);
        assert!(entry(&h, "Paste").is_none());
        assert!(h.ctx.memory(|m| m.has_focus(id)));
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run_steps(2);
        assert_eq!(h.state(), "hello 땅\nnext");
        assert_eq!(range(&h, id), 6..7);
    }
}

#[test]
fn the_arrow_keys_run_a_submenu_and_an_edit_can_leave_nothing() {
    fn keys(h: &mut Harness<'_, String>, keys: &[Key]) {
        for key in keys {
            h.input_mut().events.push(Event::Key {
                key: *key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: if *key == Key::F10 {
                    Modifiers::SHIFT
                } else {
                    Modifiers::NONE
                },
            });
            h.step();
            h.step();
        }
    }
    let id = Id::new(FIELD);
    let mut h = source("", false);
    select(&mut h, id, 0, 0);
    // Insert, then its last entry.
    keys(
        &mut h,
        &[Key::F10, Key::ArrowDown, Key::ArrowRight, Key::ArrowUp],
    );
    assert!(entry(&h, "Divider").is_some());
    // Back out of the submenu and in again.
    keys(&mut h, &[Key::Escape]);
    assert!(entry(&h, "Divider").is_none() && entry(&h, "Insert").is_some());
    keys(&mut h, &[Key::Enter, Key::ArrowUp, Key::Enter]);
    h.run_steps(2);
    assert_eq!(h.state(), "---\n");

    // Body text of an empty heading removes all there is.
    *h.state_mut() = "# ".into();
    h.run_steps(2);
    select(&mut h, id, 2, 2);
    keys(&mut h, &[Key::F10, Key::ArrowRight]);
    for _ in 0..6 {
        keys(&mut h, &[Key::ArrowDown]);
    }
    keys(&mut h, &[Key::Enter]);
    h.run_steps(2);
    assert_eq!(h.state(), "");
}
