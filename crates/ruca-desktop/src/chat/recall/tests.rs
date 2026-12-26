//! The arrows in a real message box over turns written into a scratch store.
use super::*;
use crate::chat::{Provider, picker::tests::cursor};
use egui::{Event, ImeEvent, Modifiers};
use egui_kittest::Harness;
use ruca_sessions::chat::mentions::{Mention, Target};
use rusqlite::{Connection, params};
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

type Window = Harness<'static, Chat>;

fn window(root: &Path, sent: &[&str]) -> io::Result<Window> {
    let store = Store::at(&root.join("profile"))?;
    let id = store.chats()?.create(root, Provider::Claude)?;
    let db = Connection::open(root.join("profile/sessions/chats.sqlite3")).unwrap();
    for prompt in sent {
        db.execute(
            "INSERT INTO turns(chat,session,prompt,answer,state,created,finished)
             VALUES(?,?,?,'done','completed',1,2)",
            params![id.to_string(), Uuid::new_v4().to_string(), prompt],
        )
        .unwrap();
    }
    let mut chat = Chat::of(id);
    chat.providers = Some(vec![Provider::Claude]);
    chat.focus_composer = true;
    let (cwd, mut width) = (root.to_owned(), "comfortable".to_owned());
    let mut h = Harness::builder()
        .with_size(egui::vec2(820., 700.))
        .build_ui_state(
            move |ui, chat: &mut Chat| chat.show(ui, &store, &cwd, &mut width, None),
            chat,
        );
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    assert!(h.state().composer_input.is_some());
    Ok(h)
}

fn press(h: &mut Window, key: Key) {
    h.key_press(key);
    h.run_steps(3);
    let until = Instant::now() + Duration::from_secs(90);
    while h.state().recall.reading.is_some() {
        assert!(Instant::now() < until, "the messages were never read");
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
    h.run_steps(2);
}

fn write(h: &mut Window, text: &str) {
    h.input_mut().events.push(Event::Text(text.into()));
    h.run_steps(3);
}

#[test]
fn up_and_down_go_through_what_was_sent_and_send_nothing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    // More than a page of the history, which the window has not read.
    let many: Vec<_> = (0..30).map(|n| format!("Message {n}")).collect();
    let mut sent: Vec<_> = many.iter().map(String::as_str).collect();
    sent.extend(["Look at @src", "Same", "Same", "Two\nlines"]);
    let mut h = window(root.path(), &sent)?;
    press(&mut h, Key::ArrowDown);
    assert_eq!(h.state().composer(), "");
    press(&mut h, Key::ArrowUp);
    assert_eq!(h.state().composer(), "Two\nlines");
    assert_eq!(cursor(&h), "Two\nlines".len());
    // Within its lines the arrows move the cursor.
    press(&mut h, Key::ArrowUp);
    assert_eq!(h.state().composer(), "Two\nlines");
    assert!(cursor(&h) < 4);
    press(&mut h, Key::ArrowUp);
    assert_eq!(h.state().composer(), "Same");
    press(&mut h, Key::ArrowUp);
    // It opens no list, which would have the next arrow.
    assert_eq!(h.state().composer(), "Look at @src");
    press(&mut h, Key::ArrowUp);
    assert_eq!(h.state().composer(), "Message 29");
    for _ in 0..40 {
        press(&mut h, Key::ArrowUp);
    }
    assert_eq!(h.state().composer(), "Message 0");
    press(&mut h, Key::ArrowDown);
    assert_eq!(h.state().composer(), "Message 1");
    // Edited it is a draft: nothing takes its place.
    write(&mut h, "!");
    for key in [Key::ArrowUp, Key::ArrowDown, Key::ArrowDown] {
        press(&mut h, key);
        assert_eq!(h.state().composer(), "Message 1!");
    }
    h.state_mut().prompt.clear();
    h.run_steps(2);
    press(&mut h, Key::ArrowUp);
    press(&mut h, Key::ArrowDown);
    assert_eq!(h.state().composer(), "");
    assert!(h.state().pending.is_none() && h.state().error.is_none());
    assert_eq!(h.state().turns.last().unwrap().prompt, "Two\nlines");
    Ok(())
}

#[test]
fn what_is_in_the_box_stays_there() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path(), &["Sent"])?;
    write(&mut h, "New");
    press(&mut h, Key::ArrowUp);
    assert_eq!(h.state().composer(), "New");
    h.state_mut().prompt.clear();
    h.run_steps(2);
    // Typed while the messages are still read.
    let up = Event::Key {
        key: Key::ArrowUp,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    h.input_mut().events.extend([up, Event::Text("n".into())]);
    h.step();
    let until = Instant::now() + Duration::from_secs(90);
    while h.state().recall.reading.is_some() {
        assert!(Instant::now() < until);
        h.run_steps(1);
    }
    assert_eq!(h.state().composer(), "n");
    // While a syllable is composed the arrows are for the input method.
    h.state_mut().prompt.clear();
    h.run_steps(2);
    let composed = [ImeEvent::Enabled, ImeEvent::Preedit("한".into())];
    h.input_mut().events.extend(composed.map(Event::Ime));
    h.run_steps(2);
    press(&mut h, Key::ArrowUp);
    assert_eq!(h.state().composer(), "한");
    let done = ImeEvent::Commit("한".into());
    h.input_mut().events.push(Event::Ime(done));
    h.run_steps(3);
    assert_eq!(h.state().composer(), "한");
    // Nor with Shift, or while something is attached.
    h.state_mut().prompt.clear();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowUp);
    h.run_steps(3);
    let long = "x".repeat(40 * 1024);
    assert!(h.state_mut().documents.paste(&long, ""));
    press(&mut h, Key::ArrowUp);
    assert_eq!(h.state().composer(), "");
    assert!(h.state().recall.back.is_none());
    Ok(())
}

#[test]
fn only_the_words_come_back() {
    let peer = Target::Chat(Uuid::new_v4());
    let parser = Mention::new("Parser", peer, "ruca-session").unwrap();
    let quoted = Quote::from_message("An answer", Some(Provider::Claude)).unwrap();
    let notes = notes(std::slice::from_ref(&parser));
    let sent = [
        "  Plain \n".to_owned(),
        "Plain".into(),
        quoted.wrap("Mine"),
        quoted.wrap(""),
        "Read it\n\nAttachment: notes.txt\nTheirs".into(),
        "\n\nAttachment: notes.txt\nTheirs".into(),
        "Move it\n\nNotes on a.png (numbered marks in the attached image):\n1. here".into(),
        "Notes on a.png (numbered marks in the attached image):\n1. here".into(),
        format!("Ask @\"Parser\"{notes}"),
        "/compact".into(),
    ];
    let named = format!("Ask @\"Parser\"{notes}");
    let said = ["Plain", "Mine", "Read it", "Move it", &named, "/compact"];
    assert_eq!(written(sent.iter().map(|sent| &**sent)), said);

    // The chat it names is mentioned again when this is sent.
    let mut mentions = crate::chat::mentions::Mentions::default();
    let chat = Some(Uuid::new_v4());
    let shown = mentions.restore(chat, "", &named);
    assert_eq!(shown, "Ask @\"Parser\"");
    assert_eq!(mentions.named(chat, &shown)[0].target, peer);
}
