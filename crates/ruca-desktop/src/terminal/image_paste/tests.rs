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
    let deadline = Instant::now() + Duration::from_secs(10);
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
        let word = shell_word(&path).unwrap();
        #[cfg(unix)]
        assert!(word.contains(r"Ruca'\''s 한글 $(a)"));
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
            assert_eq!(input, format!("{} ", shell_word(&path).unwrap()).as_bytes());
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
