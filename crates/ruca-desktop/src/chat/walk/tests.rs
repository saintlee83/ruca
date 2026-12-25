use crate::chat::{Chat, Provider, Store, Turn, Uuid, steps::Step};
use eframe::egui::{self, Event, Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_sessions::chat::steps::Steer;
use std::{io, time::Instant};

type Window = Harness<'static, Chat>;

fn turn(number: u64, name: &str) -> Turn {
    Turn {
        number,
        session: Uuid::new_v4(),
        state: "completed".into(),
        prompt: format!("{name} question"),
        image_attachments: vec![],
        answer: format!("{name} answer"),
        error: None,
        created_ms: 0,
        steps: vec![],
        finished_ms: Some(1000),
        context_cleared: false,
    }
}

/// A chat of three turns on screen, with the keyboard in its composer.
fn window(root: &std::path::Path) -> io::Result<(Store, Window)> {
    let sessions = Store::at(root)?;
    let id = sessions.chats()?.create(root, Provider::Codex)?;
    let mut chat = Chat::of(id);
    chat.load(&sessions, root)?;
    chat.turns = vec![turn(4, "First"), turn(5, "Second"), turn(6, "Third")];
    chat.rewind.offered = true;
    chat.focus_composer = true;
    let (store, cwd, mut width) = (sessions.clone(), root.to_owned(), "comfortable".to_owned());
    let mut h = Harness::builder().with_size(vec2(850., 680.)).build_state(
        move |ctx, chat: &mut Chat| {
            crate::focus::begin(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                // The turns stand as set here, without an agent.
                chat.updated = Some(Instant::now());
                chat.show(ui, &store, &cwd, &mut width, None);
            });
            crate::focus::finish(ctx, false);
        },
        chat,
    );
    h.run_steps(4);
    assert!(writing(&h));
    Ok((sessions, h))
}

fn press(h: &mut Window, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(5);
}

fn back(h: &mut Window) {
    press(h, Modifiers::SHIFT, Key::Tab);
}

fn focused(h: &Window) -> String {
    let node = h.root().children_recursive().find(|n| n.is_focused());
    node.and_then(|n| n.accesskit_node().label())
        .unwrap_or_default()
}

#[track_caller]
fn at(h: &Window, text: &str) {
    let label = focused(h);
    assert!(label.ends_with(&format!(": {text}")), "{label:?}, {text:?}");
}

fn writing(h: &Window) -> bool {
    let field = h.state().composer_input;
    field.is_some() && h.ctx.memory(|m| m.focused()) == field
}

#[test]
fn the_messages_are_one_stop_of_tab_and_the_actions_follow_the_marked_one() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    back(&mut h);
    at(&h, "Third answer");
    let mut round = vec![];
    while !writing(&h) {
        press(&mut h, Modifiers::NONE, Key::Tab);
        round.push(focused(&h));
        assert!(round.len() < 10, "{round:?}");
    }
    assert!(round[0].starts_with("Worked"), "{round:?}");
    let actions = ["Reply to Codex", "Copy message", "Scroll to top"];
    assert_eq!(round[1..round.len() - 1], actions);

    // One stop: the next one back is no message, and either way round the window comes back.
    back(&mut h);
    back(&mut h);
    assert!(!focused(&h).contains("Third"), "{}", focused(&h));
    for modifiers in [Modifiers::NONE, Modifiers::SHIFT] {
        let mut stops = 0;
        for step in 0.. {
            press(&mut h, modifiers, Key::Tab);
            if writing(&h) {
                break;
            }
            stops += usize::from(focused(&h).contains(": "));
            assert!(step < 80, "Tab never comes back to the composer");
        }
        assert!(stops <= 1, "{stops} messages are stops");
    }
    Ok(())
}

#[test]
fn arrows_move_the_mark_into_view_and_page_keys_leave_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    for turn in &mut h.state_mut().turns {
        turn.answer += &"\n\nMore of it".repeat(12);
    }
    h.run_steps(4);
    assert_eq!(h.query_all_by_label("Copy message").count(), 1);
    back(&mut h);
    let seen = |h: &Window, text: &str| {
        let label = focused(h);
        assert!(label.contains(text), "{label:?}, {text:?}");
        let rect = h.get_by_label(&label).rect();
        assert!(rect.top() > 30. && rect.top() < 500., "{label}: {rect}");
    };
    seen(&h, "Third answer");
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    seen(&h, "Third question");
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    seen(&h, "Second answer");
    // The marked one shows its actions, beside those of the last.
    assert_eq!(h.query_all_by_label("Copy message").count(), 2);
    press(&mut h, Modifiers::NONE, Key::Home);
    seen(&h, "First question");
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    seen(&h, "First question");
    h.get_by_label("Reply to your message");
    press(&mut h, Modifiers::ALT, Key::ArrowDown);
    seen(&h, "First question");
    let top = |h: &Window| h.get_by_label("First question").rect().top();
    let before = top(&h);
    press(&mut h, Modifiers::NONE, Key::PageDown);
    assert!(focused(&h).contains("First question"));
    assert!(top(&h) < before - 200.);
    press(&mut h, Modifiers::NONE, Key::PageUp);
    seen(&h, "First question");
    assert!((top(&h) - before).abs() < 1.);
    press(&mut h, Modifiers::NONE, Key::ArrowDown);
    seen(&h, "First answer");
    press(&mut h, Modifiers::NONE, Key::End);
    assert!(focused(&h).contains("Third answer"));
    // From an action the arrows go on as well.
    press(&mut h, Modifiers::NONE, Key::Tab);
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    seen(&h, "Third question");
    // Keys in frames that follow each other are none too fast.
    for _ in 0..3 {
        h.key_press(Key::ArrowUp);
        h.step();
    }
    h.run_steps(5);
    seen(&h, "First answer");
    Ok(())
}

#[test]
fn the_context_menu_and_the_actions_work_without_the_pointer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    back(&mut h);
    for _ in 0..3 {
        press(&mut h, Modifiers::NONE, Key::ArrowUp);
    }
    at(&h, "Second question");
    let rect = h.get_by_label(&focused(&h)).rect();
    let ringed = h.output().shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::Rect(ring)
            if ring.stroke.width == 2. && ring.rect.center().distance(rect.center()) < 1.)
    });
    assert!(ringed, "the marked message has the ring of the focus");
    press(&mut h, Modifiers::SHIFT, Key::F10);
    let mut items = vec![focused(&h)];
    for _ in 0..3 {
        press(&mut h, Modifiers::NONE, Key::ArrowDown);
        items.push(focused(&h));
    }
    let menu = ["Reply", "Copy message", "Find in chat", "Rewind to here"];
    assert_eq!(items, menu);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.query_by_label("Rewind to here").is_none());
    at(&h, "Second question");
    // From one of its controls as well.
    press(&mut h, Modifiers::NONE, Key::Tab);
    press(&mut h, Modifiers::SHIFT, Key::F10);
    press(&mut h, Modifiers::NONE, Key::Enter);
    h.get_by_label("Replying to your message");
    assert!(writing(&h));
    assert!(h.state().outgoing().0.contains("Second question"));

    back(&mut h);
    // Cancel reply and Show the original message stand before the field.
    while !focused(&h).ends_with(" answer") {
        back(&mut h);
    }
    at(&h, "Third answer");
    press(&mut h, Modifiers::NONE, Key::Tab);
    press(&mut h, Modifiers::NONE, Key::Tab);
    assert_eq!(focused(&h), "Reply to Codex");
    press(&mut h, Modifiers::NONE, Key::Enter);
    h.get_by_label("Replying to Codex");
    assert!(writing(&h));
    Ok(())
}

#[test]
fn escape_and_typing_go_back_to_the_composer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    back(&mut h);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(writing(&h));
    assert_eq!(h.query_all_by_label("Copy message").count(), 1);
    back(&mut h);
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    press(&mut h, Modifiers::NONE, Key::Tab);
    assert_eq!(focused(&h), "Reply to your message");
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(writing(&h));
    back(&mut h);
    h.input_mut().events.push(Event::Text(" ".into()));
    h.run_steps(3);
    at(&h, "Third answer");
    h.input_mut().events.push(Event::Text("Why?".into()));
    h.run_steps(3);
    assert!(writing(&h));
    assert_eq!(h.state().composer(), "Why?");
    Ok(())
}

#[test]
fn the_mark_stays_on_its_message_and_moves_on_when_that_is_gone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (sessions, mut h) = window(root.path())?;
    h.state_mut().turns[1].prompt = format!("Second question {}", "word ".repeat(1000));
    h.run_steps(4);
    back(&mut h);
    for _ in 0..3 {
        press(&mut h, Modifiers::NONE, Key::ArrowUp);
    }
    let long = focused(&h);
    assert!(long.contains("Second question word"));
    h.state_mut().turns[2].answer += &"\n\nAnd more".repeat(20);
    h.state_mut().turns.push(turn(7, "Fourth"));
    h.state_mut().turns.insert(0, turn(3, "Older"));
    h.run_steps(4);
    assert_eq!(focused(&h), long);
    // Folded and unfolded, by its own control.
    for label in ["Show more", "Show less"] {
        press(&mut h, Modifiers::NONE, Key::Tab);
        assert_eq!(focused(&h), label);
        press(&mut h, Modifiers::NONE, Key::Enter);
        back(&mut h);
        assert_eq!(focused(&h), long);
    }
    // A rewind elsewhere takes the marked message back, with all after it.
    h.state_mut().turns.truncate(2);
    h.run_steps(5);
    at(&h, "First answer");
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    at(&h, "First question");
    // Older turns can be let go as well.
    h.state_mut().turns.push(turn(8, "Fifth"));
    h.state_mut().turns.drain(..2);
    h.run_steps(5);
    at(&h, "Fifth question");
    // A control that goes away leaves the keyboard on its message.
    press(&mut h, Modifiers::NONE, Key::Tab);
    assert_eq!(focused(&h), "Reply to your message");
    h.state_mut().turns[0].state = "queued".into();
    h.run_steps(5);
    at(&h, "Fifth question");
    h.state_mut().turns.clear();
    h.run_steps(5);
    assert!(writing(&h));

    h.state_mut().turns.push(turn(9, "Sixth"));
    h.run_steps(4);
    back(&mut h);
    at(&h, "Sixth answer");
    let other = sessions.chats()?.create(root.path(), Provider::Codex)?;
    h.state_mut().open(other);
    h.run_steps(5);
    assert!(writing(&h));
    Ok(())
}

#[test]
fn a_message_says_who_wrote_it_when_and_the_start_of_its_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    let now = jiff::Timestamp::now().as_millisecond() as u64;
    let steer = Step {
        action: crate::chat::steps::STEERED.into(),
        target: "Also this".into(),
        steer: Some(Steer {
            images: vec![],
            after: 5,
        }),
        ..Step::default()
    };
    let last = h.state_mut().turns.last_mut().unwrap();
    (last.created_ms, last.finished_ms) = (now, Some(now));
    last.answer = format!("Begun\n\n## **Done** {}", "and so on ".repeat(2_000));
    last.steps = vec![steer];
    h.run_steps(4);
    back(&mut h);
    let label = focused(&h);
    let (who, text) = label.split_once(": ").unwrap();
    // The time of day stands between them, with a colon of its own.
    let clock = who.strip_prefix("Codex, ").unwrap();
    assert!(clock.ends_with(|c: char| c.is_ascii_digit()), "{label}");
    assert!(text.starts_with("Done and so on"), "{label}");
    assert!(text.ends_with('…') && text.chars().count() <= super::SPOKEN + 1);
    for said in ["You: Also this", "Codex: Begun"] {
        press(&mut h, Modifiers::NONE, Key::ArrowUp);
        assert_eq!(focused(&h), said);
    }
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    let label = focused(&h);
    assert!(label.starts_with("You, ") && label.ends_with(": Third question"));
    h.state_mut().turns.last_mut().unwrap().prompt.clear();
    h.run_steps(4);
    let label = focused(&h);
    assert!(
        label.starts_with("You, ") && !label.ends_with(' '),
        "{label:?}"
    );
    Ok(())
}
