use crate::chat::{
    Chat,
    documents::tests::{Fixture, Window, wait},
    drafts::tests::{second, written},
    egui::{self, Event},
};
use egui_kittest::kittest::Queryable;
use std::{fs, io};

const MARK: &str = "unique-pasted-words";

fn chat<'a>(h: &'a mut Window, f: &Fixture) -> &'a mut Chat {
    h.state_mut().conversations.get_mut(&f.id).unwrap()
}

/// Whether the file of the drafts has these bytes anywhere.
fn stored(h: &Window, part: &[u8]) -> bool {
    let file = "chat-drafts/text.sqlite3";
    let bytes = fs::read(h.state().store.profile_dir().join(file)).unwrap();
    bytes.windows(part.len()).any(|some| some == part)
}

/// Attaches a picture, a long paste and a file by its path. Gives the bytes of the picture.
fn attach(h: &mut Window, f: &Fixture) -> io::Result<Vec<u8>> {
    let picture = f.path.join("synthetic.png");
    image::RgbaImage::from_fn(40, 40, |x, y| {
        image::Rgba([(x * 7) as u8, (y * 5) as u8, (x * y) as u8, 255])
    })
    .save(&picture)
    .unwrap();
    f.picker(h, vec![picture.clone(), f.path.join("notes")]);
    h.get_by_label("Use @reference").click();
    let input = f.chat(h).composer_input.unwrap();
    h.ctx.memory_mut(|m| m.request_focus(input));
    h.run_steps(1);
    let paste = format!("{MARK} {}", "x ".repeat(40_000));
    h.input_mut().events.push(Event::Paste(paste));
    wait(h, |h| {
        let chat = f.chat(h);
        chat.pictures.count() == 1 && chat.pictures.ready() && chat.documents.ready()
    });
    written(h.state());
    h.run_steps(1);
    let bytes = f.chat(h).pictures.snapshot()?[0].0.bytes.to_vec();
    // Nothing else has it any more.
    fs::remove_file(picture)?;
    Ok(bytes)
}

fn back(h: &mut Window, f: &Fixture) {
    h.set_size(egui::vec2(1500., 980.));
    wait(h, |h| {
        let chat = h.state().conversations.get(&f.id);
        chat.is_some_and(|chat| {
            chat.composer() == "Review"
                && chat.pictures.count() == 1
                && chat.pictures.ready()
                && chat.documents.ready()
        })
    });
}

#[test]
fn a_message_comes_back_whole_after_a_crash_and_is_gone_from_the_disk_once_sent() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut crashed, f) = Fixture::new(root.path())?;
    let picture = attach(&mut crashed, &f)?;
    assert!(!f.chat(&crashed).loses_words());
    assert!(stored(&crashed, MARK.as_bytes()) && stored(&crashed, &picture[60..90]));

    // No frame of the first window says that it ends.
    let mut h = second(&crashed)?;
    back(&mut h, &f);
    assert_eq!(f.chat(&h).pictures.snapshot()?[0].0.bytes[..], picture[..]);
    h.get_by_label_contains("Pasted text · ");
    h.get_by_label("Reference · @notes");
    assert!(!f.chat(&h).loses_words());
    f.submit(&mut h);
    written(h.state());
    let sent = f.queued()?;
    assert_eq!((sent.len(), sent[0].image_attachments.len()), (1, 1));
    assert!(sent[0].prompt.starts_with("Review") && sent[0].prompt.contains("@notes"));
    assert!(!stored(&h, MARK.as_bytes()) && !stored(&h, &picture[60..90]));
    assert!(!stored(&h, b"Review"));

    // The other window still shows the same message, and does not send it again by itself.
    assert_eq!(f.chat(&crashed).composer(), "Review");
    // The row of the queued message moves the button.
    wait(&mut crashed, |h| h.query_by_label("Queued (1)").is_some());
    f.submit(&mut crashed);
    assert_eq!(f.queued()?.len(), 1);
    crashed.get_by_label_contains("already sent from another tab or window");
    assert_eq!(f.chat(&crashed).composer(), "Review");
    // Nobody lost it, so it goes if that is what the user wants.
    f.submit(&mut crashed);
    assert_eq!(f.queued()?.len(), 2);
    Ok(())
}

#[test]
fn a_message_whose_window_ended_just_after_it_was_sent_does_not_come_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut crashed, f) = Fixture::new(root.path())?;
    let picture = attach(&mut crashed, &f)?;
    // The store has the message, and Ruca ends before the draft is gone.
    let ids = chat(&mut crashed, &f).recovery.sends();
    let chats = f.store.chats()?.of_draft(ids);
    chats.queue_add(f.id, "Review".into())?;
    let mut h = second(&crashed)?;
    h.run_steps(3);
    written(h.state());
    h.run_steps(3);
    let chat = f.chat(&h);
    assert!(chat.composer().is_empty() && chat.pictures.is_empty() && chat.documents.is_empty());
    assert!(!stored(&h, MARK.as_bytes()) && !stored(&h, &picture[60..90]));
    assert_eq!(f.queued()?.len(), 1);
    Ok(())
}

#[test]
fn what_is_taken_off_is_gone_from_the_disk_while_the_text_stays() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let picture = attach(&mut h, &f)?;
    h.get_by_label("Remove the image").click();
    h.run_steps(3);
    written(h.state());
    assert!(!stored(&h, &picture[60..90]) && stored(&h, MARK.as_bytes()));
    h.get_by_label_contains("Remove file Pasted text").click();
    h.run_steps(3);
    written(h.state());
    assert!(!stored(&h, MARK.as_bytes()) && stored(&h, b"Review"));
    assert!(!f.chat(&h).loses_words());
    Ok(())
}

#[test]
fn a_file_that_changed_since_is_not_sent_the_way_it_was_chosen_for() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    f.picker(&mut h, vec![f.path.join("notes")]);
    h.get_by_label("Use @reference").click();
    wait(&mut h, |h| f.chat(h).documents.ready());
    written(h.state());
    fs::write(f.path.join("notes"), "something else and longer")?;
    let mut h = second(&h)?;
    h.set_size(egui::vec2(1500., 980.));
    wait(&mut h, |h| {
        h.query_by_label("Refresh @reference").is_some()
            || h.query_by_label("Use @reference").is_some()
    });
    assert!(!f.chat(&h).documents.ready());
    assert!(f.queued()?.is_empty());
    h.run_steps(2);
    written(h.state());
    assert!(!f.chat(&h).loses_words(), "its path is still kept");
    Ok(())
}

#[test]
fn what_cannot_be_kept_is_said_and_counts_as_lost() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let input = f.chat(&h).composer_input.unwrap();
    h.ctx.memory_mut(|m| m.request_focus(input));
    h.run_steps(1);
    let paste = format!("OPENAI_API_KEY={MARK} {}", "x ".repeat(40_000));
    h.input_mut().events.push(Event::Paste(paste));
    wait(&mut h, |h| f.chat(h).documents.ready());
    written(h.state());
    h.run_steps(2);
    h.get_by_label(super::super::LEFT_OUT);
    assert!(f.chat(&h).loses_words());
    assert!(!stored(&h, MARK.as_bytes()) && stored(&h, b"Review"));
    Ok(())
}

#[test]
fn a_chat_of_the_same_pane_keeps_its_message_while_another_is_shown() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let picture = attach(&mut h, &f)?;
    let other = f
        .store
        .chats()?
        .create(&f.path, ruca_sessions::chat::Provider::Codex)?;
    // At once, before what was typed last is handed over by a frame.
    let pane = chat(&mut h, &f);
    pane.prompt.push_str(" it");
    pane.open(other);
    written(h.state());
    assert!(!f.chat(&h).loses_words());
    assert!(stored(&h, b"Review it") && stored(&h, &picture[60..90]));
    chat(&mut h, &f).open(f.id);
    h.run_steps(3);
    assert_eq!(f.chat(&h).composer(), "Review it");
    assert_eq!(f.chat(&h).pictures.count(), 1);
    assert!(!f.chat(&h).loses_words());
    Ok(())
}
