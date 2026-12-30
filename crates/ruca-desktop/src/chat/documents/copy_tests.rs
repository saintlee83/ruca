//! A file of any kind goes along as a copy that the chat keeps, or nothing is sent.
use super::{
    source,
    tests::{Fixture, Window, wait},
};
use crate::chat::pictures::{self, File};
use egui_kittest::kittest::{NodeT, Queryable};
use ruca_sessions::chat::{attachments::MAX_BYTES, files::split};
use std::{fs, io, path::Path};

const BYTES: &[u8] = b"%PDF-1.7\0\xff\xfe";

fn agree(h: &mut Window, f: &Fixture) {
    h.get_by_label("Attach a copy").click();
    wait(h, |h| f.chat(h).documents.ready());
}

fn nothing_sent(h: &Window, f: &Fixture) -> io::Result<()> {
    assert!(f.queued()?.is_empty());
    assert!(f.store.chats()?.attachments(f.id)?.is_empty());
    assert_eq!(f.chat(h).composer(), "Review");
    assert!(!f.chat(h).documents.is_empty());
    Ok(())
}

#[test]
fn a_copy_of_the_chosen_file_goes_along_once_the_user_agreed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let outside = root.path().join("report.pdf");
    fs::write(&outside, BYTES)?;
    let inside = f.path.join("inside.bin");
    fs::write(&inside, BYTES)?;
    // One in the workspace has its reference.
    f.picker(&mut h, vec![inside]);
    assert!(h.query_by_label("Attach a copy").is_none());
    h.get_by_label("Remove file inside.bin").click();
    h.run_steps(3);

    f.picker(&mut h, vec![outside.clone()]);
    h.get_by_label(super::COPIES);
    assert!(h.get_by_label("Queue").accesskit_node().is_disabled());
    agree(&mut h, &f);
    h.get_by_label("Copy · report.pdf · 11 B");
    h.get_by_label(super::COPIES);
    assert!(f.store.chats()?.attachments(f.id)?.is_empty());
    f.submit(&mut h);
    let queued = f.queued()?.pop().unwrap();
    let (body, files) = split(&queued.prompt);
    assert_eq!((body, files.len()), ("Review", 1));
    assert_eq!(fs::read(&files[0].path)?, BYTES);
    assert!(queued.image_attachments.is_empty());
    assert!(f.chat(&h).documents.is_empty());

    // The queue shows the file, not the line about it, and an edit keeps it.
    wait(&mut h, |h| {
        h.query_by_label("report.pdf · PDF, 11 B").is_some()
    });
    assert!(h.query_by_label_contains("[Ruca file").is_none());
    h.get_by_label("Edit message").click();
    h.run_steps(4);
    h.get_by_label("Save").click();
    h.run_steps(4);
    assert_eq!(f.queued()?.pop().unwrap().prompt, queued.prompt);
    Ok(())
}

#[test]
fn a_file_that_changed_or_cannot_be_copied_leaves_the_draft() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let file = root.path().join("log.bin");
    fs::write(&file, BYTES)?;
    f.picker(&mut h, vec![file.clone()]);
    agree(&mut h, &f);
    fs::write(&file, b"something else")?;
    f.submit(&mut h);
    h.get_by_label_contains("Attach the copy again before sending.");
    nothing_sent(&h, &f)?;

    // The bytes are stored, and then no copy can be laid.
    agree(&mut h, &f);
    let place = h.state().store.profile_dir().join("sessions/chat-files");
    fs::write(&place, "in the way")?;
    f.submit(&mut h);
    assert!(f.chat(&h).error.is_some());
    nothing_sent(&h, &f)?;
    fs::remove_file(&place)?;
    f.submit(&mut h);
    assert_eq!(f.queued()?.len(), 1);
    Ok(())
}

#[test]
fn a_deleted_message_leaves_nothing_of_its_attachments() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let file = root.path().join("a.bin");
    fs::write(&file, BYTES)?;
    let picture = root.path().join("b.png");
    image::RgbaImage::new(9, 12).save(&picture).unwrap();
    for button in ["Delete", "Clear all"] {
        if f.chat(&h).composer().is_empty() {
            let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
            chat.add_to_composer("Again");
            h.run_steps(4);
        }
        f.picker(&mut h, vec![file.clone(), picture.clone()]);
        agree(&mut h, &f);
        wait(&mut h, |h| f.chat(h).pictures.ready());
        f.submit(&mut h);
        let path = split(&f.queued()?[0].prompt).1[0].path.clone();
        assert_eq!(f.store.chats()?.attachments(f.id)?.len(), 2);
        wait(&mut h, |h| h.query_by_label("Edit message").is_some());
        if button == "Clear all" {
            f.store.chats()?.queue_add(f.id, "Other".into())?;
            wait(&mut h, |h| h.query_by_label("Other").is_some());
        }
        h.get_by_label(button).click();
        wait(&mut h, |_| {
            let chats = f.store.chats().unwrap();
            chats.attachments(f.id).unwrap().is_empty()
        });
        assert!(
            f.queued()?.is_empty() && !Path::new(&path).exists(),
            "{button}"
        );
    }
    Ok(())
}

#[test]
fn a_picture_too_large_for_a_message_can_go_as_a_copy() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let large = root.path().join("scan.png");
    fs::File::create(&large)?.set_len(pictures::BYTES + 1)?;
    f.picker(&mut h, vec![large]);
    assert!(f.chat(&h).pictures.is_empty());
    agree(&mut h, &f);
    h.get_by_label("Copy · scan.png · 8.0 MB");
    Ok(())
}

#[test]
fn only_a_regular_file_within_the_limits_is_copied() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("big.bin");
    let source = |path: &Path| source::Source::chosen(Path::new("/elsewhere"), path.into());
    let refused = |path: &Path, room| {
        let refused = source(path).unwrap().copy(None, room).err();
        refused.expect("it is refused").to_string()
    };
    fs::File::create(&path)?.set_len(MAX_BYTES + 1)?;
    assert!(refused(&path, u64::MAX).contains("up to 50 MB"));
    fs::File::create(&path)?.set_len(9)?;
    assert!(refused(&path, 8).contains("8 B is left"));
    assert!(source(&path)?.copy(None, 9).is_ok());
    assert!(refused(root.path(), 9).contains("regular local file"));
    #[cfg(unix)]
    {
        let link = root.path().join("link.bin");
        std::os::unix::fs::symlink(&path, &link)?;
        assert!(refused(&link, 9).contains("regular local file"));
    }
    Ok(())
}

#[test]
fn a_send_that_fails_keeps_no_copy() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (h, f) = Fixture::new(root.path())?;
    let chats = f.store.chats()?;
    let idle = chats.create(&f.path, ruca_sessions::chat::Provider::Codex)?;
    let file = File {
        name: "a.zip".into(),
        bytes: BYTES.into(),
        existing: 0,
    };
    let send = |text: &str, queue| {
        let files = ("", vec![file.clone()]);
        pictures::deliver(
            &chats,
            idle,
            text.into(),
            files,
            vec![],
            queue,
            Path::new("no-worker"),
        )
    };
    let laid = h.state().store.profile_dir().join("sessions/chat-files");
    // Too long together with the line about the file.
    assert!(send(&"x".repeat(super::MAX_PROMPT), true).is_err());
    assert!(chats.attachments(idle)?.is_empty());
    assert!(!laid.join(idle.to_string()).exists());
    // One that was saved before its worker failed to start keeps its copy.
    assert!(send("Now", false).is_err());
    let mut kept: Vec<_> = chats
        .history(idle, None, 5)?
        .into_iter()
        .map(|t| t.prompt)
        .collect();
    kept.push(send("Look", true)?.unwrap().prompt);
    assert_eq!(chats.attachments(idle)?.len(), kept.len());
    for prompt in kept {
        assert!(Path::new(&split(&prompt).1[0].path).exists());
    }
    Ok(())
}

#[test]
fn opening_a_binary_file_previews_only_its_bytes_and_never_sends_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let file = root.path().join("report.pdf");
    fs::write(&file, BYTES)?;
    f.picker(&mut h, vec![file]);
    h.get_by_label("External file · report.pdf").click();
    wait(&mut h, |h| {
        h.query_by_label_contains("in hexadecimal").is_some()
    });
    assert!(h.query_by_label("Include contents").is_none());
    h.get_by_label("Close preview").click();
    h.run_steps(4);
    nothing_sent(&h, &f)?;
    assert!(!f.chat(&h).documents.ready());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_preview_refuses_the_same_linked_directory_as_a_copy() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    fs::create_dir_all(root.join("real"))?;
    fs::write(root.join("real/read.txt"), "sensitive")?;
    std::os::unix::fs::symlink("real", root.join("alias"))?;
    let dir = cap_std::fs::Dir::open_ambient_dir(&root, cap_std::ambient_authority())?;
    let sessions = ruca_sessions::Store::at(&tmp.path().join("profile"))?;
    let linked = source::Source::Workspace("alias/read.txt".into());
    assert!(linked.copy(Some(&dir), MAX_BYTES).is_err());
    assert!(linked.preview(&sessions, None, Some(&dir)).is_err());
    Ok(())
}
