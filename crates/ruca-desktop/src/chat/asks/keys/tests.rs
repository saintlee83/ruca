//! Cards answered with the keys, and all that must not answer them.
use super::super::tests::{Fixture, Window, says, until, write};
use crate::chat::{Chat, Provider};
use eframe::egui::{self, Event, ImeEvent, Key, Modifiers, PointerButton, Pos2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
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
    let click = |h: &mut Window, at: Pos2| {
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
    };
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
    key(&mut h, Key::Enter);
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
