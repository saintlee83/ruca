use super::*;
use crate::chat::{Chat, Provider, Turn};
use egui::Key;
use egui_kittest::{Harness, kittest::Queryable};
use image::{ImageFormat, Rgb, RgbImage};
use mark::Mark;
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

fn fixture(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    RgbImage::from_pixel(240, 160, Rgb([230, 200, 145]))
        .save(&path)
        .unwrap();
    path
}

fn note(start: [f32; 2], end: [f32; 2], text: &str) -> Note {
    Note {
        mark: Mark::from_drag(start.into(), end.into()),
        text: text.into(),
    }
}

#[test]
fn copies_have_real_marks_stable_numbering_and_do_not_modify_originals() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let a = fixture(tmp.path(), "first.png");
    let b = fixture(tmp.path(), "second.jpg");
    let first = File::pick(&a)?;
    let second = File::pick(&b)?;
    let pin = note([0.5, 0.5], [0.5, 0.5], "Move label");
    let area = note([0.7, 0.7], [0.2, 0.2], "Choose\nthis box");
    let (text, files) = data::prepare(
        "Review".into(),
        vec![(first.clone(), vec![pin]), (second.clone(), vec![area])],
    )?;
    assert_eq!(
        text,
        "Review\n\nNotes on first.png (numbered marks in the attached image):\n1. Move label\n\nNotes on second.jpg (numbered marks in the attached image):\n2. Choose this box"
    );
    assert_eq!(files[0].name, "first-notes.png");
    assert_eq!(files[1].name, "second-notes.png");
    let marked = image::load_from_memory(&files[0].bytes).unwrap().to_rgb8();
    assert_ne!(marked.get_pixel(120, 80), &Rgb([230, 200, 145]));
    assert_eq!(marked.get_pixel(0, 0), &Rgb([230, 200, 145]));
    let boxed = image::load_from_memory(&files[1].bytes).unwrap().to_rgb8();
    assert_ne!(boxed.get_pixel(90, 70), boxed.get_pixel(0, 0));
    assert_eq!(boxed.get_pixel(48, 72), &Rgb([47, 91, 211]));
    assert_eq!(fs::read(a)?, first.bytes.as_ref());
    assert_eq!(fs::read(b)?, second.bytes.as_ref());
    Ok(())
}

#[test]
fn an_unchanged_forward_keeps_the_mark_without_repeating_prior_notes() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let chats = store.chats()?;
    let id = chats.create(root.path(), Provider::Claude)?;
    let file = File::pick(&fixture(root.path(), "draft.png"))?;
    let pin = note([0.5, 0.5], [0.5, 0.5], "Original private note");
    let (_, mut marked) = data::prepare(String::new(), vec![(file.clone(), vec![pin])])?;
    let saved = marked.pop().unwrap();
    let original = saved.bytes.clone();
    let (body, mut files) = data::prepare("Forward only".into(), vec![(saved, vec![])])?;
    assert_eq!(body, "Forward only");
    let uploaded = files.pop().unwrap().upload(&chats, id)?;
    let (name, _, bytes) = chats.attachment_preview(id, uploaded, data::BYTES)?;
    assert_eq!(&*original, bytes.as_slice());
    let restored = File::saved(name, bytes);
    let next = note([0.3, 0.1], [0.3, 0.1], "Fresh request");
    let (body, _) = data::prepare("Follow-up".into(), vec![(restored, vec![next])])?;
    assert!(body.ends_with("\n2. Fresh request"));
    assert!(!body.contains("Original private note"));

    // One legacy copy receives the counter once, with no change to pixels.
    let mut prior = File::saved("old-notes.png".into(), file.bytes.to_vec());
    prior.inherit_legacy_number(7);
    let (_, legacy) = data::prepare("Body".into(), vec![(prior, vec![])])?;
    let restored = File::saved(legacy[0].name.clone(), legacy[0].bytes.to_vec());
    assert_eq!(restored.existing, 7);
    assert_eq!(
        image::load_from_memory(&restored.bytes).unwrap(),
        image::load_from_memory(&file.bytes).unwrap()
    );
    let mut sibling = file;
    sibling.inherit_legacy_number(7);
    assert_eq!(sibling.existing, 0);
    Ok(())
}

#[test]
fn drafts_are_bounded_isolated_and_keep_the_bytes_reviewed_before_a_file_changes() -> io::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let file = fixture(tmp.path(), "selected.png");
    let original = fs::read(&file)?;
    let ctx = Context::default();
    let mut pictures = Pictures::default();
    pictures.pick(&ctx, [file.clone()])?;
    let until = Instant::now() + Duration::from_secs(8);
    while !pictures.ready() {
        pictures.draft[0].data.poll();
        assert!(Instant::now() < until, "draft never became ready");
        std::thread::sleep(Duration::from_millis(5));
    }
    let other = Some(Uuid::new_v4());
    pictures.switch(None, other);
    assert!(pictures.is_empty());
    pictures.switch(other, None);
    fs::write(&file, b"replaced")?;
    let (text, sent) = data::prepare("original".into(), pictures.snapshot()?)?;
    assert_eq!(text, "original");
    assert_eq!(sent[0].bytes.as_ref(), original);
    assert!(File::pick(&file).is_err());
    fs::File::create(&file)?.set_len(data::BYTES + 1)?;
    assert!(File::pick(&file).is_err());
    let tiff = File::pick(&fixture(tmp.path(), "large.tiff"))?;
    assert_eq!(image::guess_format(&tiff.bytes).unwrap(), ImageFormat::Jpeg);
    assert_eq!(tiff.name, "large.jpg");
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn macos_converts_a_private_heic_copy_to_jpeg() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let original = fixture(tmp.path(), "source.png");
    let path = tmp.path().join("from camera.heic");
    let out = std::process::Command::new("/usr/bin/sips")
        .args(["--setProperty", "format", "heic"])
        .arg(original)
        .arg("--out")
        .arg(&path)
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let before = fs::read(&path)?;
    let clipboard = File::clipboard(before.clone())?;
    assert_eq!(
        image::guess_format(&clipboard.bytes).unwrap(),
        ImageFormat::Jpeg
    );
    let converted = File::pick(&path)?;
    assert_eq!(
        image::guess_format(&converted.bytes).unwrap(),
        ImageFormat::Jpeg
    );
    assert_eq!(converted.name, "from camera.jpg");
    assert_eq!(fs::read(path)?, before);
    Ok(())
}

#[test]
fn refused_batches_release_only_their_own_unclaimed_uploads() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store::at(&tmp.path().join("profile"))?;
    let chats = store.chats()?;
    let chat = chats.create(tmp.path(), Provider::Claude)?;
    let image = File::pick(&fixture(tmp.path(), "valid.png"))?;
    let keep = image.upload(&chats, chat)?;
    chats.queue_add_with_images(chat, "kept".to_string(), &[keep])?;
    chats.discard_unused_attachment(chat, keep)?;
    let bad = File {
        name: "bad.png".into(),
        existing: 0,
        bytes: b"invalid"[..].into(),
    };
    for queue in [true, false] {
        let error = deliver(
            &chats,
            chat,
            "prompt".into(),
            ("", vec![]),
            vec![(image.clone(), vec![]), (bad.clone(), vec![])],
            queue,
            Path::new("no-worker"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("PNG"), "{error}");
        assert_eq!(chats.attachments(chat)?.len(), 1);
        assert_eq!(chats.queue_list(chat)?[0].image_attachments, [keep]);
    }
    Ok(())
}

#[test]
fn a_message_names_no_file_that_was_cleaned_up_while_the_computer_slept() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let profile = tmp.path().join("profile");
    let chats = Store::at(&profile)?.chats()?;
    let chat = chats.create(tmp.path(), Provider::Claude)?;
    let files = ["one.pdf", "two.pdf"].map(|name| File::saved(name.into(), b"text".to_vec()));
    let send = || {
        let (copies, worker) = (files.to_vec(), Path::new("no-worker"));
        deliver(
            &chats,
            chat,
            "Read".into(),
            ("", copies),
            vec![],
            true,
            worker,
        )
    };
    // Days go by once the first one is stored.
    let slept = "CREATE TRIGGER slept AFTER INSERT ON chat_attachments
        BEGIN UPDATE chat_attachments SET updated=1 WHERE id!=NEW.id; END";
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
    db.execute_batch(slept).unwrap();
    let error = send().unwrap_err().to_string();
    assert!(error.contains("no longer stored"), "{error}");
    assert!(chats.queue_list(chat)?.is_empty() && chats.attachments(chat)?.is_empty());
    db.execute_batch("DROP TRIGGER slept").unwrap();
    assert!(send()?.is_some());
    assert_eq!(chats.attachments(chat)?.len(), 2);
    Ok(())
}

fn wait(h: &mut Harness<'_, Chat>, done: impl Fn(&Chat) -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        h.run_steps(3);
        if done(h.state()) {
            return;
        }
        assert!(
            Instant::now() < until,
            "image job failed: {:?}",
            h.state().error
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn preview_navigation_notes_and_queue_use_the_same_selected_images() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let cwd = root.path().to_owned();
    let sessions = Store::at(&cwd.join("profile"))?;
    let chats = sessions.chats()?;
    let id = chats.create(&cwd, Provider::Codex)?;
    let mut chat = Chat::of(id);
    chat.load(&sessions, &cwd)?;
    // Do not dispatch a real provider. The queue is held for inspection.
    chat.stalled = true;
    chat.turns.push(Turn {
        number: 2,
        session: Uuid::new_v4(),
        state: "running".into(),
        prompt: "prior".into(),
        image_attachments: vec![],
        answer: String::new(),
        error: None,
        created_ms: 0,
        steps: vec![],
        finished_ms: None,
        context_cleared: false,
    });
    let mut width = String::new();
    let a = fixture(&cwd, "one.png");
    let b = fixture(&cwd, "two.jpg");
    let bytes = fs::read(&b)?;
    let mut h = Harness::builder()
        .with_size(vec2(1000.0, 780.0))
        .build_ui_state(
            move |ui, chat: &mut Chat| {
                chat.updated = Some(Instant::now());
                chat.stalled = true;
                chat.show(ui, &sessions, &cwd, &mut width, None);
            },
            chat,
        );
    let ctx = h.ctx.clone();
    h.state_mut().pictures.pick(&ctx, [a, b.clone()])?;
    wait(&mut h, |c| c.pictures.ready());
    fs::remove_file(b)?;
    h.get_by_label("Preview image 1").click();
    h.run_steps(5);
    h.get_by_label("Image 1 of 2");
    h.get_by_label("Next image").click();
    h.run_steps(4);
    h.get_by_label("Image 2 of 2");
    h.key_press(Key::ArrowLeft);
    h.run_steps(4);
    h.get_by_label("Image 1 of 2");
    h.get_by_label("Zoom in").click();
    h.run_steps(3);
    h.get_by_label("125%");
    h.get_by_label("Fit").click();
    h.run_steps(3);
    h.get_by_label("Annotate").click();
    h.run_steps(3);
    h.get_by_label("Image preview").click();
    h.run_steps(4);
    h.get_by_label("Note 1");
    h.input_mut()
        .events
        .push(egui::Event::Text("Move this label".into()));
    h.run_steps(3);
    h.get_by_label("Save note").click();
    h.run_steps(4);
    assert_eq!(h.state().pictures.draft[0].notes[0].text, "Move this label");
    assert!(h.state().pictures.draft[1].notes.is_empty());
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.state().pictures.viewer.is_none());
    h.state_mut().prompt = "Review".into();
    h.run_steps(3);
    h.get_by_label("Queue").click();
    wait(&mut h, |c| c.pending.is_none() && c.pictures.is_empty());
    let row = chats.queue_list(id)?.pop().unwrap();
    assert_eq!(
        row.prompt,
        "Review\n\nNotes on one.png (numbered marks in the attached image):\n1. Move this label"
    );
    assert_eq!(row.image_attachments.len(), 2);
    let (name, _, marked) = chats.attachment_preview(id, row.image_attachments[0], data::BYTES)?;
    assert_eq!(name, "one-notes.png");
    let pixels = image::load_from_memory(&marked).unwrap().to_rgb8();
    assert_ne!(pixels.get_pixel(120, 80), &Rgb([230, 200, 145]));
    assert_eq!(
        chats
            .attachment_preview(id, row.image_attachments[1], data::BYTES)?
            .2,
        bytes
    );
    // The queue replaces the draft thumbnails on the receipt frame. The bottom panel
    // positions the new row using that measured height on the following frame.
    h.run_steps(1);
    h.get_by_label("Open image 2").click();
    h.run_steps(4);
    h.get_by_label("Image 2 of 2");
    assert!(h.query_by_label("Annotate").is_none());
    h.get_by_label("Previous image").click();
    h.run_steps(4);
    wait(&mut h, |c| {
        c.pictures
            .saved
            .get(&(id, row.image_attachments[0]))
            .is_some_and(|cached| matches!(cached.data, Load::Ready(_)))
    });
    h.get_by_label("Add copy to draft").click();
    h.run_steps(4);
    h.get_by_label("Annotate");
    let unchanged = h.state().pictures.snapshot()?;
    assert_eq!(unchanged[0].0.existing, 1);
    // Forward this copy without annotating it. A second Add copy must
    // still know that the image already contains pin 1, even after a queue edit.
    chats.queue_edit(id, row.id, row.revision, None)?;
    deliver(
        &chats,
        id,
        "Forward".into(),
        ("", vec![]),
        unchanged,
        true,
        Path::new("no-worker"),
    )?;
    let forwarded = chats.queue_list(id)?.pop().unwrap();
    chats.queue_edit(
        id,
        forwarded.id,
        forwarded.revision,
        Some("Edited body".into()),
    )?;
    let row = chats.queue_list(id)?.pop().unwrap();
    assert_eq!(row.prompt, "Edited body");
    assert_eq!(
        chats
            .attachment_preview(id, row.image_attachments[0], data::BYTES)?
            .2,
        marked
    );
    h.state_mut().pictures.sent(Some(id), true);
    h.state_mut().queued = chats.queue_list(id)?;
    h.run_steps(4);
    h.get_by_label("Open image 1").click();
    wait(&mut h, |c| {
        c.pictures
            .saved
            .get(&(id, row.image_attachments[0]))
            .is_some_and(|cached| matches!(cached.data, Load::Ready(_)))
    });
    h.get_by_label("Add copy to draft").click();
    h.run_steps(4);
    assert_eq!(h.state().pictures.snapshot()?[0].0.existing, 1);
    h.get_by_label("Annotate").click();
    h.run_steps(3);
    let center = h.get_by_label("Image preview").rect().center();
    let from = center - vec2(40.0, 30.0);
    let to = center + vec2(50.0, 40.0);
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    h.input_mut()
        .events
        .extend([egui::Event::PointerMoved(from), button(from, true)]);
    h.run_steps(2);
    h.input_mut().events.push(egui::Event::PointerMoved(to));
    h.run_steps(2);
    h.input_mut().events.push(button(to, false));
    h.run_steps(4);
    h.get_by_label("Note 2");
    h.input_mut()
        .events
        .push(egui::Event::Text("This rectangle".into()));
    h.run_steps(2);
    h.get_by_label("Save note").click();
    h.run_steps(4);
    let (text, copy) = data::prepare("".into(), h.state().pictures.snapshot()?)?;
    assert!(text.ends_with("2. This rectangle"));
    assert_eq!(copy[0].name, "one-notes-2.png");
    // Without words and notes it still says something.
    let mut bare = h.state().pictures.snapshot()?;
    bare[0].1.clear();
    assert_eq!(
        data::prepare("".into(), bare)?.0,
        "See the attached picture."
    );
    h.get_by_label("Edit Note 2").click();
    h.run_steps(4);
    h.get_by_label("Delete note").click();
    h.run_steps(4);
    assert!(h.state().pictures.draft[0].notes.is_empty());
    h.get_by_label("Close preview").click();
    h.run_steps(3);
    assert!(h.state().pictures.viewer.is_none());
    h.get_by_label("Remove the image").click();
    h.run_steps(3);
    assert!(h.state().pictures.is_empty());
    assert_eq!(
        chats.queue_list(id)?[0].image_attachments,
        row.image_attachments
    );
    Ok(())
}

#[test]
fn a_draft_comes_back_with_the_bytes_and_notes_of_its_pictures() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut pictures = Pictures::default();
    pictures.pick(&ctx, [fixture(root.path(), "one.png")])?;
    let load = |pictures: &mut Pictures| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !pictures.ready() {
            assert!(std::time::Instant::now() < until);
            pictures.poll_images();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    assert!(
        !pictures.read(None, true),
        "it is not known yet what to keep"
    );
    load(&mut pictures);
    let marked = note([0.123_456_7, 0.2], [0.987_654_3, 0.7], "글 1");
    pictures.draft[0].notes.push(marked);
    let kept = pictures.pieces(None, true);
    assert_eq!(kept.len(), 1);

    let mut back = Pictures::default();
    back.restore(&ctx, &kept, false);
    // While it is read again it is already what it was.
    assert!(back.read(None, true) && back.pieces(None, true) == kept);
    load(&mut back);
    assert_eq!(back.pieces(None, true), kept);
    let of = |pictures: &Pictures| {
        let (file, notes) = pictures.snapshot().unwrap().remove(0);
        let notes: Vec<_> = notes.into_iter().map(|n| (n.mark, n.text)).collect();
        (file.name, file.bytes, file.existing, notes)
    };
    assert_eq!(of(&back), of(&pictures));

    // Again, as another tab wrote it: what is there already stays as it is, others go above.
    let id = back.draft[0].id;
    back.restore(&ctx, &kept, false);
    assert!(back.ready() && back.draft[0].id == id);
    pictures.pick(&ctx, [fixture(root.path(), "two.png")])?;
    pictures.draft.remove(0);
    pictures.restore(&ctx, &kept, true);
    load(&mut pictures);
    assert_eq!(pictures.draft[0].id, id);
    assert_eq!(pictures.count(), 2);
    Ok(())
}

#[test]
fn invalid_heic_is_refused_and_never_modifies_the_file() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    for name in ["camera.HEIC", "camera.heif"] {
        let path = dir.path().join(name);
        let invalid = b"\0\0\0\x18ftypheic";
        fs::write(&path, invalid)?;
        assert!(crate::chat::attach::is_picture(&path));
        assert!(File::pick(&path).is_err());
        assert!(File::clipboard(invalid.to_vec()).is_err());
        assert_eq!(fs::read(path)?, invalid);
    }
    Ok(())
}
