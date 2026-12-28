//! What is attached to an answer goes with it, and stays with the user if it does not count.
use super::super::tests::{Fixture, Window, press, says, until, write};
use crate::{
    chat::{asks::Asks, documents::tests as desktop},
    image_decode::fixtures::raster,
    job::Job,
    terminal::image_paste,
};
use eframe::egui::{self, Event, ImeEvent, accesskit::Role};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_winit::clipboard;
use image::ImageFormat;
use ruca_sessions::{Uuid, chat::files::split};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc,
};

const FIELD: &str = "Type your answer";
const CLIP: &str = "Attach files to this answer";
const ENDED: &str =
    "The agent stopped waiting before your answer was sent. What is listed here was not used.";

fn file(root: &Path, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    let path = root.join(name);
    fs::write(&path, bytes)?;
    Ok(path)
}

fn drop(h: &mut Window, files: &[&PathBuf]) {
    h.input_mut()
        .events
        .push(Event::PointerMoved(egui::pos2(180., 300.)));
    let files = files.iter().map(|&path| egui::DroppedFile {
        path: Some(path.clone()),
        ..Default::default()
    });
    h.input_mut().dropped_files.extend(files);
    h.run_steps(3);
}

fn has(h: &Window, label: &str) -> bool {
    h.query_by_label(label).is_some()
}

/// The notes of the files that one question's answer brings, checked against what is on the disk.
fn brought(answer: &Value, question: usize, bytes: &[&[u8]]) -> io::Result<String> {
    let other = answer["picked"][question]["other"].as_str().unwrap();
    let (words, files) = split(other);
    assert_eq!(files.len(), bytes.len(), "{other}");
    for (file, bytes) in files.iter().zip(bytes) {
        assert_eq!(fs::read(&file.path)?, *bytes, "{}", file.name);
    }
    Ok(words.to_owned())
}

fn asks(h: &mut Window) -> &mut Asks {
    &mut h.state_mut().asks
}

#[test]
fn files_go_with_the_question_they_were_dropped_on_and_show_in_the_transcript() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let (text, png) = (b"not text\0\xff", raster(ImageFormat::Png, 13, 17));
    let notes = file(root.path(), "메모 (1).bin", text)?;
    let shot = file(root.path(), "shot.png", &png)?;
    let item = f.ask(
        "AskUserQuestion",
        json!({"questions":[
            {"question":"Which color?","options":[{"label":"Red","description":"Warm"},{"label":"Blue"}]},
            {"question":"Which parts?","multiSelect":true,"options":[{"label":"Code"},{"label":"Tests"}]},
            {"question":"Why?","options":[{"label":"Speed"},{"label":"Size"}]}]}),
    );
    let mut h = f.window(root.path());
    h.state_mut().add_to_composer("My draft");
    until(&mut h, "the card", |h| says(h, "Which color?"));
    drop(&mut h, &[&notes]);
    // The same file is there once. The composer has none of it.
    drop(&mut h, &[&notes]);
    until(&mut h, "the file", |h| says(h, "메모 (1).bin · 10 B"));
    assert!(h.state().documents.is_empty() && h.state().pictures.is_empty());
    press(&mut h, "Red");
    until(&mut h, "the next question", |h| {
        !says(h, "메모 (1).bin · 10 B")
    });
    press(&mut h, "Code");
    write(&mut h, FIELD, "See these");
    drop(&mut h, &[&shot, &notes]);
    until(&mut h, "the picture", |h| {
        h.query_by_label_contains("shot.png · ").is_some()
    });
    press(&mut h, "Remove 메모 (1).bin from the answer");
    press(&mut h, "Next");
    // A file alone is an answer.
    drop(&mut h, &[&notes]);
    press(&mut h, "Submit");
    until(&mut h, "the answer", |_| f.answer(&item).is_some());
    let answer = f.answer(&item).unwrap();
    assert_eq!(brought(&answer, 0, &[text])?, "Red — Warm");
    assert_eq!(answer["picked"][0]["options"], json!([]));
    assert_eq!(brought(&answer, 1, &[&png])?, "See these");
    assert_eq!(answer["picked"][1]["options"], json!([0]));
    assert_eq!(brought(&answer, 2, &[text])?, "");

    let said = "You answered: Which color? → Red — Warm [메모 (1).bin]\n\
        Which parts? → Code, See these [shot.png]\nWhy? → [메모 (1).bin]";
    until(&mut h, "the row", |h| {
        says(h, said) && has(h, "Open image 1")
    });
    assert_eq!(h.query_all_by_label("메모 (1).bin · BIN, 10 B").count(), 2);
    assert!(h.query_by_label_contains("[Ruca file").is_none());
    assert_eq!(h.state().composer(), "My draft");
    assert!(!says(&h, ENDED));
    h.run_steps(4);
    h.get_by_label("Open image 1").click();
    until(&mut h, "the picture", |h| has(h, "Close preview"));
    Ok(())
}

#[test]
fn a_question_that_ended_gives_back_what_was_attached() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let ask = |text: &str| {
        let asked =
            json!({"questions":[{"question":text,"options":[{"label":"A"},{"label":"B"}]}]});
        f.ask("AskUserQuestion", asked)
    };
    let notes = file(root.path(), "notes.txt", b"text")?;
    let ready = |h: &Window| says(h, "notes.txt · 4 B");
    ask("First?");
    let mut h = f.window(root.path());
    h.state_mut().add_to_composer("My draft");
    until(&mut h, "the card", |h| says(h, "First?"));
    write(&mut h, FIELD, "Read this");
    drop(&mut h, &[&notes]);
    until(&mut h, "the file", ready);
    // Another device answers it, and the next question comes at once.
    f.db.execute(
        "UPDATE chat_asks SET state='answered',said='You answered: First? → A'",
        [],
    )
    .unwrap();
    let second = ask("Second?");
    until(&mut h, "the notice", |h| {
        says(h, ENDED) && says(h, "Second?")
    });
    assert!(ready(&h) && says(&h, "Read this"));
    assert_eq!(h.state().composer(), "My draft");
    press(&mut h, "B");
    until(&mut h, "the answer", |_| f.answer(&second).is_some());
    let answer = f.answer(&second).unwrap();
    assert_eq!(answer["picked"], json!([{"options":[1],"other":""}]));

    // Only the user puts it into the message. The button moves when the card goes.
    until(&mut h, "the end of the card", |h| {
        h.state().asks.card.is_none() && h.state().asks.work.is_none()
    });
    press(&mut h, "Add to message");
    assert_eq!(h.state().composer(), "My draft\n\nRead this");
    until(&mut h, "the copy", |h| has(h, "Copy · notes.txt · 4 B"));
    assert!(h.state().documents.ready() && !says(&h, ENDED));

    // The turn ends as the answer goes out: nothing of it stays in the store.
    ask("Third?");
    until(&mut h, "the card", |h| says(h, "Third?"));
    press(&mut h, "Remove file notes.txt");
    drop(&mut h, &[&notes]);
    until(&mut h, "the file", ready);
    until(&mut h, "Submit", |h| {
        !h.get_by_label("Submit").accesskit_node().is_disabled()
    });
    f.db.execute("UPDATE turns SET state='interrupted'", [])
        .unwrap();
    h.get_by_label("Submit").click();
    until(&mut h, "the notice", |h| says(h, ENDED) && ready(h));
    until(&mut h, "the job", |h| h.state().asks.work.is_none());
    let stored =
        f.db.query_row("SELECT count(*) FROM chat_attachments", [], |r| r.get(0));
    assert_eq!(stored, Ok(0));
    press(&mut h, "Dismiss");
    assert!(!says(&h, ENDED));
    Ok(())
}

#[test]
fn a_message_takes_no_more_files_of_an_answer_than_it_has_room_for() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let names: Vec<_> = (0..20).map(|n| format!("{n}.txt")).collect();
    let files = names.iter().map(|name| file(root.path(), name, b"text"));
    let files = files.collect::<io::Result<Vec<_>>>()?;
    let mut h = f.window(root.path());
    let end = |h: &mut Window, question: &str, files: &[PathBuf]| {
        let choices = json!([{"label":"A"},{"label":"B"}]);
        let asked = json!({"questions":[{"question":question,"options":choices}]});
        f.ask("AskUserQuestion", asked);
        until(h, "the card", |h| says(h, question));
        write(h, FIELD, question);
        drop(h, &files.iter().collect::<Vec<_>>());
        until(h, "the files", |h| {
            says(h, &format!("{}.txt · 4 B", files.len() - 1))
        });
        let sql = "UPDATE chat_asks SET state='answered',said='You answered: A'";
        f.db.execute(sql, []).unwrap();
        until(h, "the notice", |h| says(h, ENDED));
    };
    const FULL: &str = "Choose at most 16 files.";
    end(&mut h, "First?", &files[..10]);
    press(&mut h, "Add to message");
    assert!(!says(&h, ENDED) && !says(&h, FULL));
    end(&mut h, "Second?", &files[..9]);
    press(&mut h, "Add to message");
    // Three wait for room. The words went along, once.
    assert!(says(&h, ENDED) && says(&h, FULL));
    assert_eq!(h.state().documents.room(), 0);
    assert_eq!(h.state().composer(), "First?\n\nSecond?");
    for name in ["6.txt", "7.txt", "8.txt"] {
        assert!(has(&h, &format!("Remove {name} from the answer")), "{name}");
    }
    press(&mut h, "Remove 8.txt from the answer");
    for (room, name) in [(1, "Remove file 0.txt"), (2, "Remove file 1.txt")] {
        h.run_steps(4);
        h.get_all_by_label(name).next().unwrap().click();
        until(&mut h, name, |h| h.state().documents.room() == room);
    }
    press(&mut h, "Add to message");
    assert!(!says(&h, ENDED) && !says(&h, FULL));
    assert_eq!(h.state().documents.room(), 0);
    assert_eq!(h.state().composer(), "First?\n\nSecond?");
    Ok(())
}

#[test]
fn what_only_has_the_name_of_a_picture_is_shown_as_a_file() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let png = raster(ImageFormat::Png, 13, 17);
    let shot = file(root.path(), "shot.png", &png)?;
    let text = file(root.path(), "text.png", b"text")?;
    let asked =
        json!({"questions":[{"question":"Which?","options":[{"label":"A"},{"label":"B"}]}]});
    f.ask("AskUserQuestion", asked);
    let mut h = f.window(root.path());
    until(&mut h, "the card", |h| says(h, "Which?"));
    drop(&mut h, &[&text, &shot]);
    until(&mut h, "the files", |h| {
        says(h, "text.png · 4 B") && h.query_by_label_contains("shot.png · ").is_some()
    });
    press(&mut h, "Submit");
    until(&mut h, "the file", |h| says(h, "text.png · PNG, 4 B"));
    // The other one is the only picture, which its preview goes by too.
    until(&mut h, "the picture", |h| {
        has(h, "Open image 1") && !has(h, "Open image 2")
    });
    h.run_steps(4);
    h.get_by_label("Open image 1").click();
    until(&mut h, "the preview", |h| has(h, "Close preview"));
    Ok(())
}

#[test]
fn a_file_that_cannot_go_is_told_and_an_answer_that_failed_keeps_all() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let item = f.codex(
        json!({"method":"question.asked","params":{"id":"que_1","questions":[
        {"question":"Which?","options":[{"label":"One"}],"custom":false},
        {"question":"What else?","options":[]}]}}),
    );
    let paths = (0..12).map(|n| file(root.path(), &format!("{n}.txt"), b"text"));
    let paths = paths.collect::<io::Result<Vec<_>>>()?;
    let mut h = f.window(root.path());
    until(&mut h, "the card", |h| says(h, "Which?"));
    // This one takes a choice only, so the file is for the message.
    assert!(!has(&h, CLIP));
    drop(&mut h, &[&paths[0]]);
    assert!(!h.state().documents.is_empty());
    press(&mut h, "Skip");
    drop(&mut h, &paths.iter().collect::<Vec<_>>());
    until(&mut h, "the limit", |h| {
        says(h, "An answer takes up to 10 files.") && says(h, "9.txt · 4 B")
    });
    assert!(!says(&h, "10.txt · 4 B"));
    // Nor is one too many left out in silence when one that is there comes after it.
    drop(&mut h, &[&paths[10], &paths[9]]);
    assert!(says(&h, "An answer takes up to 10 files."));
    h.get_by_label("Remove 0.txt from the answer")
        .scroll_to_me();
    press(&mut h, "Remove 0.txt from the answer");
    drop(&mut h, &[&root.path().join("gone.txt")]);
    until(&mut h, "the reason", |h| {
        h.query_by_label_contains("gone.txt: ").is_some()
    });
    h.run_steps(30);
    assert!(h.get_by_label("Submit").accesskit_node().is_disabled());
    assert!(says(&h, "Remove the file that cannot be attached."));
    press(&mut h, "Back");
    press(&mut h, "Skip");
    press(&mut h, "Remove gone.txt from the answer");

    fs::write(&paths[9], "changed")?;
    press(&mut h, "Submit");
    until(&mut h, "the error", |h| {
        h.query_by_label_contains("The answer was not sent. Try again. 9.txt: ")
            .is_some()
    });
    assert_eq!(f.answer(&item), None);
    let stored =
        f.db.query_row("SELECT count(*) FROM chat_attachments", [], |r| r.get(0));
    assert_eq!(stored, Ok(0));
    // Choosing it again takes it as it is now.
    drop(&mut h, &[&paths[9]]);
    until(&mut h, "the file", |h| says(h, "9.txt · 7 B"));
    press(&mut h, "Submit");
    until(&mut h, "the answer", |_| f.answer(&item).is_some());
    let mut bytes = vec![b"text".as_slice(); 8];
    bytes.push(b"changed");
    brought(&f.answer(&item).unwrap(), 1, &bytes)?;
    Ok(())
}

#[test]
fn a_draft_with_files_waits_while_another_chat_is_open() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let notes = file(root.path(), "notes.txt", b"text")?;
    let asked = json!({"questions":[{"question":"Why?","options":[{"label":"A"},{"label":"B"}]}]});
    f.ask("AskUserQuestion", asked);
    let mut h = f.window(root.path());
    until(&mut h, "the card", |h| says(h, "Why?"));
    write(&mut h, FIELD, "Because");
    drop(&mut h, &[&notes]);
    until(&mut h, "the file", |h| says(h, "notes.txt · 4 B"));
    let chat = h.state().current;
    let other = Uuid::new_v4();
    asks(&mut h).switch(chat, Some(other));
    assert!(asks(&mut h).card.is_none() && asks(&mut h).left.is_empty());
    asks(&mut h).switch(Some(other), chat);
    h.run_steps(4);
    assert!(says(&h, "notes.txt · 4 B") && says(&h, "Because"));
    // It was gone for a while, so a click meant for the other chat does nothing.
    assert!(asks(&mut h).card.as_ref().unwrap().since.is_some());
    Ok(())
}

#[test]
fn a_picture_is_pasted_beside_words_that_are_still_composed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let asked = json!({"questions":[{"question":"왜?","options":[{"label":"A"},{"label":"B"}]}]});
    let item = f.ask("AskUserQuestion", asked);
    let mut h = f.window(root.path());
    image_paste::install_image_paste(&h.ctx);
    until(&mut h, "the card", |h| says(h, "왜?"));
    write(&mut h, FIELD, "이 ");
    let ime = |h: &mut Window, event| {
        h.input_mut().events.push(Event::Ime(event));
        h.run_steps(2);
    };
    ime(&mut h, ImeEvent::Enabled);
    ime(&mut h, ImeEvent::Preedit("그리".into()));
    let png = raster(ImageFormat::Png, 13, 17);
    let bytes = png.clone();
    image_paste::inject(&h.ctx, Box::new(move || Ok(bytes)));
    let marker = clipboard::paste_event(&h.ctx, None, false);
    h.input_mut()
        .events
        .push(marker.expect("the answer's field takes a picture"));
    until(&mut h, "the picture", |h| {
        h.query_by_label_contains("Pasted image.png · ").is_some()
    });
    ime(&mut h, ImeEvent::Preedit("그림".into()));
    ime(&mut h, ImeEvent::Commit("그림".into()));
    // Another one that was copied with words.
    let bytes = png.clone();
    image_paste::inject_beside(&h.ctx, Box::new(move || Ok(bytes)));
    let words = clipboard::paste_event(&h.ctx, Some("이야".into()), false);
    h.input_mut().events.push(words.unwrap());
    until(&mut h, "both pictures", |h| {
        h.query_all_by_label_contains("Pasted image.png · ").count() == 2
    });
    assert!(h.state().pictures.is_empty());
    press(&mut h, "Submit");
    until(&mut h, "the answer", |_| f.answer(&item).is_some());
    let answer = f.answer(&item).unwrap();
    assert_eq!(brought(&answer, 0, &[&png, &png])?, "이 그림이야");
    Ok(())
}

#[test]
fn copied_files_go_to_the_answer_or_the_message_that_has_the_keyboard() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let asked = json!({"questions":[{"question":"Why?","options":[{"label":"A"},{"label":"B"}]}]});
    let item = f.ask("AskUserQuestion", asked);
    let png = raster(ImageFormat::Png, 13, 17);
    let files = [
        file(root.path(), "메모.bin", b"notes")?,
        file(root.path(), "shot.png", &png)?,
    ];
    let mut h = f.window(root.path());
    image_paste::install_image_paste(&h.ctx);
    until(&mut h, "the card", |h| says(h, "Why?"));
    let paste = |h: &mut Window| {
        image_paste::copy_files(&h.ctx, &files);
        let event = clipboard::paste_event(&h.ctx, Some("메모.bin\nshot.png".into()), false);
        h.input_mut().events.push(event.unwrap());
        h.run_steps(3);
    };
    write(&mut h, FIELD, "See");
    paste(&mut h);
    until(&mut h, "the files", |h| {
        says(h, "메모.bin · 5 B") && h.query_by_label_contains("shot.png · ").is_some()
    });
    assert!(h.state().documents.is_empty() && h.state().pictures.is_empty());
    let composer = h.state().composer_input.unwrap();
    h.ctx.memory_mut(|m| m.request_focus(composer));
    h.run_steps(3);
    paste(&mut h);
    assert!(!h.state().documents.is_empty() && !h.state().pictures.is_empty());
    assert_eq!(h.state().composer(), "");
    press(&mut h, "Submit");
    until(&mut h, "the answer", |_| f.answer(&item).is_some());
    let answer = f.answer(&item).unwrap();
    assert_eq!(brought(&answer, 0, &[b"notes", &png])?, "See");
    Ok(())
}

#[test]
fn a_card_is_not_changed_while_its_files_are_sent() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let question = |text: &str| json!({"question":text,"options":[{"label":"A"},{"label":"B"}]});
    let asked = json!({"questions":[question("First?"),question("Then?")]});
    let item = f.ask("AskUserQuestion", asked);
    let mut h = f.window(root.path());
    image_paste::install_image_paste(&h.ctx);
    until(&mut h, "the card", |h| says(h, "First?"));
    write(&mut h, FIELD, "");
    let (go, wait) = mpsc::channel();
    image_paste::inject(
        &h.ctx,
        Box::new(move || wait.recv().map_err(io::Error::other)),
    );
    let marker = clipboard::paste_event(&h.ctx, None, false);
    h.input_mut()
        .events
        .push(marker.expect("the answer's field takes a picture"));
    h.run_steps(2);
    // A choice does not go on by itself without it.
    press(&mut h, "A");
    h.run_steps(4);
    assert!(says(&h, "Question 1 of 2"));
    write(&mut h, FIELD, "Look");
    press(&mut h, "Next");
    assert!(says(&h, "Question 1 has a file that is not ready."));
    // The last choice does not send the answer without it.
    press(&mut h, "A");
    assert!(h.state().asks.work.is_none() && says(&h, "Question 2 of 2"));
    // It gets ready while another question is shown.
    go.send(raster(ImageFormat::Png, 13, 17)).unwrap();
    until(&mut h, "Submit", |h| {
        !h.get_by_label("Submit").accesskit_node().is_disabled()
    });
    press(&mut h, "Back");

    // An answer on its way.
    let (done, wait) = mpsc::channel();
    let job = Job::start(&h.ctx, move || wait.recv().map_err(io::Error::other));
    asks(&mut h).work = Some((item.parse().unwrap(), job));
    h.run_steps(2);
    assert!(says(&h, "Sending your answer with its files…"));
    let remove = "Remove Pasted image.png from the answer";
    for label in ["A", FIELD, CLIP, remove, "Next", "Dismiss"] {
        let node = h.get_by_label(label).accesskit_node();
        assert!(node.is_disabled(), "{label}");
    }
    done.send(false).unwrap();
    until(&mut h, "the notice", |h| says(h, ENDED) && says(h, "Look"));
    press(&mut h, remove);
    assert!(says(&h, ENDED) && !has(&h, remove));
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_pipe_with_the_name_of_a_picture_is_refused_and_not_waited_for() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let pipe = root.path().join("pipe.png");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status()?;
    assert!(made.success());
    let asked = json!({"questions":[{"question":"Why?","options":[{"label":"A"},{"label":"B"}]}]});
    f.ask("AskUserQuestion", asked);
    let mut h = f.window(root.path());
    until(&mut h, "the card", |h| says(h, "Why?"));
    drop(&mut h, &[&pipe]);
    until(&mut h, "the reason", |h| {
        h.query_by_label_contains("pipe.png: Choose a regular")
            .is_some()
    });
    Ok(())
}

#[test]
fn the_button_attaches_to_the_question_shown_and_the_keyboard_takes_files_off() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = desktop::Fixture::new(root.path())?;
    let db = f.store.chats()?;
    let profile = h.state().store.profile_dir();
    let sql = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
    let request = json!({"method":"item/tool/requestUserInput","params":{"questions":[
        {"id":"a","header":"H","question":"First?","isOther":true,"isSecret":false,"options":null},
        {"id":"b","header":"H","question":"Then?","isOther":true,"isSecret":false,"options":null}]}});
    let item = Uuid::new_v4().to_string();
    let insert = "INSERT INTO chat_asks(item,chat,session,created,label,request,state)
        SELECT ?1,chat,session,1,'Q',?2,'pending' FROM turns";
    sql.execute(insert, [&item, &request.to_string()]).unwrap();
    let (one, two) = (
        file(root.path(), "one.txt", b"1")?,
        file(root.path(), "two.txt", b"2")?,
    );
    let shown = |h: &desktop::Window, text: &str| h.query_all_by_value(text).next().is_some();
    desktop::wait(&mut h, |h| {
        h.query_by_label(CLIP)
            .is_some_and(|clip| !clip.accesskit_node().is_disabled())
    });
    assert_eq!(h.get_by_label(CLIP).accesskit_node().role(), Role::Button);
    h.get_by_label(CLIP).click();
    h.run_steps(2);
    let ctx = h.ctx.clone();
    h.state_mut().mock_selected_files(&ctx, vec![one, two]);
    desktop::wait(&mut h, |h| {
        shown(h, "one.txt · 1 B") && shown(h, "two.txt · 1 B")
    });
    assert!(f.chat(&h).documents.is_empty());

    // From the field over the button to the files.
    h.get_by_label(FIELD).click();
    h.run_steps(2);
    for _ in 0..2 {
        h.key_press(egui::Key::Tab);
        h.run_steps(2);
    }
    assert!(
        h.get_by_label("Remove one.txt from the answer")
            .accesskit_node()
            .is_focused()
    );
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(!shown(&h, "one.txt · 1 B") && h.get_by_label(FIELD).accesskit_node().is_focused());
    h.get_by_label("Next").click();
    h.run_steps(3);
    assert!(!shown(&h, "two.txt · 1 B"));
    desktop::wait(&mut h, |h| {
        !h.get_by_label("Submit").accesskit_node().is_disabled()
    });
    h.get_by_label("Submit").click();
    desktop::wait(&mut h, |_| {
        db.asks(f.id, None).is_ok_and(|asks| asks.is_empty())
    });
    let ask = db.asks(f.id, Some(1..=u64::MAX >> 1))?.remove(0);
    assert_eq!(ask.said, "You answered: First? → [two.txt]");
    assert_eq!(fs::read(&ask.files[0].path)?, b"2");
    Ok(())
}

#[test]
fn an_answer_names_no_file_that_was_cleaned_up_while_the_computer_slept() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let asked = json!({"questions":[{"question":"Why?","options":[{"label":"A"},{"label":"B"}]}]});
    let item = f.ask("AskUserQuestion", asked);
    let chats = f.sessions.chats()?;
    let copies = ["one", "two"]
        .map(|name| super::Copy::held(super::pictures::File::saved(name.into(), b"text".to_vec())));
    let send = || {
        let of = (f.id, item.parse().unwrap());
        super::answer(&chats, of, vec![Default::default()], &[copies.to_vec()])
    };
    // Days go by once the first one is stored.
    let slept = "CREATE TRIGGER slept AFTER INSERT ON chat_attachments
        BEGIN UPDATE chat_attachments SET updated=1 WHERE id!=NEW.id; END";
    f.db.execute_batch(slept).unwrap();
    assert!(send().is_err() && f.answer(&item).is_none());
    f.db.execute_batch("DROP TRIGGER slept").unwrap();
    assert!(send()?);
    assert_eq!(
        brought(&f.answer(&item).unwrap(), 0, &[b"text", b"text"])?,
        ""
    );
    Ok(())
}

#[test]
fn ten_files_leave_room_for_the_buttons_of_a_narrow_chat() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let question =
        |n| json!({"question":format!("Part {n}?"),"options":[{"label":"A"},{"label":"B"}]});
    let asked = json!({"questions":(1..=10).map(question).collect::<Vec<_>>()});
    f.ask("AskUserQuestion", asked);
    let mut h = f.window(root.path());
    h.set_size(egui::vec2(360., 560.));
    until(&mut h, "the card", |h| says(h, "Question 1 of 10"));
    let long = "a very long name of a file ".repeat(6);
    let paths = (0..10).map(|n| file(root.path(), &format!("{long}{n}.txt"), b"text"));
    let paths = paths.collect::<io::Result<Vec<_>>>()?;
    drop(&mut h, &paths.iter().collect::<Vec<_>>());
    until(&mut h, "the files", |h| {
        says(h, &format!("{long}9.txt · 4 B"))
    });
    h.run_steps(4);
    // The last one is in view.
    let last = h.query_all_by_label_contains(" from the answer").last();
    let last = last.unwrap().rect();
    let above = h.get_by_label(FIELD).rect().bottom();
    assert!(last.top() > above && last.bottom() < above + 110. && last.height() > 12.);
    let window = h.ctx.screen_rect();
    for label in [CLIP, "Next", "Dismiss", FIELD] {
        let rect = h.get_by_label(label).rect();
        assert!(window.contains_rect(rect), "{label} {rect:?}");
    }
    assert!(last.right() < window.right());
    for page in 2..=10 {
        press(&mut h, if page == 2 { "Next" } else { "Skip" });
        assert!(says(&h, &format!("Question {page} of 10")));
    }
    assert!(has(&h, "Submit"));
    Ok(())
}
