use super::*;
use crate::{
    Desktop,
    chat::Chat,
    image_decode::fixtures::raster,
    tabs::{Tab, Tabs},
};
use egui::{Key, OutputCommand};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_sessions::chat::{
    Provider,
    attachments::{READ_CHUNK, WRITE_CHUNK},
};
use std::{
    fs,
    time::{Duration, Instant},
};

type Window = Harness<'static, Desktop>;

struct Fixture {
    path: PathBuf,
    owner: Uuid,
    sessions: Store,
    db: rusqlite::Connection,
}

impl Fixture {
    fn new(root: &Path) -> io::Result<(Window, Self)> {
        let mut h = crate::tests::window(root)?;
        let app = h.state_mut();
        let path = app.workspace.clone().unwrap();
        app.sidebar_open = false;
        app.right_sidebar_open = false;
        let sessions = app.sessions.clone();
        let owner = sessions.chats()?.create(&path, Provider::Codex)?;
        let db = rusqlite::Connection::open(app.store.profile_dir().join("sessions/chats.sqlite3"))
            .unwrap();
        h.set_size(egui::vec2(1560., 1120.));
        Ok((
            h,
            Self {
                path,
                owner,
                sessions,
                db,
            },
        ))
    }

    fn add(&self, prompt: &str, answer: &str, ids: &[Uuid]) -> Uuid {
        let session = Uuid::new_v4();
        self.db.execute(
            "INSERT INTO turns(chat,session,prompt,answer,state,created,image_ids) VALUES(?,?,?,?,'completed',1,?)",
            rusqlite::params![self.owner.to_string(),session.to_string(),prompt,answer,serde_json::to_string(ids).unwrap()]
        ).unwrap();
        session
    }

    fn store(&self, chat: Uuid, name: &str, bytes: &[u8]) -> io::Result<Uuid> {
        let db = self.sessions.chats()?;
        let item = db.attachment_start(chat, name, bytes.len() as u64, None)?;
        for (index, chunk) in bytes.chunks(WRITE_CHUNK).enumerate() {
            db.attachment_append(chat, item.id, (index * WRITE_CHUNK) as u64, chunk)?;
        }
        db.attachment_commit(chat, item.id)?;
        Ok(item.id)
    }

    fn mount(&self, h: &mut Window, split: bool) {
        let app = h.state_mut();
        let mut tabs = Tabs::new(
            vec![
                Tab::Conversation(self.owner, "Files".into()),
                if split { Tab::Chat } else { Tab::new_chat() },
            ],
            0,
        );
        if split {
            app.chat_panes
                .insert(self.path.clone(), Chat::of(self.owner));
            tabs.move_to_group(1, true, false, false);
            tabs.focus(0);
        }
        app.benches.insert(self.path.clone(), tabs);
        h.run_steps(5);
    }
    fn pictures<'a>(&self, h: &'a Window) -> &'a Pictures {
        &h.state().conversations[&self.owner].pictures
    }
}

#[track_caller]
fn wait(h: &mut Window, done: impl Fn(&Window) -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    while !done(h) {
        h.run_steps(2);
        if Instant::now() >= until {
            let labels: Vec<_> = h
                .output()
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => {
                        Some(t.galley.text().chars().take(54).collect::<String>())
                    }
                    _ => None,
                })
                .collect();
            panic!("attachment UI did not settle: {labels:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    h.run_steps(3);
}

fn copy(h: &mut Window, expected: &str) {
    h.get_by_label("Copy contents").click();
    h.run_steps(1);
    assert!(
        h.output()
            .platform_output
            .commands
            .contains(&OutputCommand::CopyText(expected.into()))
    );
    h.run_steps(2);
}

#[test]
fn gallery_steps_across_ready_messages_in_order_and_restores_the_opener() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(dir.path())?;
    let a = f.store(
        f.owner,
        "first.png",
        &raster(image::ImageFormat::Png, 16, 32),
    )?;
    let b = f.store(
        f.owner,
        "last.png",
        &raster(image::ImageFormat::Png, 32, 16),
    )?;
    fs::write(
        f.path.join("한 글.png"),
        raster(image::ImageFormat::Png, 20, 20),
    )?;
    f.add("first question", "Reply @\"한 글.png\"", &[a]);
    f.add("last question", "answer", &[b]);
    f.mount(&mut h, false);
    wait(&mut h, |h| f.pictures(h).media.visible.len() == 3);
    let opener = f.pictures(&h).media.visible[0].opener;
    h.get_all_by_label("Open image 1").next().unwrap().click();
    h.run_steps(4);
    h.get_by_label("Image 1 of 3");
    wait(&mut h, |h| {
        h.query_by_label_contains("first.png   ·").is_some()
    });
    assert!(
        h.get_by_label("Previous image")
            .accesskit_node()
            .is_disabled()
    );
    h.key_press(Key::ArrowLeft);
    h.run_steps(3);
    h.get_by_label("Image 1 of 3");
    h.get_by_label("Next image").click();
    h.run_steps(3);
    wait(&mut h, |h| h.query_by_label("Image 2 of 3").is_some());
    wait(&mut h, |h| h.query_by_label("Add copy to draft").is_some());
    h.get_by_label_contains("한 글.png   ·");
    h.key_press(Key::ArrowRight);
    wait(&mut h, |h| h.query_by_label("Image 3 of 3").is_some());
    wait(&mut h, |h| {
        h.query_by_label_contains("last.png   ·").is_some()
    });
    assert!(h.get_by_label("Next image").accesskit_node().is_disabled());
    h.key_press(Key::ArrowRight);
    h.run_steps(2);
    h.get_by_label("Image 3 of 3");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(f.pictures(&h).viewer.is_none());
    assert_eq!(
        h.ctx.memory(|m| m.focused()),
        Some(opener),
        "actual opener now {:?}",
        f.pictures(&h).media.visible[0].opener
    );
    assert!(f.pictures(&h).is_empty());
    Ok(())
}

#[test]
fn scoped_text_previews_are_plain_and_splits_keep_their_own_focus_and_drafts() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(dir.path())?;
    let contents = "한 줄\r\n**raw** https://example.invalid\r\n";
    fs::write(f.path.join("한 글.md"), contents)?;
    f.add(
        "first",
        "See @\"한 글.md\" and \x60@inline.txt\x60 @https://host/name.txt @../outside.txt",
        &[],
    );
    f.mount(&mut h, true);
    for invalid in [
        "Preview inline.txt",
        "Preview ../outside.txt",
        "Preview https://host/name.txt",
    ] {
        assert!(h.query_by_label(invalid).is_none());
    }
    assert_eq!(h.get_all_by_label("Preview 한 글.md").count(), 2);
    h.state_mut()
        .conversations
        .get_mut(&f.owner)
        .unwrap()
        .add_to_composer("left draft");
    h.state_mut()
        .chat_panes
        .get_mut(&f.path)
        .unwrap()
        .add_to_composer("right draft");
    h.run_steps(3);
    h.get_all_by_label("Preview 한 글.md")
        .find(|button| button.rect().center().x > 780.)
        .unwrap()
        .click();
    wait(&mut h, |h| h.query_by_label("Copy contents").is_some());
    assert!(f.pictures(&h).media.text.is_none());
    assert!(h.state().chat_panes[&f.path].pictures.media.text.is_some());
    h.get_by_label("**raw** https://example.invalid");
    assert!(
        h.output()
            .platform_output
            .commands
            .iter()
            .all(|c| !matches!(c, OutputCommand::OpenUrl(_)))
    );
    copy(&mut h, contents);
    fs::write(f.path.join("한 글.md"), "replacement")?;
    h.run_steps(3);
    h.get_by_label_contains("The file changed.");
    assert!(h.query_by_label("Copy contents").is_none());
    h.get_by_label("Close preview").click();
    h.run_steps(4);
    assert!(
        h.get_all_by_label("Preview 한 글.md")
            .any(|node| node.is_focused() && node.rect().center().x > 780.)
    );
    assert_eq!(h.state().conversations[&f.owner].composer(), "left draft");
    assert_eq!(h.state().chat_panes[&f.path].composer(), "right draft");
    Ok(())
}

#[test]
fn attachment_list_hides_pending_and_other_chats_and_never_copies_a_partial_file() -> io::Result<()>
{
    let dir = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(dir.path())?;
    let other = f.sessions.chats()?.create(&f.path, Provider::Codex)?;
    f.store(other, "not yours.txt", b"hidden")?;
    f.sessions
        .chats()?
        .attachment_start(f.owner, "uploading.txt", 20, None)?;
    let raw = "first line\n원문\n";
    f.store(f.owner, "saved.txt", raw.as_bytes())?;
    f.store(f.owner, "log.txt", &vec![b'A'; READ_CHUNK + 2])?;
    f.store(f.owner, "binary.txt", b"a\0b")?;
    f.add("question", "answer", &[]);
    f.mount(&mut h, false);
    for file in ["saved.txt", "log.txt", "binary.txt"] {
        h.get_by_label("Chat attachments").click();
        wait(&mut h, |h| h.query_by_label(file).is_some());
        assert!(h.query_by_label("not yours.txt").is_none());
        assert!(h.query_by_label("uploading.txt").is_none());
        let row = h.get_by_label(file).rect();
        h.get_by_label(file).click();
        h.run_steps(3);
        assert!(
            f.pictures(&h).media.text.is_some(),
            "failed to open {file} at {row:?}"
        );
        match file {
            "saved.txt" => {
                wait(&mut h, |h| h.query_by_label("원문").is_some());
                copy(&mut h, raw);
            }
            "log.txt" => {
                wait(&mut h, |h| {
                    h.query_by_label_contains("Showing the first 256 KiB")
                        .is_some()
                });
                assert!(
                    h.get_by_label("Copy contents")
                        .accesskit_node()
                        .is_disabled()
                );
            }
            _ => {
                wait(&mut h, |h| {
                    h.query_by_label_contains("not readable UTF-8").is_some()
                });
                assert!(h.query_by_label("Copy contents").is_none());
            }
        }
        h.key_press(Key::Escape);
        h.run_steps(4);
        assert!(f.pictures(&h).media.text.is_none());
    }
    Ok(())
}

#[test]
fn changing_an_image_or_hiding_its_chat_drops_the_snapshot_without_losing_the_draft()
-> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(dir.path())?;
    let path = f.path.join("local.png");
    let bytes = raster(image::ImageFormat::Png, 31, 17);
    fs::write(&path, &bytes)?;
    f.add("question", "@local.png", &[]);
    f.mount(&mut h, false);
    wait(&mut h, |h| f.pictures(h).media.visible.len() == 1);
    h.get_by_label("Open image local.png").click();
    wait(&mut h, |h| h.query_by_label("Add copy to draft").is_some());
    fs::write(&path, raster(image::ImageFormat::Png, 20, 64))?;
    h.run_steps(4);
    assert!(f.pictures(&h).viewer.is_none());
    wait(&mut h, |h| f.pictures(h).media.visible.len() == 1);
    h.get_by_label("Open image local.png").click();
    wait(&mut h, |h| h.query_by_label("Add copy to draft").is_some());
    h.get_by_label("Add copy to draft").click();
    h.run_steps(4);
    h.get_by_label("Annotate");
    h.key_press(Key::Escape);
    h.run_steps(4);
    h.get_by_label("Open image local.png").click();
    h.run_steps(3);
    h.state_mut().benches.get_mut(&f.path).unwrap().focus(1);
    h.run_steps(4);
    assert!(f.pictures(&h).viewer.is_none());
    assert!(f.pictures(&h).media.local.is_empty());
    assert!(f.pictures(&h).saved.is_empty());
    h.state_mut().benches.get_mut(&f.path).unwrap().focus(0);
    h.run_steps(4);
    assert!(f.pictures(&h).viewer.is_none());
    h.get_by_label("Preview image 1");
    assert_eq!(
        f.pictures(&h).snapshot()?[0].0.bytes.as_ref(),
        fs::read(path)?
    );
    Ok(())
}

#[test]
fn removed_attachments_close_even_when_the_turn_still_exists() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(dir.path())?;
    let image = f.store(
        f.owner,
        "gone.png",
        &raster(image::ImageFormat::Png, 10, 10),
    )?;
    let note = f.store(f.owner, "gone.txt", b"initial contents")?;
    f.add("sent", "answer", &[image]);
    f.mount(&mut h, false);
    wait(&mut h, |h| f.pictures(h).media.visible.len() == 1);
    h.get_by_label("Open image 1").click();
    wait(&mut h, |h| {
        h.query_by_label_contains("gone.png   ·").is_some()
    });
    f.sessions
        .chats()?
        .remove_attachment(f.owner, image, false)?;
    h.state_mut()
        .conversations
        .get_mut(&f.owner)
        .unwrap()
        .updated = None;
    h.run_steps(4);
    assert!(f.pictures(&h).viewer.is_none());
    assert!(h.query_by_label("Add copy to draft").is_none());
    h.get_by_label("Chat attachments").click();
    wait(&mut h, |h| h.query_by_label("gone.txt").is_some());
    h.get_by_label("gone.txt").click();
    wait(&mut h, |h| h.query_by_label("initial contents").is_some());
    f.sessions
        .chats()?
        .remove_attachment(f.owner, note, false)?;
    h.state_mut()
        .conversations
        .get_mut(&f.owner)
        .unwrap()
        .updated = None;
    h.run_steps(4);
    assert!(h.query_by_label("Copy contents").is_none());
    assert!(f.pictures(&h).media.text.is_none());
    Ok(())
}

#[test]
fn inventory_previews_all_supported_image_formats_but_only_copies_sendable_bytes() -> io::Result<()>
{
    use crate::image_decode::fixtures;
    use image::ImageFormat;
    let dir = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(dir.path())?;
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .encode_image(&image::RgbImage::new(12, 13))
        .unwrap();
    let samples = [
        ("saved.gif", fixtures::gif(), false),
        ("saved.webp", fixtures::webp(0, 2), false),
        ("saved.bmp", raster(ImageFormat::Bmp, 14, 12), false),
        ("saved.tiff", raster(ImageFormat::Tiff, 12, 15), false),
        ("saved.ico", raster(ImageFormat::Ico, 16, 16), false),
        ("misleading.png", fixtures::gif(), false),
        ("saved.jpg", jpeg, true),
        ("saved.png", raster(ImageFormat::Png, 12, 15), true),
    ];
    let chats = f.sessions.chats()?;
    for (name, bytes, sendable) in &samples {
        let id = f.store(f.owner, name, bytes)?;
        assert_eq!(
            chats.attachment_preview(f.owner, id, data::BYTES).is_ok(),
            *sendable
        );
    }
    f.add("question", "answer", &[]);
    f.mount(&mut h, false);
    for (name, bytes, sendable) in &samples {
        h.get_by_label("Chat attachments").click();
        wait(&mut h, |h| h.query_by_label(name).is_some());
        h.get_by_label(name).click();
        wait(&mut h, |h| {
            h.query_by_label_contains(&format!("{name}   ·")).is_some()
                || h.query_by_label("Image unavailable").is_some()
        });
        assert!(h.query_by_label("Image unavailable").is_none(), "{name}");
        h.get_by_label("Image 1 of 1");
        assert_eq!(
            h.query_by_label("Add copy to draft").is_some(),
            *sendable,
            "{name}"
        );
        if *sendable {
            h.get_by_label("Add copy to draft").click();
            h.run_steps(4);
            h.get_by_label("Annotate");
            assert_eq!(
                f.pictures(&h).snapshot()?.last().unwrap().0.bytes.as_ref(),
                bytes
            );
        }
        h.key_press(Key::Escape);
        h.run_steps(4);
    }
    assert_eq!(f.pictures(&h).snapshot()?.len(), 2);
    Ok(())
}

#[test]
fn stored_image_previews_reject_stale_corrupt_oversized_and_unowned_bytes() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(dir.path())?;
    let db = f.sessions.chats()?;
    let other = db.create(&f.path, Provider::Codex)?;
    let bytes = raster(image::ImageFormat::Bmp, 11, 16);
    let id = f.store(f.owner, "changed.bmp", &bytes)?;
    let pending = db.attachment_start(f.owner, "unfinished.gif", 2, None)?;
    assert!(
        db.verified_attachment(f.owner, pending.id, data::BYTES)
            .is_err()
    );
    assert!(db.verified_attachment(other, id, data::BYTES).is_err());
    assert!(
        db.verified_attachment(f.owner, id, bytes.len() as u64 - 1)
            .is_err()
    );
    assert_eq!(
        db.verified_attachment(f.owner, id, bytes.len() as u64)?.1,
        bytes
    );
    f.add("question", "answer", &[]);
    f.mount(&mut h, false);
    h.get_by_label("Chat attachments").click();
    wait(&mut h, |h| h.query_by_label("changed.bmp").is_some());
    h.get_by_label("changed.bmp").click();
    wait(&mut h, |h| {
        h.query_by_label_contains("changed.bmp   ·").is_some()
    });
    f.db.execute(
        "UPDATE chat_attachments SET sha=? WHERE id=?",
        rusqlite::params!["0".repeat(64), id.to_string()],
    )
    .unwrap();
    h.state_mut()
        .conversations
        .get_mut(&f.owner)
        .unwrap()
        .updated = None;
    h.run_steps(4);
    assert!(f.pictures(&h).viewer.is_none());
    assert!(db.verified_attachment(f.owner, id, data::BYTES).is_err());
    h.get_by_label("Chat attachments").click();
    wait(&mut h, |h| h.query_by_label("changed.bmp").is_some());
    h.get_by_label("changed.bmp").click();
    wait(&mut h, |h| h.query_by_label("Image unavailable").is_some());
    assert!(h.query_by_label("Add copy to draft").is_none());
    f.db.execute(
        "UPDATE chat_attachment_chunks SET pos=1 WHERE id=?",
        [id.to_string()],
    )
    .unwrap();
    assert!(db.verified_attachment(f.owner, id, data::BYTES).is_err());
    Ok(())
}

#[test]
fn pictures_the_agent_made_and_opened_stand_with_its_turn_and_in_the_gallery() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(dir.path())?;
    let sent = f.store(
        f.owner,
        "sent.png",
        &raster(image::ImageFormat::Png, 16, 32),
    )?;
    let name = "Generated image.png";
    let made = f.store(f.owner, name, &raster(image::ImageFormat::Png, 32, 16))?;
    let shot = f.path.join("shot.png");
    fs::write(&shot, raster(image::ImageFormat::Png, 20, 20))?;
    let outside = dir.path().join("outside.png");
    fs::write(&outside, raster(image::ImageFormat::Png, 20, 20))?;
    let viewed = |path: &Path, failed: bool| {
        serde_json::json!({"action":"Viewed image","ended_ms":1,"failed":failed,"viewed":path,
            "target":path.file_name().unwrap().to_str()})
    };
    let steps = serde_json::json!([viewed(&shot, false), viewed(&shot, false),
        viewed(&f.path.join("gone.png"), true), viewed(&outside, false),
        {"action":"Generated image","target":"","image":made}]);
    let turn = f.add("draw", "Here it is", &[sent]);
    f.db.execute(
        "UPDATE turns SET steps=?,finished=2 WHERE session=?",
        [steps.to_string(), turn.to_string()],
    )
    .unwrap();
    f.mount(&mut h, false);
    // What was made shows while the steps are folded, what was opened with them.
    wait(&mut h, |h| f.pictures(h).media.visible.len() == 2);
    assert!(h.query_by_label("Open image shot.png").is_none());
    h.get_by_label_contains("Worked for").click();
    wait(&mut h, |h| f.pictures(h).media.visible.len() == 3);
    assert_eq!(h.query_all_by_label("Open image shot.png").count(), 1);
    assert_eq!(h.query_all_by_label_contains("outside.png").count(), 1);
    h.get_by_label("Open generated image 1").click();
    h.run_steps(4);
    h.get_by_label("Image 3 of 3");
    wait(&mut h, |h| {
        h.query_by_label_contains("Generated image.png   ·")
            .is_some()
    });
    h.get_by_label("Previous image").click();
    wait(&mut h, |h| {
        h.query_by_label_contains("shot.png   ·").is_some()
    });
    h.key_press(Key::Escape);
    h.run_steps(3);
    // One the agent opened is the file as it is now.
    fs::remove_file(&shot)?;
    h.get_by_label("Open image shot.png").click();
    h.run_steps(5);
    assert!(f.pictures(&h).viewer.is_none());
    Ok(())
}

#[test]
fn pictures_of_tools_and_subagents_stand_below_their_steps() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(dir.path())?;
    let png = |width| raster(image::ImageFormat::Png, width, 16);
    let shot = f.store(f.owner, "Tool image.png", &png(32))?;
    let inner = f.store(f.owner, "Tool image.png", &png(33))?;
    let drawn = f.store(f.owner, "Generated image.png", &png(34))?;
    fs::write(f.path.join("seen.png"), png(35))?;
    let outside = dir.path().join("outside.png");
    fs::write(&outside, png(36))?;
    let viewed = |path: &Path| serde_json::json!({"action":"Viewed image","target":"seen","ended_ms":1,"viewed":path});
    let steps = serde_json::json!([
        {"action":"Called","target":"shot","returned":[shot]},
        {"action":"Called","target":"late","withheld":"Image not shown: too many"},
        {"action":"Started agent","target":"Look","agent":{"name":"Look","prompt":{"text":""},
            "state":"completed","answer":{"text":"Done"},"calls":4,"steps":[
                {"action":"Called","target":"shot","returned":[inner]},
                {"action":"Generated image","target":"","image":drawn},
                viewed(&f.path.join("seen.png")), viewed(&outside)]}}]);
    let turn = f.add("look", "Here it is", &[]);
    f.db.execute(
        "UPDATE turns SET steps=?,finished=2 WHERE session=?",
        [steps.to_string(), turn.to_string()],
    )
    .unwrap();
    f.mount(&mut h, false);
    wait(&mut h, |h| {
        h.query_by_label_contains("Worked for").is_some()
    });
    assert!(f.pictures(&h).media.visible.is_empty());
    h.get_by_label_contains("Worked for").click();
    wait(&mut h, |h| f.pictures(h).media.visible.len() == 1);
    h.get_by_label("Image not shown: too many");
    // A subagent's stand in its row only.
    h.get_by_label_contains("Look, ").click();
    wait(&mut h, |h| f.pictures(h).media.visible.len() == 4);
    assert_eq!(h.query_all_by_label("Open tool image 1").count(), 2);
    assert_eq!(h.query_all_by_label_contains("Open image").count(), 1);
    h.get_by_label("Open image seen.png").click();
    h.run_steps(4);
    h.get_by_label("Image 4 of 4");
    wait(&mut h, |h| {
        h.query_by_label_contains("seen.png   ·").is_some()
    });
    h.get_by_label("Previous image").click();
    wait(&mut h, |h| {
        h.query_by_label_contains("Generated image.png   ·")
            .is_some()
    });
    h.get_by_label("Previous image").click();
    wait(&mut h, |h| h.query_by_label_contains("33 × 16").is_some());
    Ok(())
}

#[test]
fn a_picture_of_a_tool_that_made_room_leaves_a_note_and_no_error() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(dir.path())?;
    let shot = |width| {
        let png = raster(image::ImageFormat::Png, width, 16);
        f.store(f.owner, "Tool image.png", &png)
    };
    let (noted, stale) = (shot(32)?, shot(33)?);
    let turn = f.add("look", "Here it is", &[]);
    let set = |steps: serde_json::Value| {
        let sql = "UPDATE turns SET steps=?,finished=2 WHERE session=?";
        let place = [steps.to_string(), turn.to_string()];
        assert_eq!(f.db.execute(sql, place).unwrap(), 1);
    };
    let step = |id| serde_json::json!({"action":"Called","target":"shot","returned":[id]});
    set(serde_json::json!([step(noted), step(stale)]));
    f.mount(&mut h, false);
    wait(&mut h, |h| {
        h.query_by_label_contains("Worked for").is_some()
    });
    h.get_by_label_contains("Worked for").click();
    wait(&mut h, |h| f.pictures(h).media.visible.len() == 2);

    // One went with its note. The other did too, but this window still has the turn from before.
    let note = "Older image deleted to make room.";
    let gone = serde_json::json!({"action":"Called","target":"shot","withheld":note});
    f.db.execute("DELETE FROM chat_attachments", []).unwrap();
    set(serde_json::json!([gone, step(stale)]));
    let owner = f.owner;
    let chat = h.state_mut().conversations.get_mut(&owner).unwrap();
    chat.updated = None;
    chat.pictures.saved.clear();
    let painted = |h: &Window, text: &str| {
        let shapes = &h.output().shapes;
        shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == text))
    };
    wait(&mut h, |h| {
        h.query_by_label(note).is_some() && painted(h, "Deleted")
    });
    assert!(!painted(&h, "Unavailable"));
    // Only the one that the window still has is there to open, and tells it too.
    h.get_by_label("Open tool image 1").click();
    wait(&mut h, |h| painted(h, "This image was deleted."));
    assert!(!painted(&h, ruca_sessions::chat::attachments::UNKNOWN));
    Ok(())
}

/// Runs until something is on the clipboard, or has gone wrong.
#[track_caller]
fn copied(h: &mut Window) -> Result<egui::ColorImage, String> {
    let until = Instant::now() + Duration::from_secs(60);
    let before = toast::said(&h.ctx).len();
    loop {
        h.step();
        for command in &h.output().platform_output.commands {
            if let OutputCommand::CopyImage(image) = command {
                assert!(toast::said(&h.ctx).contains(&"Image copied".to_owned()));
                return Ok(image.clone());
            }
        }
        if let Some(why) = toast::said(&h.ctx).get(before) {
            return Err(why.clone());
        }
        assert!(Instant::now() < until, "nothing was copied");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn choose(h: &mut Window, picture: &str, what: &str) {
    h.get_by_label(picture).click_secondary();
    h.run_steps(3);
    h.get_by_label(what).click();
}

#[test]
fn a_picture_is_copied_as_it_is_from_its_tile_and_from_the_viewer() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(dir.path())?;
    let clear = [200, 100, 50, 128];
    let mut png = io::Cursor::new(vec![]);
    image::RgbaImage::from_pixel(3, 2, image::Rgba(clear))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let still = f.store(f.owner, "still.png", &png.into_inner())?;
    let moving = f.store(f.owner, "moving.gif", &crate::image_decode::fixtures::gif())?;
    f.add("question", "answer", &[still, moving]);
    f.mount(&mut h, false);
    wait(&mut h, |h| f.pictures(h).media.visible.len() == 2);

    choose(&mut h, "Open image 1", "Copy Image");
    // The menu is the picture's, not that of the message.
    let image = copied(&mut h).unwrap();
    assert_eq!((image.size, image.pixels[5].to_array()), ([3, 2], clear));
    h.run_steps(3);
    // Of one that moves it is the first frame.
    choose(&mut h, "Open image 2", "Copy Image");
    let image = copied(&mut h).unwrap();
    assert_eq!(
        image.pixels[0].to_array(),
        crate::image_decode::fixtures::RED
    );
    h.run_steps(3);

    h.get_by_label("Open image 1").click();
    wait(&mut h, |h| {
        h.query_by_label_contains("still.png   ·").is_some()
    });
    h.get_by_label("Copy Image").click();
    assert_eq!(copied(&mut h).unwrap().pixels[0].to_array(), clear);
    h.run_steps(3);
    // The keys are the menu's while it is open: Escape closes only that.
    h.get_by_label("Image preview").click_secondary();
    h.run_steps(3);
    assert_eq!(h.query_all_by_label("Copy Image").count(), 2);
    h.key_press(Key::ArrowRight);
    h.key_press(Key::Escape);
    h.run_steps(3);
    h.get_by_label("Image 1 of 2");
    assert_eq!(h.query_all_by_label("Copy Image").count(), 1);
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(f.pictures(&h).viewer.is_none());
    // The focus is back on the tile, whose menu the keys open too.
    h.key_press_modifiers(egui::Modifiers::SHIFT, Key::F10);
    h.run_steps(3);
    h.get_by_label("Copy Image").click();
    assert_eq!(copied(&mut h).unwrap().size, [3, 2]);
    Ok(())
}

#[test]
fn a_picture_is_saved_whole_where_the_user_says_also_once_its_chat_is_left() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(dir.path())?;
    let bytes = crate::image_decode::fixtures::gif();
    let id = f.store(f.owner, "moving.gif", &bytes)?;
    f.add("question", "answer", &[id]);
    f.mount(&mut h, false);
    wait(&mut h, |h| f.pictures(h).media.visible.len() == 1);
    let to = dir.path().join("mine.gif");
    for path in [None, Some(to.clone())] {
        choose(&mut h, "Open image 1", "Save Image As…");
        // The dialog opens a moment after the click, when nothing else is drawn of the chat.
        let ctx = h.ctx.clone();
        let until = Instant::now() + Duration::from_secs(10);
        while h.state().native_picker.is_none() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
            h.step();
            let chosen = path.clone().into_iter().collect();
            if crate::picker::asked(&ctx) {
                h.state_mut().mock_selected_files(&ctx, chosen);
            }
        }
        h.state_mut().benches.get_mut(&f.path).unwrap().focus(1);
        h.run_steps(3);
        if path.is_none() {
            h.run_steps(20);
            assert!(!to.exists() && toast::said(&ctx).is_empty());
            h.state_mut().benches.get_mut(&f.path).unwrap().focus(0);
            wait(&mut h, |h| f.pictures(h).media.visible.len() == 1);
        }
    }
    wait(&mut h, |h| !toast::said(&h.ctx).is_empty());
    assert_eq!(toast::said(&h.ctx), [format!("Saved to {}", to.display())]);
    assert_eq!(fs::read(to)?, bytes);
    Ok(())
}

#[test]
fn a_picture_of_the_workspace_is_the_one_that_is_shown_or_none() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(dir.path())?;
    let path = f.path.join("local.png");
    fs::write(&path, raster(image::ImageFormat::Png, 31, 17))?;
    f.add("question", "@local.png", &[]);
    f.mount(&mut h, false);
    wait(&mut h, |h| f.pictures(h).media.visible.len() == 1);
    let tile = "Open image local.png";
    choose(&mut h, tile, "Copy Image");
    assert_eq!(copied(&mut h).unwrap().size, [31, 17]);
    h.run_steps(3);
    // Another picture has its place, or none.
    fs::write(&path, raster(image::ImageFormat::Png, 20, 64))?;
    choose(&mut h, tile, "Copy Image");
    let why = copied(&mut h).unwrap_err();
    assert!(
        why.starts_with("Couldn't copy image. The image changed."),
        "{why}"
    );
    h.run_steps(3);
    fs::remove_file(&path)?;
    choose(&mut h, tile, "Save Image As…");
    let why = copied(&mut h).unwrap_err();
    assert!(why.starts_with("Couldn't save image. "), "{why}");
    assert!(h.state().native_picker.is_none());
    Ok(())
}

#[test]
fn a_message_file_opens_only_the_verified_copy_of_its_own_chat() -> io::Result<()> {
    use ruca_sessions::chat::files::{Attached, notes};
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let other = f.sessions.chats()?.create(&f.path, Provider::Claude)?;
    let own = f.store(f.owner, "review\x60doc.txt", b"This is the verified file.")?;
    let foreign = f.store(other, "other.txt", b"Private elsewhere")?;
    let make = |id: Uuid, name: &str| Attached {
        name: name.into(),
        about: "text".into(),
        id,
        // Deliberately even the first path is not where this attachment is stored.
        path: format!("unsafe/chat-files/{other}/{id}/{name}"),
    };
    let prompt = format!(
        "Read{}",
        notes(&[make(own, "review_doc.txt"), make(foreign, "other.txt")])
    );
    f.add(&prompt, "answer", &[]);
    f.mount(&mut h, false);
    wait(&mut h, |h| {
        h.query_by_label("review_doc.txt · text").is_some()
    });
    h.get_by_label("review_doc.txt · text").click();
    wait(&mut h, |h| {
        h.query_by_label("This is the verified file.").is_some()
    });
    h.get_by_label("Close preview").click();
    h.run_steps(4);
    h.get_by_label("other.txt · text").click();
    wait(&mut h, |h| {
        h.query_by_label_contains("Unknown attachment").is_some()
    });
    assert!(h.query_by_label("Private elsewhere").is_none());
    Ok(())
}
