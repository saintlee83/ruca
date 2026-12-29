use super::*;
use crate::{
    chat::{
        Provider, Store,
        documents::tests::{Fixture, Window, wait},
        drafts::tests::restart,
    },
    image_decode::fixtures::raster,
};
use eframe::egui;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use egui_winit::clipboard;
use ruca_sessions::chat::files;
use std::{fs, path::PathBuf, sync::mpsc, time::Duration};

fn open<'a>(h: &'a mut Window, f: &Fixture) -> &'a mut Chat {
    h.state_mut().conversations.get_mut(&f.id).unwrap()
}

/// Whether the message box holds `words`. After a start the chat can take a moment to open.
fn holds(h: &Window, f: &Fixture, words: &str) -> bool {
    let chat = h.state().conversations.get(&f.id);
    chat.is_some_and(|chat| chat.composer() == words)
}

fn edit(h: &mut Window) {
    wait(h, |h| h.query_by_label("Edit message").is_some());
    h.get_by_label("Edit message").click();
    h.run_steps(4);
}

#[test]
fn what_is_attached_to_a_queued_message_comes_off_and_on_while_it_is_edited() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let picture = |name: &str| {
        let path = f.path.join(name);
        image::RgbImage::new(40, 30).save(&path).unwrap();
        path
    };
    let file = |name: &str| -> io::Result<PathBuf> {
        let path = root.path().join(name);
        fs::write(&path, name)?;
        Ok(path)
    };
    let all = vec![picture("one.png"), picture("two.png"), file("report.bin")?];
    f.picker(&mut h, all);
    h.get_by_label("Attach a copy").click();
    wait(&mut h, |h| {
        f.chat(h).documents.ready() && f.chat(h).pictures.ready()
    });
    f.submit(&mut h);
    let before = f.queued()?.pop().unwrap();
    assert_eq!(before.image_attachments.len(), 2);

    edit(&mut h);
    for name in ["Take off picture 1", "Take off report.bin"] {
        h.get_by_label(name).click_accesskit();
        h.run_steps(3);
    }
    // Its own buttons are above those of the message box.
    h.get_all_by_label("Attach files")
        .next()
        .unwrap()
        .click_accesskit();
    h.run_steps(2);
    let ctx = h.ctx.clone();
    let more = vec![picture("three.png"), file("notes.bin")?];
    h.state_mut().mock_selected_files(&ctx, more);
    h.run_steps(4);
    h.get_by_label("Attach a copy").click_accesskit();
    wait(&mut h, |h| f.chat(h).editing.as_ref().unwrap().ready());
    // What is dropped on the chat goes there too.
    let four = picture("four.png");
    f.drop_at(&mut h, 700., vec![four]);
    wait(&mut h, |h| {
        let edit = f.chat(h).editing.as_ref().unwrap();
        edit.more.pictures.count() == 2 && edit.ready()
    });
    assert!(f.chat(&h).documents.is_empty() && f.chat(&h).pictures.is_empty());
    h.get_by_label("Save").click_accesskit();
    wait(&mut h, |h| f.chat(h).editing.is_none());

    let after = f.queued()?.pop().unwrap();
    assert_eq!((after.id, after.revision), (before.id, 2));
    assert_eq!(after.image_attachments.len(), 3);
    assert_eq!(after.image_attachments[0], before.image_attachments[1]);
    let (body, files) = files::split(&after.prompt);
    assert_eq!((body, files.len()), ("Review", 1));
    assert_eq!(fs::read_to_string(&files[0].path)?, "notes.bin");
    // What came off is in no message, and gone.
    assert_eq!(f.store.chats()?.attachments(f.id)?.len(), 4);

    // Without words, what is left says so. A failure leaves the edit as it is.
    edit(&mut h);
    open(&mut h, &f).editing.as_mut().unwrap().write("");
    let first = "Take off picture 1";
    for name in [first, first, "Take off notes.bin"] {
        h.get_by_label(name).click_accesskit();
        h.run_steps(3);
    }
    let db = f.store.chats()?;
    let editing = open(&mut h, &f).editing.as_mut().unwrap();
    let other = std::mem::replace(&mut editing.images[0], Uuid::new_v4());
    h.get_by_label("Save").click_accesskit();
    wait(&mut h, |h| {
        f.chat(h)
            .editing
            .as_ref()
            .is_some_and(|edit| edit.more.error.is_some())
    });
    assert_eq!(f.queued()?.pop().unwrap().revision, 2);
    open(&mut h, &f).editing.as_mut().unwrap().images[0] = other;
    h.get_by_label("Save").click_accesskit();
    wait(&mut h, |h| f.chat(h).editing.is_none());
    let last = db.queue_list(f.id)?.pop().unwrap();
    assert_eq!(last.prompt, "See the attached picture.");
    assert_eq!(last.image_attachments, [other]);
    // They are Ruca's words, and go with the picture they stand for.
    edit(&mut h);
    assert_eq!(f.chat(&h).editing.as_ref().unwrap().message(), last.prompt);
    h.get_by_label("Take off picture 1").click_accesskit();
    h.run_steps(3);
    let editing = f.chat(&h).editing.as_ref().unwrap();
    assert!(editing.message().is_empty() && !editing.ready());
    Ok(())
}

#[test]
fn an_address_over_words_of_a_queued_message_links_them() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    f.store.chats()?.queue_add(f.id, "docs".into())?;
    edit(&mut h);
    // Its own box is above the message box.
    h.get_all_by_role(egui::accesskit::Role::MultilineTextInput)
        .next()
        .unwrap()
        .focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(2);
    let url = "https://a.test/".to_owned();
    h.input_mut().events.push(egui::Event::Paste(url));
    h.run_steps(3);
    let words = &f.chat(&h).editing.as_ref().unwrap().words;
    assert_eq!(words, "[docs](https://a.test/)");
    Ok(())
}

#[test]
fn an_edit_that_ends_with_ruca_comes_back_into_the_message_box_once() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
    chat.prompt.clear();
    f.store.chats()?.queue_add(f.id, "one".into())?;
    // One that was only looked at has nothing to bring back.
    edit(&mut h);
    let mut h = restart(h)?;
    wait(&mut h, |h| h.query_by_label("Edit message").is_some());
    assert_eq!(f.chat(&h).composer(), "");

    edit(&mut h);
    let words = "one, but better";
    open(&mut h, &f).editing.as_mut().unwrap().write(words);
    // Before it is known what was kept for it, nothing is, and Ruca asks before it quits.
    wait(&mut h, |h| {
        !f.chat(h).editing.as_ref().unwrap().loses_words()
    });
    let mut h = restart(h)?;
    wait(&mut h, |h| holds(h, &f, words));
    assert_eq!(f.queued()?.pop().unwrap().prompt, "one");
    // From there it is a draft like any other.
    let mut h = restart(h)?;
    wait(&mut h, |h| holds(h, &f, words));

    // One that is saved or given up is over, also if Ruca ends while its files are stored.
    for (done, files, steps) in [("Save", 0, 3), ("Save", 1, 1), ("Cancel", 0, 3)] {
        edit(&mut h);
        let editing = open(&mut h, &f).editing.as_mut().unwrap();
        editing.write(&format!("{done} {files}"));
        editing.was.1 = files;
        h.run_steps(3);
        h.get_by_label(done).click_accesskit();
        h.run_steps(steps);
        h = restart(h)?;
        wait(&mut h, |h| holds(h, &f, words));
        h.run_steps(20);
        assert_eq!(f.chat(&h).composer(), words, "{done}");
    }
    assert_eq!(f.queued()?.pop().unwrap().prompt, "Save 1");
    Ok(())
}

#[test]
fn an_edit_waits_for_its_chat_and_its_words_outlive_the_message() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let chats = store.chats()?;
    let (id, other) = (
        chats.create(root.path(), Provider::Codex)?,
        chats.create(root.path(), Provider::Codex)?,
    );
    let row = chats.queue_add(id, "one".into())?;
    chats.set_queue_paused(id, true, &chats.queue_review(id)?.delivery.version)?;
    let (sessions, cwd) = (store.clone(), root.path().to_owned());
    let mut width = "comfortable".to_owned();
    let mut h = Harness::builder()
        .with_size(egui::vec2(900., 860.))
        .build_ui_state(
            move |ui, chat: &mut Chat| {
                chat.show(ui, &sessions, &cwd, &mut width, None);
                image_paste::finish_paste_frame(ui.ctx());
            },
            Chat::of(id),
        );
    image_paste::install_image_paste(&h.ctx);
    let until = |h: &mut Harness<'_, Chat>, what: &str, done: &dyn Fn(&Chat) -> bool| {
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while !done(h.state()) {
            assert!(std::time::Instant::now() < end, "still waiting: {what}");
            std::thread::sleep(Duration::from_millis(10));
            h.state_mut().updated = None;
            h.run_steps(1);
        }
    };
    until(&mut h, "the queue", &|chat| !chat.queued.is_empty());
    h.run_steps(2);
    h.get_by_label("Edit message").click();
    h.run_steps(3);
    h.state_mut().editing.as_mut().unwrap().write("one, better");
    assert_eq!(chats.queue_holds(id)?.len(), 1);
    // This picture is not read before the edit is back in the message box.
    let (release, picture) = mpsc::channel();
    let read = move || picture.recv().map_err(io::Error::other);
    h.run_steps(1);
    let words = h
        .get_all_by_role(egui::accesskit::Role::MultilineTextInput)
        .next()
        .unwrap();
    assert_eq!(
        words.accesskit_node().value().as_deref(),
        Some("one, better")
    );
    words.focus();
    h.run_steps(3);
    image_paste::inject(&h.ctx, Box::new(read));
    let marker = clipboard::paste_event(&h.ctx, None, false);
    h.input_mut().events.push(marker.unwrap());
    h.run_steps(3);
    let pictures = |edit: &Edit| edit.more.pictures.count();
    assert_eq!(h.state().editing.as_ref().map(pictures), Some(1));

    // Another chat of the pane sees nothing of it, and the message may go meanwhile.
    h.state_mut().open(other);
    h.run_steps(4);
    assert!(h.state().editing.is_none() && h.state().composer().is_empty());
    assert!(chats.queue_holds(id)?.is_empty());
    h.state_mut().open(id);
    let held = || chats.queue_holds(id).is_ok_and(|held| held.len() == 1);
    until(&mut h, "the edit", &|chat| {
        let edit = chat.editing.as_ref();
        edit.is_some_and(|edit| edit.words == "one, better" && pictures(edit) == 1) && held()
    });

    h.state_mut().open(other);
    chats.queue_edit(id, row.id, 1, None)?;
    h.run_steps(4);
    h.state_mut().prompt = "mine".into();
    h.state_mut().open(id);
    until(&mut h, "the words", &|chat| chat.editing.is_none());
    assert_eq!(h.state().composer(), "one, better");
    h.run_steps(4);
    assert_eq!(h.state().pictures.count(), 1);
    assert!(!h.state().pictures.ready());
    release
        .send(raster(image::ImageFormat::Png, 13, 17))
        .unwrap();
    until(&mut h, "the picture", &|chat| chat.pictures.ready());
    assert_eq!(h.state().pictures.count(), 1);
    h.state_mut().open(other);
    h.run_steps(4);
    assert_eq!(h.state().composer(), "mine");
    assert!(h.state().pictures.is_empty());
    Ok(())
}

#[test]
fn a_file_of_the_explorer_can_be_dragged_to_the_message_that_is_edited() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    fs::write(f.path.join("alpha.txt"), "alpha")?;
    f.store.chats()?.queue_add(f.id, "one".into())?;
    let app = h.state_mut();
    app.right_sidebar_open = true;
    app.activity = crate::right_sidebar::Activity::Explorer;
    app.explorer.as_mut().unwrap().refresh();
    edit(&mut h);
    wait(&mut h, |h| h.query_by_label("alpha.txt").is_some());
    let from = h.get_by_label("alpha.txt").rect().center();
    let save = h.get_by_label("Save").rect().center();
    for (at, pressed) in [
        (from, Some(true)),
        (from - egui::vec2(18., 0.), None),
        (save - egui::vec2(0., 30.), None),
        (save - egui::vec2(0., 30.), Some(false)),
    ] {
        let modifiers = egui::Modifiers::NONE;
        let button = egui::PointerButton::Primary;
        h.input_mut().events.push(egui::Event::PointerMoved(at));
        if let Some(pressed) = pressed {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos: at,
                pressed,
                button,
                modifiers,
            });
        }
        h.run_steps(3);
    }
    h.get_by_label("Remove file alpha.txt");
    assert!(f.chat(&h).documents.is_empty());
    h.get_by_label("Use @reference").click_accesskit();
    wait(&mut h, |h| f.chat(h).editing.as_ref().unwrap().ready());
    h.get_by_label("Save").click_accesskit();
    wait(&mut h, |h| f.chat(h).editing.is_none());
    assert_eq!(f.queued()?.pop().unwrap().prompt, "one\n@alpha.txt");
    Ok(())
}
