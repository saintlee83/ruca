use crate::chat::{
    Chat, Provider, Queued, Store, Turn, Uuid, edit_cards, outputs::tests::seen, steps::Step,
};
use eframe::egui::{self, Event, ImeEvent, Key, Modifiers, Rect, os::OperatingSystem, vec2};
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

/// Where a text is painted, if any of it can be seen.
pub(in crate::chat) fn painted<S>(h: &Harness<'_, S>, text: &str) -> Option<Rect> {
    h.output().shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(shape) if shape.galley.text().contains(text) => {
            let rect = shape.galley.rect.translate(shape.pos.to_vec2());
            rect.intersect(s.clip_rect).is_positive().then_some(rect)
        }
        _ => None,
    })
}

/// The top of a text that can be seen.
#[track_caller]
fn top(h: &Window, text: &str) -> f32 {
    let Some(rect) = painted(h, text) else {
        panic!("{text:?} is out of view");
    };
    rect.top()
}

fn ringed(h: &Window) -> bool {
    let rect = h.get_by_label(&focused(h)).rect();
    h.output().shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::Rect(ring)
            if ring.stroke.width == 2. && ring.rect.center().distance(rect.center()) < 1.)
    })
}

/// Some lines below each answer, so that the chat is longer than its view.
fn lengthen(h: &mut Window, lines: usize) {
    for turn in &mut h.state_mut().turns {
        turn.answer += &"\n\nMore of it".repeat(lines);
    }
    h.run_steps(4);
}

fn send(h: &mut Window, events: impl IntoIterator<Item = Event>) {
    h.input_mut().events.extend(events);
    h.step();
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
fn a_tool_s_output_has_the_arrows_to_itself_and_tab_goes_on_from_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    let lines: Vec<_> = (1..=300).map(|n| format!("row {n}.")).collect();
    h.state_mut().turns[2].steps = vec![Step {
        action: "Ran".into(),
        output: Some(lines.join("\n")),
        ..Step::default()
    }];
    h.run_steps(4);
    back(&mut h);
    let reach = |h: &mut Window, label: &str| {
        for _ in 0..10 {
            press(h, Modifiers::NONE, Key::Tab);
            if focused(h).starts_with(label) {
                return;
            }
        }
        panic!("Tab does not reach {label}");
    };
    reach(&mut h, "Worked");
    press(&mut h, Modifiers::NONE, Key::Enter);
    reach(&mut h, "Output");
    press(&mut h, Modifiers::NONE, Key::Enter);
    h.run_steps(20);
    reach(&mut h, "Tool output");
    assert!(seen(&h, "row 1.").is_some());
    let place = h.get_by_label("Tool output").rect();
    for key in [Key::ArrowDown, Key::PageDown] {
        press(&mut h, Modifiers::NONE, key);
        assert_eq!(focused(&h), "Tool output");
        assert_eq!(h.get_by_label("Tool output").rect(), place);
    }
    assert!(seen(&h, "row 1.").is_none() && seen(&h, "row 20.").is_some());
    press(&mut h, Modifiers::NONE, Key::End);
    assert!(seen(&h, "row 300.").is_some());
    assert_eq!(h.get_by_label("Tool output").rect(), place);
    press(&mut h, Modifiers::NONE, Key::Tab);
    assert_eq!(focused(&h), "Copy output");
    // Typed there, it is meant for the message box, as at any other control.
    back(&mut h);
    assert_eq!(focused(&h), "Tool output");
    send(&mut h, [Event::Text("x".into())]);
    h.run_steps(3);
    assert!(writing(&h) && h.state().prompt == "x");
    Ok(())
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
    let actions = [
        "Reply to Codex",
        "Copy message",
        "Fork from this response",
        "Scroll to top",
    ];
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
    lengthen(&mut h, 12);
    assert_eq!(h.query_all_by_label("Copy message").count(), 1);
    back(&mut h);
    let seen = |h: &Window, text: &str| {
        let label = focused(h);
        assert!(label.contains(text), "{label:?}, {text:?}");
        let top = top(h, text);
        assert!(top > 0. && top < 520., "{label}: {top}");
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
    assert_eq!(h.query_all_by_label("Reply to your message").count(), 2);
    press(&mut h, Modifiers::ALT, Key::ArrowDown);
    seen(&h, "First question");
    let before = top(&h, "First question");
    press(&mut h, Modifiers::NONE, Key::PageDown);
    assert!(focused(&h).contains("First question"));
    assert!(painted(&h, "First question").is_none());
    // At once: an animation would go on to where it began when older turns arrive.
    h.key_press(Key::PageUp);
    h.run_steps(2);
    seen(&h, "First question");
    assert!((top(&h, "First question") - before).abs() < 1.);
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
    // The wheel hides the ring until the next key.
    let wheel = Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0., 5.),
        modifiers: Modifiers::NONE,
    };
    send(&mut h, [wheel]);
    h.run_steps(3);
    assert!(!ringed(&h));
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    press(&mut h, Modifiers::NONE, Key::ArrowDown);
    at(&h, "Second question");
    assert!(ringed(&h), "the marked message has the ring of the focus");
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
    press(&mut h, Modifiers::SHIFT, Key::F10);
    press(&mut h, Modifiers::NONE, Key::Enter);
    h.get_by_label("Replying to your message");
    assert!(writing(&h));
    h.state_mut().prompt = "Because".into();
    assert!(h.state().outgoing().0.contains("Second question"));
    h.state_mut().prompt.clear();

    // Cancel reply and Show the original message stand before the field.
    let found = (0..5).any(|_| {
        back(&mut h);
        focused(&h).ends_with(" answer")
    });
    assert!(found);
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
    h.run_steps(4);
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

#[test]
fn a_file_of_an_answer_keeps_its_own_menu() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    let edited = ruca_sessions::chat::edits::Kind::Edited;
    let step = edit_cards::tests::edit("a.rs", edited, edit_cards::tests::PATCH);
    h.state_mut().turns[2].steps = vec![step];
    h.run_steps(4);
    back(&mut h);
    for _ in 0..12 {
        press(&mut h, Modifiers::NONE, Key::Tab);
        if focused(&h) == "a.rs" {
            break;
        }
    }
    assert_eq!(focused(&h), "a.rs");
    press(&mut h, Modifiers::SHIFT, Key::F10);
    h.get_by_label("Copy Path");
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(focused(&h), "a.rs");
    Ok(())
}

#[test]
fn a_scroll_bar_within_a_message_is_no_stop() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    let wide = "let wide = 1; ".repeat(40);
    h.state_mut().turns[2].answer = format!("Code\n\n```\n{wide}\n```");
    h.run_steps(6);
    back(&mut h);
    let mut round = vec![];
    while !writing(&h) {
        press(&mut h, Modifiers::NONE, Key::Tab);
        round.push(focused(&h));
        assert!(round.len() < 15, "{round:?}");
    }
    round.pop();
    assert!(round.iter().all(|label| !label.is_empty()), "{round:?}");
    Ok(())
}

#[test]
fn an_input_method_composes_from_the_first_letter_on() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    let preedit = |text: &str| Event::Ime(ImeEvent::Preedit(text.into()));
    let commit = |text: &str| Event::Ime(ImeEvent::Commit(text.into()));
    let (on, off) = (
        Event::Ime(ImeEvent::Enabled),
        Event::Ime(ImeEvent::Disabled),
    );
    let ends = |text: &str| [off.clone(), commit(text), off.clone()];
    // The input method can come on in a frame of its own.
    for apart in [false, true] {
        back(&mut h);
        at(&h, "Third answer");
        assert!(ringed(&h));
        assert!(h.output().platform_output.ime.is_some());
        send(&mut h, [on.clone()]);
        at(&h, "Third answer");
        if apart {
            h.run_steps(2);
        }
        send(&mut h, [preedit("ㅎ")]);
        assert!(h.output().platform_output.ime.is_some());
        h.step();
        assert!(writing(&h));
        assert_eq!(h.state().composer(), "ㅎ");
        send(&mut h, [preedit("하")]);
        send(&mut h, [preedit("한")]);
        assert_eq!(h.state().composer(), "한");
        send(&mut h, ends("한"));
        send(&mut h, [on.clone(), preedit("글")]);
        send(&mut h, ends("글"));
        h.run_steps(2);
        assert_eq!(h.state().composer(), "한글");
        h.state_mut().prompt.clear();
        h.run_steps(2);
    }
    // All in one frame, after a letter that came as text.
    back(&mut h);
    let mut events = vec![Event::Text("g".into()), on, preedit("한")];
    events.extend(ends("한"));
    events.push(Event::Text("!".into()));
    send(&mut h, events);
    h.run_steps(3);
    assert!(writing(&h));
    assert_eq!(h.state().composer(), "g한!");
    Ok(())
}

#[test]
fn without_a_message_box_keys_stay_with_the_message() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    h.state_mut().before = Some(7);
    h.run_steps(4);
    assert!(!writing(&h) && h.state().composer_input.is_none());
    for _ in 0..40 {
        back(&mut h);
        if focused(&h).ends_with(": Third answer") {
            break;
        }
    }
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    at(&h, "Second answer");
    let held = h.ctx.memory(|m| m.focused());
    for typed in ["h", " "] {
        send(&mut h, [Event::Text(typed.into())]);
        h.run_steps(5);
        press(&mut h, Modifiers::NONE, Key::Space);
        assert_eq!(h.ctx.memory(|m| m.focused()), held);
    }
    press(&mut h, Modifiers::NONE, Key::Tab);
    assert_ne!(h.ctx.memory(|m| m.focused()), held);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(h.ctx.memory(|m| m.focused()), held);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(h.ctx.memory(|m| m.focused()), None);
    // Nor is a control nearby given the keys when all messages go.
    let before = held.unwrap();
    h.ctx.memory_mut(|m| m.request_focus(before));
    h.run_steps(3);
    at(&h, "Second answer");
    h.state_mut().turns.clear();
    h.run_steps(6);
    assert_eq!(focused(&h), "");
    Ok(())
}

#[test]
fn a_message_that_goes_away_leaves_the_view_where_it_is() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    lengthen(&mut h, 12);
    h.state_mut().turns[2].answer = "Third answer".into();
    h.run_steps(4);
    back(&mut h);
    press(&mut h, Modifiers::NONE, Key::Home);
    for _ in 0..8 {
        press(&mut h, Modifiers::NONE, Key::PageDown);
    }
    assert!(focused(&h).contains("First question"));
    let before = top(&h, "Third question");
    h.state_mut().turns.remove(0);
    h.run_steps(6);
    at(&h, "Second question");
    assert!((top(&h, "Third question") - before).abs() < 1.);
    // On the way back to the newest message the mark comes along, if there is one.
    for marked in [true, false] {
        press(&mut h, Modifiers::NONE, Key::Home);
        if !marked {
            press(&mut h, Modifiers::NONE, Key::Escape);
        }
        assert!(painted(&h, "Third question").is_none());
        h.get_by_label("Jump to latest").click();
        h.run_steps(6);
        assert_eq!(focused(&h).contains("Third answer"), marked);
        assert_eq!(writing(&h), !marked);
        assert!((top(&h, "Third question") - before).abs() < 1.);
    }
    Ok(())
}

#[test]
fn new_output_is_followed_but_not_past_a_marked_message() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    lengthen(&mut h, 12);
    let grow = |h: &mut Window| {
        h.state_mut().turns[2].answer += &"\n\nNew output".repeat(20);
        h.run_steps(5);
    };
    let end = |h: &Window| h.state().transcript.follows();
    back(&mut h);
    grow(&mut h);
    assert!(end(&h), "the last message is marked");
    h.state_mut().turns[2].answer = "Third answer".into();
    h.run_steps(5);
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    let before = top(&h, "Third question");
    grow(&mut h);
    assert!((top(&h, "Third question") - before).abs() < 1.);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(writing(&h) && end(&h));
    grow(&mut h);
    assert!(end(&h));
    // Who has scrolled away stays there.
    back(&mut h);
    press(&mut h, Modifiers::NONE, Key::Home);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(writing(&h) && !end(&h));
    top(&h, "First question");
    Ok(())
}

#[test]
fn end_goes_below_what_stands_under_the_last_message() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    lengthen(&mut h, 12);
    let end = |h: &Window| h.state().transcript.follows();
    back(&mut h);
    press(&mut h, Modifiers::NONE, Key::Home);
    h.state_mut().turns[2].state = "failed".into();
    h.state_mut().turns[2].error = Some("No luck\n".repeat(20));
    h.run_steps(4);
    press(&mut h, Modifiers::NONE, Key::End);
    assert!(focused(&h).contains("Third answer") && end(&h));
    lengthen(&mut h, 20);
    assert!(end(&h));
    Ok(())
}

#[test]
fn a_waiting_message_keeps_the_mark_when_it_is_read() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    let first = Uuid::new_v4();
    let waiting = [(first, "Do this"), (Uuid::new_v4(), "Do that")].map(|(id, prompt)| Queued {
        id,
        revision: 1,
        prompt: prompt.into(),
        image_attachments: vec![],
        plan: false,
    });
    let last = h.state_mut().turns.last_mut().unwrap();
    (last.state, last.finished_ms) = ("running".into(), None);
    last.answer.clear();
    h.state_mut().queue_state.steers = waiting.into();
    h.run_steps(4);
    back(&mut h);
    assert_eq!(focused(&h), "You: Do that");
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    assert_eq!(focused(&h), "You: Do this");
    h.state_mut().queue_state.steers.remove(0);
    h.state_mut().turns[2].steps = vec![Step {
        action: crate::chat::steps::STEERED.into(),
        target: "Do this".into(),
        id: Some(first.to_string()),
        steer: Some(Steer {
            images: vec![],
            after: 0,
        }),
        ..Step::default()
    }];
    h.run_steps(5);
    assert_eq!(focused(&h), "You: Do this");
    Ok(())
}

#[test]
fn the_first_letter_can_be_taken_back_on_macos() -> io::Result<()> {
    use crate::input_method_tests::{Mac, korean};
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    let mut mac = Mac::new(&h.ctx);
    back(&mut h);
    assert!(!writing(&h));
    mac.types(&mut h, &korean("ㅎ⌫"), 1);
    assert!(writing(&h));
    assert_eq!(h.state().composer(), "");
    back(&mut h);
    mac.types(&mut h, &korean("한글 "), 1);
    assert_eq!(h.state().composer(), "한글 ");
    Ok(())
}

#[test]
fn escape_in_the_list_of_languages_goes_back_to_the_code() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    send(&mut h, [Event::Text("```rs\nlet a;\n```".into())]);
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    press(&mut h, Modifiers::ALT, Key::ArrowDown);
    assert_eq!(focused(&h), "Rust");
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.query_by_label("GraphQL").is_none() && writing(&h));
    assert_eq!(h.state().composer(), "```rs\nlet a;\n```");
    Ok(())
}

/// Takes the keyboard away from the message box, as a click beside it does.
fn leave(h: &mut Window) {
    let field = h.state().composer_input.unwrap();
    h.ctx.memory_mut(|m| m.surrender_focus(field));
    h.run_steps(3);
    assert_eq!(h.ctx.memory(|m| m.focused()), None);
}

#[test]
fn typing_while_nothing_has_the_keyboard_goes_into_the_message_box() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    let mut said = String::new();
    for event in [
        Event::Text("h".into()),
        Event::Text(" ".into()),
        Event::Text("1".into()),
        Event::Paste(" two words".into()),
    ] {
        leave(&mut h);
        // An input method is ready for the first letter.
        assert!(h.output().platform_output.ime.is_some());
        let (Event::Text(text) | Event::Paste(text)) = &event else {
            unreachable!()
        };
        said += text;
        send(&mut h, [event.clone()]);
        h.run_steps(3);
        assert_eq!(h.state().composer(), said);
        assert!(writing(&h));
    }
    // Backspace only goes there: the cursor could not be seen.
    leave(&mut h);
    press(&mut h, Modifiers::NONE, Key::Backspace);
    assert!(writing(&h));
    assert_eq!(h.state().composer(), said);
    // Behind a letter of the same frame it is for that letter.
    leave(&mut h);
    let delete = Event::Key {
        key: Key::Backspace,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let quick = [
        delete.clone(),
        Event::Text("a".into()),
        delete,
        Event::Text("b".into()),
    ];
    send(&mut h, quick);
    h.run_steps(3);
    said += "b";
    assert_eq!(h.state().composer(), said);
    // Alt with a letter is for a menu, but writes on a Mac, and an arrow is for nobody.
    leave(&mut h);
    press(&mut h, Modifiers::NONE, Key::ArrowDown);
    for (os, writes) in [(OperatingSystem::Nix, ""), (OperatingSystem::Mac, "a")] {
        h.ctx.set_os(os);
        h.input_mut().modifiers = Modifiers::ALT;
        send(&mut h, [Event::Text("a".into())]);
        h.input_mut().modifiers = Modifiers::NONE;
        h.run_steps(3);
        said += writes;
        assert_eq!(writing(&h), !writes.is_empty());
        assert_eq!(h.state().composer(), said);
    }
    // A menu that is open has the keys.
    leave(&mut h);
    h.get_by_label("Chat model").click();
    h.run_steps(4);
    assert!(egui::Popup::is_any_open(&h.ctx));
    send(&mut h, [Event::Text("x".into())]);
    h.run_steps(3);
    assert_eq!(h.state().composer(), said);
    Ok(())
}

#[test]
fn a_syllable_begun_while_nothing_has_the_keyboard_arrives_whole() -> io::Result<()> {
    use crate::input_method_tests::{Mac, korean};
    let root = tempfile::tempdir()?;
    let (_, mut h) = window(root.path())?;
    let ime = |events: &[ImeEvent]| events.iter().cloned().map(Event::Ime).collect::<Vec<_>>();
    leave(&mut h);
    send(
        &mut h,
        ime(&[ImeEvent::Enabled, ImeEvent::Preedit("ㅎ".into())]),
    );
    send(&mut h, ime(&[ImeEvent::Preedit("한".into())]));
    let end = [ImeEvent::Commit("한".into()), ImeEvent::Disabled];
    send(&mut h, ime(&end));
    h.run_steps(3);
    assert_eq!(h.state().composer(), "한");
    h.state_mut().prompt.clear();

    let mut mac = Mac::new(&h.ctx);
    for (keys, said) in [("ㅎ⌫", ""), ("한글 ", "한글 "), ("가", "가")] {
        for at_once in [1, 9] {
            leave(&mut h);
            mac.types(&mut h, &korean(keys), at_once);
            assert!(writing(&h));
            assert_eq!(h.state().composer(), said, "{keys:?}, {at_once}");
            // What is still composed ends with a click elsewhere.
            let beside = h.get_by_label("Third answer").rect().right_center();
            assert!(!mac.click(&mut h, beside) || keys != "가");
            h.state_mut().prompt.clear();
            h.run_steps(2);
            h.get_by_role(egui::accesskit::Role::MultilineTextInput)
                .focus();
            h.run_steps(2);
        }
    }
    Ok(())
}

#[test]
fn a_question_that_waits_keeps_the_digits_and_a_claim_all_keys() {
    let field = egui::Id::new("box");
    let mut h = Harness::builder().build_ui_state(
        |ui, (walk, text, claimed): &mut (super::Walk, String, bool)| {
            if *claimed {
                crate::focus::claim(ui.ctx());
            }
            walk.begin(ui, field, true, true, true);
            ui.add(egui::TextEdit::singleline(text).id(field));
        },
        (super::Walk::default(), String::new(), true),
    );
    let type_in = |h: &mut Harness<'_, (super::Walk, String, bool)>, text: &str| {
        h.input_mut().events.push(Event::Text(text.into()));
        h.run_steps(3);
        h.state().1.clone()
    };
    h.run_steps(2);
    assert_eq!(type_in(&mut h, "a"), "");
    h.state_mut().2 = false;
    h.run_steps(1);
    assert_eq!(type_in(&mut h, "2"), "");
    assert_eq!(type_in(&mut h, "a"), "a");
    assert_eq!(type_in(&mut h, "2"), "a2");
}

/// A field above a message box, which can be out of sight.
struct Beside {
    walk: super::Walk,
    text: String,
    other: String,
    shown: bool,
}

fn beside() -> Harness<'static, Beside> {
    let new = Beside {
        walk: super::Walk::default(),
        text: String::new(),
        other: String::new(),
        shown: true,
    };
    let (field, other) = (egui::Id::new("box"), egui::Id::new("other"));
    Harness::builder().build_ui_state(
        move |ui, state: &mut Beside| {
            crate::focus::begin(ui.ctx());
            ui.add(egui::TextEdit::singleline(&mut state.other).id(other));
            if state.shown {
                state.walk.begin(ui, field, true, true, false);
                ui.add(egui::TextEdit::multiline(&mut state.text).id(field));
            }
        },
        new,
    )
}

fn typed(text: &str) -> [Event; 2] {
    let enter = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    [Event::Text(text.into()), enter]
}

#[test]
fn what_a_field_took_is_not_for_the_message_box_too() {
    let mut h = beside();
    let other = egui::Id::new("other");
    h.ctx.memory_mut(|m| m.request_focus(other));
    h.run_steps(2);
    // Enter leaves the field in the frame that still holds the letter.
    h.input_mut().events.extend(typed("a"));
    h.run_steps(3);
    assert_eq!(h.ctx.memory(|m| m.focused()), None);
    assert_eq!((&*h.state().other, &*h.state().text), ("a", ""));
    h.input_mut().events.push(Event::Text("b".into()));
    h.run_steps(3);
    assert_eq!((&*h.state().other, &*h.state().text), ("a", "b"));
}

#[test]
fn what_was_typed_just_before_a_chat_went_out_of_sight_does_not_come_back_with_it() {
    let mut h = beside();
    h.run_steps(2);
    h.input_mut().events.extend(typed("a"));
    h.step();
    h.state_mut().shown = false;
    h.run_steps(3);
    h.state_mut().shown = true;
    h.ctx.memory_mut(|m| m.request_focus(egui::Id::new("box")));
    h.run_steps(3);
    assert_eq!(h.state().text, "");
}
