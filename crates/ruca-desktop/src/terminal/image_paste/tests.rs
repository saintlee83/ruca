use super::*;
use image::DynamicImage;
use std::{
    fs,
    io::Cursor,
    time::{Duration, Instant},
};

fn fixture(format: ImageFormat, width: u32) -> Vec<u8> {
    let mut encoded = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(width, 4)
        .write_to(&mut encoded, format)
        .unwrap();
    encoded.into_inner()
}

fn wait(images: &mut Images, mut send: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<Chip> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(result) = images.poll(&mut send) {
            return result;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn paste_paths_are_private_quoted_and_ordered_before_input() -> io::Result<()> {
    let ctx = Context::default();
    let root = tempfile::tempdir()?;
    #[cfg(unix)]
    let dir = root.path().join("Ruca's 한글 $(a)");
    #[cfg(windows)]
    let dir = root.path().join("Ruca's 한글 (a)");
    fs::create_dir(&dir)?;
    for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Tiff] {
        let image = prepare(&ctx, &fixture(format, 8), &dir)?;
        let path = image.file.to_path_buf();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o077, 0);
        }
        assert_eq!(
            image::guess_format(&fs::read(&path)?).unwrap(),
            ImageFormat::Png
        );
        let mut images = Images {
            pending: Some(Pending {
                save: Job::start(&ctx, move || Ok(image)),
                bracketed: true,
                following: vec![],
            }),
            ..Default::default()
        };
        images.defer("한글".as_bytes()).unwrap()?;
        images.defer(b"\r").unwrap()?;
        assert!(images.start(&ctx, route::encoded(vec![]), false).is_err());
        let mut sent = Vec::new();
        let chip = wait(&mut images, |input| {
            sent.extend_from_slice(input);
            Ok(())
        })?;
        let word = safe_word(&path).unwrap();
        #[cfg(unix)]
        assert!(word.contains(r#"Ruca'"'"'s 한글 $(a)"#));
        #[cfg(windows)]
        assert!(word.starts_with('"') && word.ends_with('"') && word.contains("Ruca's 한글 (a)"));
        assert_eq!(sent, format!("\x1b[200~{word}\x1b[201~ 한글\r").as_bytes());
        assert_eq!(chip.path, path);
        assert!(chip.preview.is_some());
        drop(chip);
        assert!(path.is_file());
        assert!(images.defer(b"done").is_none());
        drop(images);
        assert!(!path.exists());
    }
    Ok(())
}

#[test]
fn failed_pastes_leave_no_file_or_phantom_input() -> io::Result<()> {
    let ctx = Context::default();
    let dir = tempfile::tempdir()?;
    for bytes in [
        vec![],
        b"not a picture".to_vec(),
        fixture(ImageFormat::Png, 8193),
    ] {
        assert!(prepare(&ctx, &bytes, dir.path()).is_err());
    }
    assert_eq!(dir.path().read_dir()?.count(), 0);
    for reject in [true, false] {
        let image = prepare(&ctx, &fixture(ImageFormat::Png, 4), dir.path())?;
        let path = image.file.to_path_buf();
        let mut images = Images {
            pending: Some(Pending {
                save: Job::start(&ctx, move || Ok(image)),
                bracketed: false,
                following: vec![],
            }),
            size: if reject { 0 } else { MAX_STORAGE - 1 },
            ..Default::default()
        };
        let failed = wait(&mut images, |input| {
            assert!(reject, "over-quota image sent");
            assert_eq!(input, format!("{} ", safe_word(&path).unwrap()).as_bytes());
            Err(io::Error::other("session ended"))
        });
        assert!(failed.is_err());
        assert!(images.files.is_empty() && !path.exists());
        assert!(images.poll(|_| panic!("sent twice")).is_none());
    }
    Ok(())
}

#[test]
fn injected_pastes_stay_in_one_pane_and_only_the_latest_four_are_shown() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = ruca_sessions::Store::at(root.path())?;
    // A failed worker gives the test a real session record without a live shell.
    let cwd = root.path();
    assert!(sessions.start(cwd, &[], cwd).is_err());
    let id = sessions.list()?[0].id;
    let mut pane = Terminal::attach(sessions.open(id)?)?;
    let ctx = Context::default();
    let other = egui::Id::new("first terminal in split");
    let output = ctx.run(Default::default(), |ctx| {
        ctx.memory_mut(|m| m.request_focus(other));
        pane.request_paste(ctx);
        assert_eq!(ctx.memory(|m| m.focused()), Some(pane.input_id()));
    });
    assert!(
        output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .any(|command| matches!(command, egui::ViewportCommand::RequestPaste))
    );
    assert!(!pane.image_paste(&ctx, || Ok(None)));
    assert!(pane.pasted.is_none());
    let mut paths = vec![];
    for _ in 0..5 {
        assert!(pane.image_paste(&ctx, || Ok(Some(route::encoded(fixture(
            ImageFormat::Png,
            8
        ))))));
        let chip = wait(pane.pasted.as_mut().unwrap(), |_| Ok(()))?;
        paths.push(chip.path.clone());
        pane.remember_image(chip);
    }
    assert_eq!(pane.images.len(), 4);
    assert_eq!(pane.images[0].path, paths[1]);
    assert_eq!(pane.images.last().unwrap().path, paths[4]);
    assert!(paths.iter().all(|path| path.exists()));
    drop(pane);
    assert!(paths.iter().all(|path| !path.exists()));
    Ok(())
}

#[test]
fn a_transfer_error_never_submits_the_enter_that_followed_it() -> io::Result<()> {
    let ctx = Context::default();
    for reader in [
        route::encoded(vec![1, 2, 3]),
        Box::new(|| Err(io::Error::other("clipboard changed"))) as Reader,
    ] {
        let mut images = Images::default();
        images.start(&ctx, reader, true)?;
        images.defer(b"should not run\r").unwrap()?;
        assert!(
            wait(&mut images, |_| panic!(
                "failed paste submitted subsequent input"
            ))
            .is_err()
        );
        assert!(!images.waiting() && images.files.is_empty());
    }
    Ok(())
}

#[test]
fn a_full_pane_does_not_read_another_image_or_submit_the_enter() -> io::Result<()> {
    let ctx = Context::default();
    let mut images = Images {
        size: MAX_STORAGE,
        ..Default::default()
    };
    images.start(
        &ctx,
        Box::new(|| panic!("must reject before the read")),
        false,
    )?;
    images.defer(b"\r").unwrap()?;
    assert!(wait(&mut images, |_| panic!("must not send Enter")).is_err());
    assert!(!images.waiting());
    Ok(())
}

#[test]
fn a_long_paste_error_stays_inside_the_resized_terminal() -> io::Result<()> {
    use crate::split::{PaneContext, Split};
    use egui::{Frame, Id, Pos2, Rect, vec2};
    let root = tempfile::tempdir()?;
    let sessions = ruca_sessions::Store::at(root.path())?;
    for _ in 0..2 {
        assert!(sessions.start(root.path(), &[], root.path()).is_err());
    }
    let records = sessions.list()?;
    let left = Terminal::attach(sessions.open(records[0].id)?)?;
    let right = Terminal::attach(sessions.open(records[1].id)?)?;
    let panel = Id::new(("split", right.id()));
    let inputs = [left.input_id(), right.input_id()];
    let mut split = Split::Branch {
        first: Box::new(Split::Leaf(left)),
        second: Box::new(Split::Leaf(right)),
        down: false,
        ratio: serde_json::from_str("0.22")?,
    };
    let ctx = Context::default();
    crate::configure_style(&ctx);
    let draw = |tree: &mut Split<Terminal>| {
        let mut geometry = None;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1080., 560.))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(Frame::NONE)
                    .show(ctx, |ui| {
                        tree.show(
                            ui,
                            &[],
                            false,
                            PaneContext {
                                links: None,
                                others: &[],
                                fork_agents: None,
                                layout: None,
                                chat: crate::chat::cli::Place {
                                    sessions: &sessions,
                                    workspace: crate::chat::Workspace {
                                        active: true,
                                        drafts: None,
                                        changed_files: true,
                                        behavior: Default::default(),
                                        cwd: root.path(),
                                        files: None,
                                        pictures: None,
                                        peers: &[],
                                    },
                                    width: "comfortable",
                                    appearance: &Default::default(),
                                },
                            },
                        );
                    });
                let seam = crate::controls::panel_handle(ctx, panel)
                    .unwrap()
                    .rect
                    .center()
                    .x;
                let [left, right] = inputs.map(|id| ctx.read_response(id).unwrap().rect);
                geometry = Some((seam, left, right));
            },
        );
        let geometry = geometry.unwrap();
        if tree.leaves()[0].error.is_some() {
            for caption in ["Retry", "Close Pane", "Copy error details", "Dismiss"] {
                assert!(
                    output.shapes.iter().any(|item| {
                        let egui::Shape::Text(text) = &item.shape else {
                            return false;
                        };
                        text.galley.text() == caption
                            && item.clip_rect.contains_rect(text.visual_bounding_rect())
                            && text.visual_bounding_rect().right() <= geometry.0
                    }),
                    "hidden terminal action {caption}"
                );
            }
        }
        geometry
    };
    let expected = draw(&mut split);
    split.leaves_mut()[0].error = Some(format!(
        "Image paste failed. {}",
        "very long details ".repeat(12)
    ));
    for _ in 0..2 {
        let (seam, left, right) = draw(&mut split);
        assert!(
            left.right() <= seam && right.left() >= seam,
            "{left:?}, seam {seam}, {right:?}"
        );
        assert_eq!(
            (seam, left.x_range(), right),
            (expected.0, expected.1.x_range(), expected.2)
        );
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn page_notes_are_refused_where_each_pasted_line_would_run() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = ruca_sessions::Store::at(root.path())?;
    let cwd = root.path();
    assert!(sessions.start(cwd, &[], cwd).is_err());
    let mut pane = Terminal::attach(sessions.open(sessions.list()?[0].id)?)?;
    let notes = "Page: https://example.org/\nrm -r .\n";
    assert!(pane.paste_notes(notes, Vec::new()).is_err());
    assert!(pane.pasted.is_none() && pane.error.is_none());
    Ok(())
}
