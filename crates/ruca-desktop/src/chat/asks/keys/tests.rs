//! Cards answered with the keys, and all that must not answer them.
use super::{
    super::tests::{Fixture, Window, says, until, write},
    Keys, Place,
};
use crate::chat::{Chat, Provider};
use eframe::egui::{self, Event, Id, ImeEvent, Key, Modifiers, PointerButton, Pos2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_sessions::chat::asks::Answer;
use serde_json::json;
use std::{io, path::Path};

const FIELD: &str = "Type your answer";
const INSTEAD: &str = "Or tell Claude what to do instead…";

fn focused<S>(h: &Harness<'_, S>) -> String {
    let node = h.root().children_recursive().find(|n| n.is_focused());
    node.and_then(|n| n.accesskit_node().label())
        .unwrap_or_default()
}

fn writing(h: &Window) -> bool {
    let field = h.state().composer_input;
    field.is_some() && h.ctx.memory(|m| m.focused()) == field
}

fn key(h: &mut Window, key: Key) {
    h.key_press(key);
    h.run_steps(3);
}

/// A window with the card that says `title`, which has the keyboard.
fn at_card(f: &Fixture, root: &Path, title: &str) -> Window {
    let mut h = f.window(root);
    until(&mut h, title, |h| says(h, title));
    h.run_steps(10);
    assert_eq!(focused(&h), title);
    h
}

/// Short frames, for what happens within half a second.
fn quick(f: &Fixture, root: &Path, title: &str) -> Window {
    let mut h = f.window_of(root, 0.04);
    until(&mut h, title, |h| focused(h) == title);
    h
}

fn rest(h: &mut Window) {
    h.run_steps(20);
}

/// Types as a keyboard does, each character in a frame of its own.
fn types(h: &mut Window, text: &str) {
    for c in text.chars() {
        let key = match c {
            '\n' => Some(Key::Enter),
            '\t' => Some(Key::Tab),
            ' ' => Some(Key::Space),
            c => Key::from_name(&c.to_uppercase().to_string()),
        };
        send(h, key, Modifiers::NONE, c);
        h.step();
    }
}

fn send(h: &mut Window, key: Option<Key>, modifiers: Modifiers, c: char) {
    let events = &mut h.input_mut().events;
    for pressed in [true, false] {
        events.extend(key.map(|key| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        }));
    }
    if !c.is_control() {
        events.push(Event::Text(c.into()));
    }
}

fn click(h: &mut Window, at: Pos2) {
    h.input_mut().events.push(Event::PointerMoved(at));
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    h.step();
}

fn stays(h: &mut Window, f: &Fixture, item: &str) {
    h.run_steps(4);
    assert!(h.state().asks.work.is_none());
    assert_eq!(f.answer(item), None);
}

#[test]
fn a_card_takes_the_keyboard_from_nobody() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let mut h = f.window(root.path());
    h.state_mut().focus_composer = true;
    h.run_steps(4);
    assert!(writing(&h));
    let asked = json!({"questions":[{"question":"Why?","options":[{"label":"A"},{"label":"B"}]}]});
    let item = f.ask("AskUserQuestion", asked.clone());
    until(&mut h, "the card", |h| says(h, "Why?"));
    h.run_steps(10);
    assert!(writing(&h) && says(&h, "Shift+Tab in the message box brings the keyboard here"));
    key(&mut h, Key::Num1);
    key(&mut h, Key::Enter);
    stays(&mut h, &f, &item);
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(3);
    assert_eq!(focused(&h), "Why?");

    // Nor from a clicked row of the explorer, which has the keys without the focus. The card comes
    // after the window, whose first frames run before the claim.
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let mut h = f.window(root.path());
    f.ask("AskUserQuestion", asked);
    let claimed = |h: &Window| {
        crate::focus::claim(&h.ctx);
        says(h, "Why?")
    };
    until(&mut h, "the card", claimed);
    for _ in 0..10 {
        assert!(claimed(&h));
        h.step();
    }
    assert!(h.ctx.memory(|m| m.focused()).is_none());
    h.run_steps(10);
    assert_eq!(focused(&h), "Why?");
    // It is offered once, and then left to the user.
    h.ctx.memory_mut(|m| m.stop_text_input());
    h.run_steps(10);
    assert_eq!(focused(&h), "");
    Ok(())
}

#[test]
fn the_keys_choose_and_the_last_choice_sends() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let mut h = f.window(root.path());
    h.key_down(Key::Num1);
    h.run_steps(3);
    let item = f.ask(
        "AskUserQuestion",
        json!({"questions":[
            {"question":"Which color?","options":[{"label":"Red"},{"label":"Blue"}]},
            {"question":"Which parts?","multiSelect":true,"options":[{"label":"Code"},{"label":"Tests"}]},
            {"question":"Which plan?","options":[{"label":"Short","preview":"1"},{"label":"Long"}]},
            {"question":"Why?","options":[{"label":"Speed"},{"label":"Size"}]}]}),
    );
    until(&mut h, "the card", |h| says(h, "Which color?"));
    h.run_steps(10);
    // A key held since before, one with Command and one that is no choice do nothing.
    h.key_down(Key::Num1);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Num2);
    h.key_press(Key::Num3);
    h.run_steps(3);
    h.key_up(Key::Num1);
    h.run_steps(2);
    assert_eq!(focused(&h), "Question 1 of 4: Which color?");
    key(&mut h, Key::Num2);
    // A single choice goes on, several do not.
    assert_eq!(focused(&h), "Question 2 of 4: Which parts?");
    assert!(says(&h, "Question 2 of 4: Which parts?"));
    key(&mut h, Key::Num2);
    assert!(says(&h, "Tests, chosen"));
    key(&mut h, Key::Num2);
    assert!(says(&h, "Tests, not chosen"));
    // Without an answer Enter does not go on, but the arrow does.
    key(&mut h, Key::Enter);
    assert!(says(&h, "Question 2 of 4"));
    key(&mut h, Key::ArrowRight);
    assert!(says(&h, "Question 3 of 4"));
    key(&mut h, Key::ArrowLeft);
    key(&mut h, Key::ArrowDown);
    assert_eq!(focused(&h), "Code");
    key(&mut h, Key::Enter);
    key(&mut h, Key::ArrowDown);
    key(&mut h, Key::Space);
    key(&mut h, Key::ArrowDown);
    assert_eq!(focused(&h), FIELD);
    key(&mut h, Key::Enter);

    // Choices with previews wait for Enter, and one can be taken back.
    assert_eq!(focused(&h), "Question 3 of 4: Which plan?");
    key(&mut h, Key::Num1);
    key(&mut h, Key::Num1);
    assert!(says(&h, "Short, not chosen"));
    key(&mut h, Key::ArrowUp);
    key(&mut h, Key::ArrowUp);
    assert_eq!(focused(&h), "Long");
    key(&mut h, Key::Enter);
    assert!(says(&h, "Question 3 of 4"));
    key(&mut h, Key::Enter);

    assert_eq!(focused(&h), "Question 4 of 4: Why?");
    key(&mut h, Key::Num1);
    until(&mut h, "the answer", |_| f.answer(&item).is_some());
    let picked = |options: &[usize]| json!({"options":options,"other":""});
    assert_eq!(
        f.answer(&item).unwrap()["picked"],
        json!([picked(&[1]), picked(&[0, 1]), picked(&[1]), picked(&[0])])
    );
    // The message box has the keyboard once no card follows.
    until(&mut h, "the message box", writing);
    Ok(())
}

#[test]
fn nothing_is_allowed_before_the_user_moved_to_the_button() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let first = f.ask("Bash", json!({"command":"ls"}));
    let second = f.ask("Write", json!({"file_path":"/work/a.md","content":"hi"}));
    let mut h = at_card(&f, root.path(), "Allow Bash?");
    h.state_mut().add_to_composer("My draft");
    for pressed in [Key::Enter, Key::Space, Key::Num1, Key::Y] {
        key(&mut h, pressed);
    }
    stays(&mut h, &f, &first);

    // Held since before the button had the keyboard, or with Shift.
    h.key_down(Key::Enter);
    h.run_steps(2);
    key(&mut h, Key::Tab);
    assert_eq!(focused(&h), "Allow");
    h.key_down(Key::Enter);
    h.run_steps(2);
    h.key_up(Key::Enter);
    h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
    stays(&mut h, &f, &first);

    // Left there by something that went away, and not by the user.
    let allow = h.ctx.memory(|m| m.focused()).unwrap();
    h.ctx.memory_mut(|m| m.stop_text_input());
    h.run_steps(5);
    h.ctx.memory_mut(|m| m.request_focus(allow));
    h.step();
    key(&mut h, Key::Enter);
    assert_eq!(focused(&h), "Allow Bash?");
    stays(&mut h, &f, &first);

    // The second Enter falls on the next card, which has the keyboard now.
    key(&mut h, Key::Tab);
    key(&mut h, Key::Enter);
    until(&mut h, "the next card", |h| says(h, "Allow Write?"));
    assert_eq!(f.answer(&first), Some(json!("once")));
    key(&mut h, Key::Enter);
    key(&mut h, Key::Enter);
    assert_eq!(focused(&h), "Allow Write?");
    stays(&mut h, &f, &second);

    // It comes back into view: a key meant for what was there does nothing.
    key(&mut h, Key::Tab);
    h.state_mut().asks.keys.frame = Some(0);
    key(&mut h, Key::Enter);
    stays(&mut h, &f, &second);

    write(&mut h, INSTEAD, "");
    key(&mut h, Key::Enter);
    stays(&mut h, &f, &second);
    write(&mut h, INSTEAD, "Use the wiki");
    h.key_down(Key::Enter);
    until(&mut h, "the answer", |_| f.answer(&second).is_some());
    assert_eq!(f.answer(&second), Some(json!({"deny":"Use the wiki"})));
    // While Enter is held, the message box would send what is written in it.
    until(&mut h, "the card to go", |h| !says(h, "Allow Write?"));
    h.run_steps(6);
    assert!(!writing(&h));
    h.key_up(Key::Enter);
    until(&mut h, "the message box", writing);
    assert_eq!(h.state().composer(), "My draft");
    Ok(())
}

#[test]
fn words_are_for_the_message_box_and_never_for_a_button() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let item = f.ask("Bash", json!({"command":"ls"}));
    let mut h = quick(&f, root.path(), "Allow Bash?");
    // The rest of a command for a terminal, begun before the card had the keyboard.
    types(&mut h, "argo test --workspace\t\n ");
    assert_eq!(focused(&h), "Allow Bash?");
    stays(&mut h, &f, &item);
    assert_eq!(h.state().composer(), "");

    rest(&mut h);
    types(&mut h, "\t");
    assert_eq!(focused(&h), "Allow");
    types(&mut h, "yes please");
    stays(&mut h, &f, &item);
    assert!(writing(&h));
    assert_eq!(h.state().composer(), "yes please");

    // An Enter that comes in the same frame does not send the draft.
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    rest(&mut h);
    assert_eq!(focused(&h), "Allow Bash?");
    send(&mut h, Some(Key::Num2), Modifiers::SHIFT, '@');
    send(&mut h, Some(Key::Enter), Modifiers::NONE, '\n');
    rest(&mut h);
    stays(&mut h, &f, &item);
    assert_eq!(h.state().composer(), "yes please@");
    Ok(())
}

#[test]
fn a_sentence_typed_beside_a_card_waits_in_the_message_box() -> io::Result<()> {
    let sentence = "yes, go on with the 2 files please";
    let root = tempfile::tempdir()?;
    for fresh in [true, false] {
        let f = Fixture::new(root.path())?;
        let mut h = f.window_of(root.path(), 0.04);
        rest(&mut h);
        let item = f.ask("Bash", json!({"command":"ls"}));
        h.state_mut().updated = None;
        // Begun before the card could take the keyboard, or later.
        until(&mut h, "the card", |h| says(h, "Allow Bash?"));
        if !fresh {
            until(&mut h, "its focus", |h| focused(h) == "Allow Bash?");
            h.ctx.memory_mut(|m| m.stop_text_input());
            rest(&mut h);
        }
        assert_eq!(focused(&h), "");
        types(&mut h, sentence);
        types(&mut h, "\n");
        rest(&mut h);
        stays(&mut h, &f, &item);
        assert!(writing(&h));
        assert_eq!(h.state().composer(), sentence);
        let queue = |f: &Fixture| f.sessions.chats()?.queue_list(f.id);
        assert!(queue(&f)?.is_empty());
        // Once the user has seen where it went, Enter sends it.
        types(&mut h, "\n");
        until(&mut h, "the message", |h| h.state().composer().is_empty());
        assert_eq!(queue(&f)?[0].prompt, sentence);
        assert_eq!(f.answer(&item), None);
    }
    Ok(())
}

#[test]
fn the_rest_of_an_answer_is_not_for_the_message_box_before_a_pause() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let asked = json!({"questions":[{"question":"Why?","options":[]}]});
    let first = f.ask("AskUserQuestion", asked);
    let mut h = quick(&f, root.path(), FIELD);
    write(&mut h, FIELD, "So");
    let chats = f.sessions.chats()?;
    assert!(chats.answer_ask(f.id, first.parse().unwrap(), &Answer::Dismiss)?);
    h.state_mut().updated = None;
    while h.state().asks.waiting() {
        types(&mut h, "a");
    }
    types(&mut h, "nd so on");
    // The next card comes while it is still typed.
    let second = f.ask("Bash", json!({"command":"ls"}));
    h.state_mut().updated = None;
    while !h.state().asks.waiting() {
        types(&mut h, "a");
    }
    types(&mut h, "nd on, to the end\n");
    stays(&mut h, &f, &second);
    assert_eq!(h.state().composer(), "");
    assert_eq!(focused(&h), "Allow Bash?");

    assert!(chats.answer_ask(f.id, second.parse().unwrap(), &Answer::Deny(None))?);
    h.state_mut().updated = None;
    until(&mut h, "the end", |h| !h.state().asks.waiting());
    rest(&mut h);
    types(&mut h, "Now");
    assert_eq!(h.state().composer(), "Now");
    Ok(())
}

#[test]
fn a_button_does_not_get_the_keyboard_unseen() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let item = f.ask("Bash", json!({"command":"ls"}));
    let mut h = quick(&f, root.path(), "Allow Bash?");
    // The card has just come.
    types(&mut h, "\t");
    rest(&mut h);
    assert_eq!(focused(&h), "Allow Bash?");
    types(&mut h, "\n");
    stays(&mut h, &f, &item);

    // The user comes back to the window, on time or later.
    for wait in [0, 20] {
        rest(&mut h);
        types(&mut h, "\t");
        assert_eq!(focused(&h), "Allow");
        h.input_mut().events.push(Event::WindowFocused(true));
        h.run_steps(1 + wait);
        assert_eq!(focused(&h), "Allow Bash?");
        types(&mut h, "\n");
        stays(&mut h, &f, &item);
    }
    write(&mut h, INSTEAD, "No");
    h.input_mut().events.push(Event::WindowFocused(true));
    types(&mut h, "\n");
    rest(&mut h);
    stays(&mut h, &f, &item);
    types(&mut h, "\n");
    until(&mut h, "the answer", |_| f.answer(&item).is_some());
    assert_eq!(f.answer(&item), Some(json!({"deny":"No"})));
    Ok(())
}

#[test]
fn what_is_written_in_a_field_goes_nowhere_else_when_its_card_ends() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let first = f.ask("Bash", json!({"command":"ls"}));
    let asked = json!({"questions":[{"question":"Why?","options":[]}]});
    let second = f.ask("AskUserQuestion", asked);
    let mut h = quick(&f, root.path(), "Allow Bash?");
    h.state_mut().add_to_composer("My draft");
    let ends = |h: &mut Window, item: &str, answer: Answer, next: bool| -> io::Result<()> {
        let chats = f.sessions.chats()?;
        assert!(chats.answer_ask(f.id, item.parse().unwrap(), &answer)?);
        h.state_mut().updated = None;
        while h
            .state()
            .asks
            .card
            .as_ref()
            .map(|card| card.item.to_string())
            != next.then(|| second.clone())
        {
            types(h, "a");
        }
        types(h, " nd so on, to the end\n");
        rest(h);
        assert_eq!(h.state().composer(), "My draft");
        assert!(!writing(h));
        Ok(())
    };
    write(&mut h, INSTEAD, "Use the wiki");
    ends(&mut h, &first, Answer::Deny(None), true)?;
    stays(&mut h, &f, &second);
    let field = h.get_by_label(FIELD).accesskit_node().value();
    assert_eq!(field.unwrap_or_default(), "");

    write(&mut h, FIELD, "So");
    ends(&mut h, &second, Answer::Dismiss, false)?;
    Ok(())
}

#[test]
fn a_second_enter_does_not_skip_the_next_question() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let item = f.ask(
        "AskUserQuestion",
        json!({"questions":[
            {"question":"Which?","options":[{"label":"A"},{"label":"B"}]},
            {"question":"Why?","options":[]},
            {"question":"How?","options":[]}]}),
    );
    let mut h = quick(&f, root.path(), "Question 1 of 3: Which?");
    rest(&mut h);
    // Enter to confirm a choice that has moved on by itself.
    types(&mut h, "1");
    while !says(&h, "Question 2 of 3: Why?") {
        h.step();
    }
    types(&mut h, "\n");
    h.run_steps(4);
    assert!(says(&h, "Question 2 of 3: Why?"));
    types(&mut h, "So\n\n");
    h.run_steps(4);
    assert!(says(&h, "Question 3 of 3: How?"));
    stays(&mut h, &f, &item);
    // Whoever writes fast is not held up.
    types(&mut h, "Now\n");
    until(&mut h, "the answer", |_| f.answer(&item).is_some());
    assert_eq!(
        f.answer(&item).unwrap()["picked"],
        json!([{"options":[0],"other":""},{"options":[],"other":"So"},{"options":[],"other":"Now"}])
    );
    Ok(())
}

#[test]
fn escape_keeps_a_choice_from_being_sent() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let asked = json!({"questions":[{"question":"Why?","options":[{"label":"A"},{"label":"B"}]}]});
    let item = f.ask("AskUserQuestion", asked);
    let mut h = quick(&f, root.path(), "Why?");
    rest(&mut h);
    types(&mut h, "1");
    assert!(says(&h, "A, chosen"));
    send(&mut h, Some(Key::Escape), Modifiers::NONE, '\u{1b}');
    rest(&mut h);
    assert!(writing(&h));
    stays(&mut h, &f, &item);
    Ok(())
}

/// A card and the message box below it.
struct Stage {
    keys: Keys,
    card: bool,
    active: bool,
    menu: bool,
    text: String,
}

#[test]
fn the_message_box_gets_the_keyboard_only_where_the_user_is() {
    let (scope, field) = (Id::new("pane"), Id::new("message"));
    for (active, menu, text) in [
        (true, false, ""),
        (true, false, "h"),
        (false, false, ""),
        (true, true, ""),
    ] {
        let stage = Stage {
            keys: Keys::default(),
            card: true,
            active: true,
            menu: false,
            text: String::new(),
        };
        let mut h = Harness::builder().with_step_dt(0.1).build_ui_state(
            |ui, s: &mut Stage| {
                let place = Place {
                    scope,
                    active: s.active,
                    field: Some(field),
                    begun: false,
                };
                if s.card {
                    s.keys
                        .begin(ui, &place, (s.keys.stop.is_none(), None), true);
                    s.keys.end(ui, ui.min_rect(), 0, false);
                } else {
                    s.keys.over(ui, &place);
                }
                if s.menu {
                    let at = egui::pos2(9., 9.);
                    egui::Popup::new(Id::new("menu"), ui.ctx().clone(), at, ui.layer_id())
                        .open_memory(egui::SetOpenCommand::Bool(true))
                        .show(|ui| ui.button("Copy"));
                }
                ui.add(egui::TextEdit::singleline(&mut s.text).id(field));
            },
            stage,
        );
        h.run_steps(10);
        assert!(h.state().keys.held());
        let s = h.state_mut();
        (s.card, s.active, s.menu) = (false, active, menu);
        h.step();
        // Nothing written is lost, though the box waits half a second for a second Enter.
        if !text.is_empty() {
            h.input_mut().events.push(Event::Text(text.into()));
        }
        h.step();
        assert_eq!(h.state().text, text);
        h.run_steps(10);
        let writes = h.ctx.memory(|m| m.has_focus(field));
        assert_eq!(writes, active && !menu, "{active} {menu}");
    }
}

#[test]
fn escape_goes_to_the_message_box_and_does_not_stop_the_turn() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let item = f.ask("Bash", json!({"command":"ls"}));
    let mut h = at_card(&f, root.path(), "Allow Bash?");
    for field in [false, true] {
        if field {
            write(&mut h, INSTEAD, "No");
        }
        key(&mut h, Key::Escape);
        assert!(writing(&h));
        stays(&mut h, &f, &item);
        let state = f.db.query_row("SELECT state FROM turns", [], |r| r.get(0));
        assert_eq!(state, Ok("running".to_owned()));
    }
    assert!(h.get_by_label(INSTEAD).accesskit_node().value().unwrap() == "No");
    Ok(())
}

#[test]
fn a_field_keeps_its_digits_and_an_input_method_its_enter() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let asked = json!({"questions":[{"question":"왜?","options":[{"label":"A"},{"label":"B"}]}]});
    let item = f.ask("AskUserQuestion", asked);
    let mut h = at_card(&f, root.path(), "왜?");
    let ime = |h: &mut Window, event| {
        h.input_mut().events.push(Event::Ime(event));
    };
    // Whatever comes with a composition is not for the card.
    ime(&mut h, ImeEvent::Preedit("1".into()));
    key(&mut h, Key::Num1);
    stays(&mut h, &f, &item);
    write(&mut h, FIELD, "2 ");
    key(&mut h, Key::Num2);
    ime(&mut h, ImeEvent::Enabled);
    ime(&mut h, ImeEvent::Preedit("그".into()));
    h.run_steps(2);
    key(&mut h, Key::Enter);
    key(&mut h, Key::ArrowDown);
    assert_eq!(focused(&h), FIELD);
    ime(&mut h, ImeEvent::Commit("그".into()));
    key(&mut h, Key::Enter);
    stays(&mut h, &f, &item);
    key(&mut h, Key::Enter);
    until(&mut h, "the answer", |_| f.answer(&item).is_some());
    assert_eq!(
        f.answer(&item).unwrap()["picked"],
        json!([{"options":[],"other":"2 그"}])
    );
    Ok(())
}

#[test]
fn a_double_click_answers_one_question_only() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let question = |text: &str, many: bool| {
        json!({"question":text,"multiSelect":many,
        "options":[{"label":"A"},{"label":"B"}]})
    };
    let first = question("First?", false);
    let asked = json!({"questions":[first,question("Then?", false),question("Last?", true)]});
    let item = f.ask("AskUserQuestion", asked);
    let mut h = f.window_of(root.path(), 0.04);
    until(&mut h, "the card", |h| says(h, "First?"));
    h.run_steps(20);
    let drafts = |h: &Window| {
        let card = h.state().asks.card.as_ref().unwrap();
        let options = card.drafts.iter().map(|draft| draft.options.clone());
        (card.page, options.collect::<Vec<_>>())
    };
    // Both clicks in the time that the choice is seen.
    let at = h.get_by_label("A").rect().center();
    click(&mut h, at);
    click(&mut h, at);
    h.run_steps(20);
    assert_eq!(drafts(&h), (1, vec![vec![0], vec![], vec![]]));
    // The second one after the next question has come.
    click(&mut h, at);
    while !says(&h, "Last?") {
        h.step();
    }
    assert!(h.get_by_label("A").rect().contains(at));
    click(&mut h, at);
    h.run_steps(20);
    assert_eq!(drafts(&h), (2, vec![vec![0], vec![0], vec![]]));
    stays(&mut h, &f, &item);
    // Two quick clicks on two boxes are none. They have brought the keyboard.
    for label in ["A", "B"] {
        let at = h.get_by_label(label).rect().center();
        click(&mut h, at);
    }
    key(&mut h, Key::Enter);
    until(&mut h, "the answer", |_| f.answer(&item).is_some());
    let picked = |options: &[usize]| json!({"options":options,"other":""});
    assert_eq!(
        f.answer(&item).unwrap()["picked"],
        json!([picked(&[0]), picked(&[0]), picked(&[0, 1])])
    );
    Ok(())
}

#[test]
fn a_late_click_does_not_dismiss_the_next_question() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let question = |text| json!({"question":text,"options":[{"label":"A"},{"label":"B"}]});
    let asked = json!({"questions":[question("First?"),question("Then?")]});
    let item = f.ask("AskUserQuestion", asked);
    let mut h = quick(&f, root.path(), "Question 1 of 2: First?");
    rest(&mut h);
    for label in ["Other", "Dismiss"] {
        let at = h.get_by_label("A").rect().center();
        click(&mut h, at);
        while !says(&h, "Question 2 of 2: Then?") {
            h.step();
        }
        h.step();
        let at = h.get_by_label(label).rect().center();
        click(&mut h, at);
        stays(&mut h, &f, &item);
        let card = h.state().asks.card.as_ref().unwrap();
        assert!(!card.drafts[1].typed);
        rest(&mut h);
        if label == "Other" {
            h.get_by_label("Back").click();
            rest(&mut h);
            // Takes the choice back.
            h.get_by_label("A").click();
            rest(&mut h);
        }
    }
    h.get_by_label("Dismiss").click();
    until(&mut h, "the answer", |_| f.answer(&item).is_some());
    Ok(())
}

#[test]
fn of_two_chats_side_by_side_only_the_one_with_the_keyboard_answers() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let folders = [root.path().join("a"), root.path().join("b")];
    folders.iter().try_for_each(std::fs::create_dir)?;
    let chats = [Fixture::new(&folders[0])?, Fixture::new(&folders[1])?];
    let asked = json!({"questions":[{"question":"Why?","options":[{"label":"A"},{"label":"B"}]}]});
    let items = [0, 1].map(|n| chats[n].ask("AskUserQuestion", asked.clone()));
    let panes = [0, 1].map(|n| {
        let mut chat = Chat::of(chats[n].id);
        chat.providers = Some(vec![Provider::Claude]);
        (chat, chats[n].sessions.clone(), folders[n].clone())
    });
    let mut h = Harness::builder()
        .with_size(egui::vec2(1500., 860.))
        .build_ui_state(
            |ui, panes| {
                crate::focus::begin(ui.ctx());
                ui.columns(2, |sides| {
                    for (ui, (chat, sessions, cwd)) in sides.iter_mut().zip(panes) {
                        chat.show(ui, sessions, cwd, &mut "comfortable".to_owned(), None);
                    }
                });
                crate::focus::finish(ui.ctx(), false);
            },
            panes,
        );
    h.run_steps(16);
    let holds =
        |h: &Harness<'_, [(Chat, _, _); 2]>| [0, 1].map(|n: usize| h.state()[n].0.asks.keys.held());
    let held = holds(&h);
    assert!(held[0] != held[1], "{held:?}");
    let at = held.iter().position(|held| *held).unwrap();
    h.key_press(Key::Num2);
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        h.step();
    }
    let answer = chats[at].answer(&items[at]).unwrap();
    assert_eq!(answer["picked"], json!([{"options":[1],"other":""}]));
    assert_eq!(chats[1 - at].answer(&items[1 - at]), None);
    Ok(())
}

#[test]
fn enter_goes_through_the_fields_of_a_form() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let item = f.codex(json!({"method":"mcpServer/elicitation/request","params":{
        "threadId":"t","turnId":"u","serverName":"docs","_meta":null,
        "mode":"form","message":"Tell me","requestedSchema":{
        "type":"object","required":["a"],"properties":{
            "a":{"type":"string","title":"Name"},
            "b":{"type":"string","enum":["r","g"]},
            "c":{"type":"string","title":"Place"}}}}}));
    let mut h = at_card(&f, root.path(), "The MCP server docs asks for your answer");
    write(&mut h, "Name, required", "Al");
    // The second one of a double press does not pick what comes next.
    for _ in 0..2 {
        send(&mut h, Some(Key::Enter), Modifiers::NONE, '\n');
        h.step();
    }
    assert_eq!(focused(&h), "r");
    stays(&mut h, &f, &item);
    write(&mut h, "Place, optional", "Oslo");
    key(&mut h, Key::Enter);
    until(&mut h, "the answer", |_| f.answer(&item).is_some());
    assert_eq!(
        f.answer(&item).unwrap()["filled"],
        json!([{"typed":"Al"},{"picked":[]},{"typed":"Oslo"}])
    );
    Ok(())
}
