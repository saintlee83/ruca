use super::*;
use crate::chat::{Chat, Provider, Turn, Workspace, appearance, edit_cards, steps};
use egui::{Event, ImeEvent, OutputCommand, Pos2, text::CCursor};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::{Store, Uuid};
use std::{io, path::Path, time::Instant};

type Window = Harness<'static, Vec<Chat>>;

const ANSWER: &str = "Intro with **bold words** and `code` and [a link](https://example.com) here.

Second paragraph.

- one
- two

| Name | Cost |
|---|---|
| Apple | 5 |
| Pear tree | 6 |

```rust
fn main() {
    run();

    end();
}
```

한글 문장과 🎉 끝";

fn turn(number: u64, answer: &str) -> Turn {
    Turn {
        number,
        session: Uuid::new_v4(),
        state: "completed".into(),
        prompt: "My own question".into(),
        image_attachments: vec![],
        answer: answer.into(),
        error: None,
        created_ms: 0,
        steps: vec![],
        finished_ms: None,
        context_cleared: false,
    }
}

/// Set while the keyboard is for something beside the chats.
fn aside() -> Id {
    Id::new("aside")
}

/// The same chat in as many panes, side by side, with one finished turn.
fn window(root: &Path, answer: &str, panes: usize) -> io::Result<Window> {
    let store = Store::at(&root.join("profile"))?;
    let id = store.chats()?.create(root, Provider::Codex)?;
    let mut chats = vec![];
    for _ in 0..panes {
        let mut chat = Chat::of(id);
        chat.load(&store, root)?;
        chat.turns.push(turn(1, answer));
        chats.push(chat);
    }
    let (cwd, mut width) = (root.to_owned(), "comfortable".to_owned());
    let mut h = Harness::builder()
        .with_size(vec2(820. * panes as f32, 900.))
        .build_ui_state(
            move |ui, chats: &mut Vec<Chat>| {
                let all = ui.max_rect();
                let size = vec2(all.width() / chats.len() as f32, all.height());
                for (n, chat) in chats.iter_mut().enumerate() {
                    let left = all.min + vec2(size.x * n as f32, 0.);
                    let place = Rect::from_min_size(left, size);
                    let pane = egui::UiBuilder::new().id_salt(n).max_rect(place);
                    ui.scope_builder(pane, |ui| {
                        // As if just read: no worker is started for it.
                        chat.updated = Some(Instant::now());
                        let workspace = Workspace {
                            active: ui.data(|d| d.get_temp::<bool>(aside())).is_none(),
                            cwd: &cwd,
                            files: None,
                            pictures: None,
                            peers: &[],
                            drafts: None,
                            changed_files: true,
                            behavior: Default::default(),
                        };
                        let look = &mut appearance::Preferences::default();
                        chat.show_styled(ui, &store, workspace, &mut width, look, None);
                    });
                }
            },
            chats,
        );
    crate::configure_style(&h.ctx);
    h.run_steps(6);
    Ok(h)
}

/// Just inside where these words begin and end on the screen, wherever they are drawn whole.
pub(in crate::chat) fn places<S>(h: &Harness<'_, S>, words: &str) -> Vec<[Pos2; 2]> {
    let shapes = h.output().shapes.iter();
    let found = shapes.filter_map(|shape| {
        let Shape::Text(label) = &shape.shape else {
            return None;
        };
        let text = label.galley.text();
        let from = text[..text.find(words)?].chars().count();
        let at = |n| {
            let cursor = label.galley.pos_from_cursor(CCursor::new(n));
            label.pos + cursor.center().to_vec2()
        };
        let inside = vec2(1., 0.);
        let ends = [at(from) + inside, at(from + words.chars().count()) - inside];
        ends.iter()
            .all(|end| shape.clip_rect.contains(*end))
            .then_some(ends)
    });
    found.collect()
}

#[track_caller]
fn place<S>(h: &Harness<'_, S>, words: &str) -> [Pos2; 2] {
    let found = places(h, words);
    assert!(!found.is_empty(), "{words:?} is not in view");
    found[0]
}

fn button<S>(h: &mut Harness<'_, S>, at: Pos2, button: PointerButton, pressed: bool) {
    h.input_mut().events.push(Event::PointerButton {
        pos: at,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    });
    h.step();
}

fn pull<S>(h: &mut Harness<'_, S>, from: Pos2, to: Pos2) {
    h.input_mut().events.push(Event::PointerMoved(from));
    h.step();
    button(h, from, PointerButton::Primary, true);
    for part in [0.3, 0.6, 1.] {
        let on = from.lerp(to, part);
        h.input_mut().events.push(Event::PointerMoved(on));
        h.step();
    }
}

fn drag<S>(h: &mut Harness<'_, S>, from: Pos2, to: Pos2) {
    pull(h, from, to);
    button(h, to, PointerButton::Primary, false);
    h.run_steps(3);
}

/// Selects from the start of the one to the end of the other.
#[track_caller]
pub(in crate::chat) fn select<S>(h: &mut Harness<'_, S>, first: &str, last: &str) {
    let (from, to) = (place(h, first)[0], place(h, last)[1]);
    drag(h, from, to);
}

fn right_click<S>(h: &mut Harness<'_, S>, at: Pos2) {
    h.input_mut().events.push(Event::PointerMoved(at));
    h.step();
    button(h, at, PointerButton::Secondary, true);
    // Held for a while, and moved a little.
    for by in [1., 2.] {
        let on = at + vec2(by, 0.);
        h.input_mut().events.push(Event::PointerMoved(on));
        h.step();
    }
    button(h, at + vec2(2., 0.), PointerButton::Secondary, false);
    h.run_steps(3);
}

/// The control, or the row of a menu that also names the keys.
fn offers<S>(h: &Harness<'_, S>) -> usize {
    h.query_all_by_label_contains(LABEL).count()
}

fn offered<S>(h: &Harness<'_, S>) -> bool {
    offers(h) > 0
}

#[track_caller]
pub(in crate::chat) fn add<S>(h: &mut Harness<'_, S>) {
    h.get_by_label_contains(LABEL).click();
    h.run_steps(4);
}

fn keys<S>(h: &mut Harness<'_, S>) {
    h.key_press_modifiers(KEYS.modifiers, KEYS.logical_key);
    h.run_steps(4);
}

/// Whether any text is drawn as selected.
fn painted<S>(h: &Harness<'_, S>) -> bool {
    h.output().shapes.iter().any(|shape| match &shape.shape {
        Shape::Text(label) => {
            let mut rows = label.galley.rows.iter();
            rows.any(|placed| marked(&placed.row).is_some())
        }
        _ => false,
    })
}

/// What the window has highlighted, as the reader below the control sees it.
fn highlighted<S>(h: &Harness<'_, S>) -> Option<String> {
    let state = State::load(&h.ctx);
    state.now.map(|now| now.text.clone())
}

#[test]
fn what_is_highlighted_is_quoted_and_nothing_is_sent_or_lost() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), ANSWER, 1)?;
    assert!(!offered(&h));
    h.state_mut()[0].prompt = "Look at this:".into();
    select(&mut h, "Second paragraph", "Second paragraph");
    assert_eq!(highlighted(&h).as_deref(), Some("Second paragraph"));
    // A menu that something beside the chat opens is not for this text.
    assert!(State::load(&h.ctx).drawn.is_none());
    // It stands above the text, and does not cover it.
    let control = h.get_by_label(LABEL).rect();
    assert!(control.bottom() < place(&h, "Second paragraph")[1].y);
    add(&mut h);
    assert_eq!(
        h.state()[0].prompt,
        "Look at this:\n\n> Second paragraph\n\n"
    );
    assert!(!offered(&h) && highlighted(&h).is_none());

    // One undo takes it back.
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(3);
    assert_eq!(h.state()[0].prompt, "Look at this:");
    select(&mut h, "Second paragraph", "Second paragraph");
    add(&mut h);

    // The next one goes below it, and writing goes on after both.
    select(&mut h, "bold", "bold");
    add(&mut h);
    h.input_mut().events.push(Event::Text("Why?".into()));
    h.run_steps(3);
    assert_eq!(
        h.state()[0].prompt,
        "Look at this:\n\n> Second paragraph\n\n> bold\n\nWhy?"
    );
    // One's own message, too.
    select(&mut h, "own", "question");
    add(&mut h);
    assert!(h.state()[0].prompt.ends_with("Why?\n\n> own question\n\n"));
    assert!(h.state()[0].pending.is_none() && h.state()[0].queued.is_empty());
    Ok(())
}

#[test]
fn a_selection_over_every_kind_of_block_reads_as_it_looks() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), ANSWER, 1)?;
    select(&mut h, "with", "끝");
    let whole = "with bold words and code and a link here.\n\nSecond paragraph.\n\n\
        one\ntwo\n\nName\tCost\nApple\t5\nPear tree\t6\n\nrust\n\nfn main() {\n    run();\n\n    end();\n}\n\n\
        한글 문장과 🎉 끝";
    assert_eq!(highlighted(&h).as_deref(), Some(whole));
    // Drawn out upwards it is the same.
    let (from, to) = (place(&h, "끝")[1], place(&h, "with")[0]);
    drag(&mut h, from, to);
    assert_eq!(highlighted(&h).as_deref(), Some(whole));
    add(&mut h);
    let quoted = &h.state()[0].prompt;
    assert!(
        quoted.contains("\n>     run();\n> \n>     end();\n"),
        "{quoted}"
    );
    assert!(quoted.ends_with("> 한글 문장과 🎉 끝\n\n"), "{quoted}");
    Ok(())
}

#[test]
fn a_table_keeps_its_columns_when_cells_are_empty() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let answer = "Before.\n\n| | Old | New |\n|---|---|---|\n| Apple | | fresh |\n\
        | Pear | **not** *so* bad | ripe |\n| Plum | dry | |\n| | | last |\n\nAfter.";
    let mut h = window(root.path(), answer, 1)?;
    select(&mut h, "Before", "After.");
    let whole = "Before.\n\n\tOld\tNew\nApple\t\tfresh\nPear\tnot so bad\tripe\nPlum\tdry\n\
        \t\tlast\n\nAfter.";
    assert_eq!(highlighted(&h).as_deref(), Some(whole));
    Ok(())
}

#[test]
fn what_is_read_is_what_egui_copies() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    // Wrapped, with wide signs, an accent of its own and a family that is joined.
    let text = "가나다 라마바 cafe\u{301}s 👨\u{200d}👩\u{200d}👧 and more ".repeat(12);
    let mut h = window(root.path(), &text, 1)?;
    let label = |h: &Window| {
        let mut texts = h.output().shapes.iter().filter_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text().contains("라마바") => Some(t.clone()),
            _ => None,
        });
        texts.next().unwrap()
    };
    let all = label(&h);
    let count = all.galley.text().chars().count();
    let at = |n| {
        all.pos
            + all
                .galley
                .pos_from_cursor(CCursor::new(n))
                .center()
                .to_vec2()
    };
    let mut compared = 0;
    for (from, to) in [
        (0, 5),
        (3, 140),
        (9, 24),
        (14, 21),
        (60, 200),
        (1, count - 1),
    ] {
        drag(&mut h, at(from), at(to));
        let Some(read) = highlighted(&h) else {
            continue;
        };
        h.input_mut().events.push(Event::Copy);
        h.step();
        let commands = &h.output().platform_output.commands;
        let copied = commands.iter().find_map(|c| match c {
            OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        });
        assert_eq!(Some(read.as_str()), copied.as_deref().map(str::trim_end));
        compared += 1;
        h.run_steps(2);
    }
    assert_eq!(compared, 6);
    Ok(())
}

#[test]
fn the_context_menu_and_the_keys_do_the_same() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), ANSWER, 1)?;
    // Without a selection there is nothing to add, neither by the keys nor in the menu.
    keys(&mut h);
    let words = place(&h, "Second paragraph");
    right_click(&mut h, words[0].lerp(words[1], 0.5));
    h.get_by_label("Reply");
    assert!(!offered(&h));
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state()[0].prompt, "");

    select(&mut h, "Second paragraph", "Second paragraph");
    right_click(&mut h, words[0].lerp(words[1], 0.5));
    // The menu is the message's. The highlight stays, and the button makes room.
    h.get_by_label("Reply");
    assert_eq!(offers(&h), 1);
    assert!(painted(&h));
    h.get_by_label("Copy").click();
    h.step();
    let copied = OutputCommand::CopyText("Second paragraph".into());
    assert!(h.output().platform_output.commands.contains(&copied));
    h.run_steps(3);

    // The same when the click is over within a frame.
    select(&mut h, "Second paragraph", "Second paragraph");
    let on = words[0].lerp(words[1], 0.5);
    h.input_mut().events.push(Event::PointerMoved(on));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos: on,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    h.run_steps(4);
    assert!(painted(&h));
    add(&mut h);
    assert_eq!(h.state()[0].prompt, "> Second paragraph\n\n");
    assert!(h.query_by_label("Reply").is_none());

    // Beside the selection the click is for the message there.
    select(&mut h, "Second paragraph", "Second paragraph");
    let own = place(&h, "My own question");
    right_click(&mut h, own[0].lerp(own[1], 0.5));
    h.get_by_label("Reply");
    assert!(!offered(&h));
    h.key_press(Key::Escape);
    h.run_steps(3);

    select(&mut h, "bold", "bold");
    keys(&mut h);
    assert_eq!(h.state()[0].prompt, "> Second paragraph\n\n> bold\n\n");
    Ok(())
}

#[test]
fn a_selection_stays_while_the_answer_grows_and_the_view_with_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), &"A line to read.\n\n".repeat(30), 1)?;
    let last = h.state_mut()[0].turns.last_mut().unwrap();
    last.state = "running".into();
    last.answer.push_str("The newest words");
    h.run_steps(4);
    let grow = |h: &mut Window, steps| {
        let last = h.state_mut()[0].turns.last_mut().unwrap();
        last.answer.push_str(&"\n\nAnd more of it.".repeat(8));
        h.run_steps(steps);
    };
    // Also while it is still being drawn out.
    let [from, to] = place(&h, "The newest words");
    pull(&mut h, from, to);
    assert!(!offered(&h));
    grow(&mut h, 4);
    button(&mut h, to, PointerButton::Primary, false);
    h.run_steps(3);
    assert_eq!(highlighted(&h).as_deref(), Some("The newest words"));
    assert_eq!(place(&h, "The newest words")[0], from);
    let before = h.get_by_label(LABEL).rect();
    grow(&mut h, 4);
    assert_eq!(h.get_by_label(LABEL).rect(), before);
    // Pressed as more comes in, it adds what was highlighted.
    let on = before.center();
    h.input_mut().events.push(Event::PointerMoved(on));
    h.step();
    button(&mut h, on, PointerButton::Primary, true);
    grow(&mut h, 1);
    button(&mut h, on, PointerButton::Primary, false);
    h.run_steps(4);
    assert_eq!(h.state()[0].prompt, "> The newest words\n\n");
    Ok(())
}

/// A turn that still runs, longer than the window, with its end in view.
fn running(root: &Path) -> io::Result<Window> {
    let mut h = window(root, &"A line to read.\n\n".repeat(60), 1)?;
    let last = h.state_mut()[0].turns.last_mut().unwrap();
    last.state = "running".into();
    last.answer.push_str("The newest words");
    h.run_steps(4);
    Ok(h)
}

/// Selects the end of what a running turn has written, which then goes on out of view.
#[track_caller]
fn left_behind(h: &mut Window, words: &str) {
    select(h, words, words);
    grow(h);
    assert!(painted(h) && !follows(h));
}

fn grow(h: &mut Window) {
    let last = h.state_mut()[0].turns.last_mut().unwrap();
    let count = last.answer.matches("Part").count();
    last.answer.push_str(&"\n\nAnd more of it.".repeat(12));
    last.answer.push_str(&format!("\n\nPart {count}"));
    h.run_steps(4);
}

fn follows(h: &Window) -> bool {
    h.state()[0].transcript.follows()
}

#[test]
fn new_output_is_followed_again_once_the_selection_is_gone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = running(root.path())?;
    left_behind(&mut h, "The newest words");
    // This Escape is for the selection only, and does not stop the turn.
    h.key_press(Key::Escape);
    h.run_steps(5);
    assert!(follows(&h) && !painted(&h));
    place(&h, "Part 0");
    assert!(h.state()[0].error.is_none());

    // A click beside the text. The view waits for a second one, which would select a word.
    left_behind(&mut h, "Part 0");
    let words = place(&h, "Part 0");
    let beside = words[1] + vec2(200., 0.);
    button(&mut h, beside, PointerButton::Primary, true);
    // Any longer, and it is no click.
    h.step();
    button(&mut h, beside, PointerButton::Primary, false);
    let now = h.ctx.input(|i| i.time);
    for later in [0.1, 0.2] {
        h.input_mut().time = Some(now + later);
        h.step();
    }
    h.input_mut().time = None;
    assert!(!painted(&h));
    assert_eq!(place(&h, "Part 0"), words);
    h.run_steps(6);
    assert!(follows(&h));

    left_behind(&mut h, "Part 1");
    keys(&mut h);
    h.run_steps(2);
    assert!(follows(&h));
    left_behind(&mut h, "Part 2");
    add(&mut h);
    h.run_steps(4);
    assert!(follows(&h));
    grow(&mut h);
    assert!(follows(&h));
    assert_eq!(h.state()[0].prompt, "> Part 1\n\n> Part 2\n\n");
    Ok(())
}

#[test]
fn who_scrolls_away_from_a_selection_stays_there() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = running(root.path())?;
    left_behind(&mut h, "The newest words");
    // The scroll bar, above its handle.
    let bar = egui::pos2(816., 200.);
    button(&mut h, bar, PointerButton::Primary, true);
    h.run_steps(3);
    button(&mut h, bar, PointerButton::Primary, false);
    h.run_steps(6);
    assert!(places(&h, "The newest words").is_empty() && places(&h, "Part 0").is_empty());
    assert!(!painted(&h) && !follows(&h));
    grow(&mut h);
    assert!(!follows(&h));
    Ok(())
}

#[test]
fn a_message_sent_beside_a_selection_is_shown() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = running(root.path())?;
    left_behind(&mut h, "The newest words");
    h.input_mut().events.push(Event::Text("Go on".into()));
    h.run_steps(3);
    assert!(painted(&h) && !follows(&h));
    h.key_press(Key::Enter);
    h.run_steps(5);
    assert_eq!(h.state()[0].queued.len(), 1);
    assert!(!painted(&h) && follows(&h));
    grow(&mut h);
    assert!(follows(&h));
    Ok(())
}

#[test]
fn an_end_that_has_just_gone_out_of_view_leaves_nothing_to_add() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let more = "\n\nMore.".repeat(40);
    let mut h = window(root.path(), &format!("First words.{more}\n\nThe end"), 1)?;
    let lines = places(&h, "More.");
    let (from, to) = (lines[lines.len() - 9][0], place(&h, "The end")[1]);
    drag(&mut h, from, to);
    let whole = highlighted(&h).unwrap();
    assert_eq!(whole, format!("{}The end", "More.\n\n".repeat(9)));
    let mut steps = 0;
    while LabelSelectionState::load(&h.ctx).has_selection() {
        h.input_mut().events.push(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0., 60.),
            modifiers: Modifiers::NONE,
        });
        h.step();
        steps += 1;
        assert!(steps < 100);
    }
    // egui has just let go of it, with only the other end in view. The harness would send the
    // modifiers a frame ahead.
    h.input_mut().events.push(Event::Key {
        key: KEYS.logical_key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: KEYS.modifiers,
    });
    h.run_steps(4);
    assert_eq!(h.state()[0].prompt, "");
    Ok(())
}

#[test]
fn the_end_of_a_long_quote_is_in_view_and_the_keys_are_for_the_chat_in_use() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let lines: Vec<_> = (100..140).map(|n| format!("line {n}")).collect();
    let mut h = window(root.path(), &format!("```\n{}\n```", lines.join("\n")), 1)?;
    select(&mut h, "line 105", "line 135");
    keys(&mut h);
    h.run_steps(6);
    assert_eq!(
        h.state()[0].prompt,
        format!("> {}\n\n", lines[5..36].join("\n> "))
    );
    place(&h, "> line 135");
    assert!(places(&h, "> line 105").is_empty());

    // Something beside the chat has the keyboard, such as a terminal or a diff.
    let before = h.state()[0].prompt.clone();
    select(&mut h, "line 139", "line 139");
    h.ctx.data_mut(|d| d.insert_temp(aside(), true));
    keys(&mut h);
    assert_eq!(h.state()[0].prompt, before);
    Ok(())
}

#[test]
fn a_control_let_go_elsewhere_or_scrolled_away_adds_nothing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(
        root.path(),
        &format!("{ANSWER}{}", "\n\nMore.".repeat(40)),
        1,
    )?;
    h.input_mut()
        .events
        .push(Event::PointerMoved(egui::pos2(400., 300.)));
    let wheel = |h: &mut Window, by: f32| {
        h.input_mut().events.push(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0., by),
            modifiers: Modifiers::NONE,
        });
        h.run_steps(20);
    };
    wheel(&mut h, 5000.);
    select(&mut h, "Second", "Second");
    let before = h.get_by_label(LABEL).rect();
    wheel(&mut h, -30.);
    // It goes along with the text.
    let now = h.get_by_label(LABEL).rect();
    assert!(
        (before.top() - now.top() - 30.).abs() < 1.,
        "{before} {now}"
    );
    let on = now.center();
    h.input_mut().events.push(Event::PointerMoved(on));
    h.step();
    button(&mut h, on, PointerButton::Primary, true);
    let off = on + vec2(200., 200.);
    h.input_mut().events.push(Event::PointerMoved(off));
    h.step();
    button(&mut h, off, PointerButton::Primary, false);
    h.run_steps(4);
    assert!(!offered(&h));
    select(&mut h, "Second", "Second");
    wheel(&mut h, -900.);
    assert!(!offered(&h) && highlighted(&h).is_none());
    keys(&mut h);
    assert_eq!(h.state()[0].prompt, "");
    Ok(())
}

#[test]
fn a_selection_belongs_to_one_pane_of_a_chat() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), ANSWER, 2)?;
    // The message boxes will have the words, too.
    let texts = places(&h, "Second paragraph");
    for pane in [1, 0] {
        drag(&mut h, texts[pane][0], texts[pane][1]);
        assert_eq!(offers(&h), 1, "{pane}");
        keys(&mut h);
        let added = |n: usize| h.state()[n].prompt.matches("> Second paragraph").count();
        assert_eq!([added(pane), added(1 - pane)], [1, 1 - pane]);
    }
    // Nobody can say which of the two one is for that goes over both.
    drag(&mut h, texts[0][0], texts[1][1]);
    assert!(painted(&h));
    assert!(!offered(&h));
    keys(&mut h);
    assert_eq!(h.state()[0].prompt.matches("> ").count(), 1);
    Ok(())
}

#[test]
fn too_long_a_selection_is_refused_and_hidden_characters_go() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let long = format!(
        "Start\n\n```\n{}\n```\n\nThe\u{200B} end",
        "x".repeat(LIMIT)
    );
    let mut h = window(root.path(), &long, 1)?;
    h.state_mut()[0].prompt = "Mine".into();
    select(&mut h, "Start", "Start");
    let [_, end] = place(&h, "end");
    let start = place(&h, "Start")[0];
    drag(&mut h, start, end);
    assert!(highlighted(&h).is_some_and(|text| text.len() > LIMIT));
    add(&mut h);
    assert_eq!(h.state()[0].prompt, "Mine");
    assert_eq!(toast::said(&h.ctx), [TOO_LONG]);

    let last = places(&h, "end").first().unwrap()[1];
    let line = places(&h, "The").into_iter().find(|at| at[0].y == last.y);
    drag(&mut h, line.unwrap()[0], last);
    add(&mut h);
    assert_eq!(h.state()[0].prompt, "Mine\n\n> The end\n\n");
    assert_eq!(h.state()[0].hidden.as_ref().unwrap().0.count, 1);
    Ok(())
}

#[test]
fn a_syllable_being_written_is_kept_before_the_quote() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), ANSWER, 1)?;
    select(&mut h, "Second", "Second");
    let field = h.state()[0].composer_input.unwrap();
    h.ctx.memory_mut(|m| m.request_focus(field));
    h.run_steps(2);
    for event in [ImeEvent::Enabled, ImeEvent::Preedit("한".into())] {
        h.input_mut().events.push(Event::Ime(event));
        h.step();
    }
    assert!(offered(&h));
    keys(&mut h);
    assert_eq!(h.state()[0].prompt, "한\n\n> Second\n\n");
    assert!(h.ctx.memory(|m| m.has_focus(field)));
    h.input_mut().events.push(Event::Text("Go".into()));
    h.run_steps(2);
    assert_eq!(h.state()[0].prompt, "한\n\n> Second\n\nGo");
    Ok(())
}

#[test]
fn the_selection_of_the_message_box_is_not_taken_for_one_of_the_chat() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), ANSWER, 1)?;
    h.state_mut()[0].prompt = "My draft".into();
    select(&mut h, "Second", "Second");
    let field = h.state()[0].composer_input.unwrap();
    h.ctx.memory_mut(|m| m.request_focus(field));
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    // egui selects all of both, and only what stands in the chat is read.
    assert_eq!(highlighted(&h).as_deref(), Some("Second paragraph."));
    // Nor is a chat that takes no message offered any.
    h.state_mut()[0].list.clear();
    h.run_steps(1);
    assert!(!offered(&h));
    Ok(())
}

#[test]
fn what_a_tool_printed_has_a_menu_of_its_own() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let step = steps::Step {
        action: "Ran".into(),
        target: "list".into(),
        // Long enough to scroll in a box, which takes the keyboard when it is pressed.
        output: Some(format!(
            "first file\nsecond file\nthird file{}",
            "\nmore".repeat(60)
        )),
        ended_ms: Some(1),
        ..Default::default()
    };
    let mut h = edit_cards::tests::window(root.path(), &[vec![step]])?;
    edit_cards::tests::click(&mut h, "Worked for 2s");
    edit_cards::tests::click(&mut h, "Output");
    select(&mut h, "second", "third");
    // The box still has it, for its arrows.
    assert!(h.ctx.memory(|m| m.focused()).is_some());
    let words = place(&h, "third");
    right_click(&mut h, words[0].lerp(words[1], 0.5));
    assert!(h.query_by_label("Reply").is_none());
    h.get_by_label("Copy");
    add(&mut h);
    assert_eq!(h.state().chat.prompt, "> second file\n> third\n\n");
    Ok(())
}
