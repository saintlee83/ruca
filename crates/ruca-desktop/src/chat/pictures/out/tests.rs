use super::*;
use crate::image_decode::fixtures::{gif, raster};
use eframe::egui::OutputCommand;
use image::ImageFormat;
use std::{
    fs,
    sync::mpsc,
    time::{Duration, Instant},
};

fn file(name: &str, bytes: Vec<u8>) -> File {
    File::saved(name.into(), bytes)
}

/// Polls until nothing is under way, and gives what was copied.
fn settle(ctx: &Context, left: usize) -> Vec<ColorImage> {
    let until = Instant::now() + Duration::from_secs(60);
    while works(ctx, |works| works.len()) > left {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
        poll(ctx);
    }
    let commands = ctx.output(|o| o.commands.clone());
    let images = commands.into_iter().filter_map(|c| match c {
        OutputCommand::CopyImage(image) => Some(image),
        _ => None,
    });
    images.collect()
}

#[test]
fn a_picture_is_named_after_what_it_is_and_never_hidden() {
    let png = raster(ImageFormat::Png, 2, 2);
    for (name, bytes, expected) in [
        ("shot.png", gif(), "shot.gif"),
        ("run me.exe", png.clone(), "run me.png"),
        ("../../.bash:rc?.sh", png.clone(), "bash rc.png"),
        ("gnp.\u{202e}exe", png.clone(), "gnp.png"),
        ("사진.jpeg", raster(ImageFormat::Jpeg, 2, 2), "사진.jpg"),
        ("", png, "image.png"),
    ] {
        let (named, endings) = named(&file(name, bytes)).unwrap();
        assert_eq!(named, expected);
        assert!(endings.iter().any(|end| named.ends_with(end)));
    }
    assert!(named(&file("a.png", b"text".to_vec())).is_err());
}

#[test]
fn the_picture_copied_last_is_the_one_on_the_clipboard() {
    let ctx = Context::default();
    let (go, wait) = mpsc::channel::<()>();
    start(&ctx, What::Copy, move || {
        let _ = wait.recv();
        Ok(file("slow.png", raster(ImageFormat::Png, 1, 1)))
    });
    start(&ctx, What::Copy, || {
        Ok(file("last.png", raster(ImageFormat::Png, 2, 2)))
    });
    assert_eq!(settle(&ctx, 0)[0].size, [2, 2]);
    drop(go);
    std::thread::sleep(Duration::from_millis(50));
    poll(&ctx);
    assert_eq!(settle(&ctx, 0).len(), 1);
}

#[test]
fn a_picture_that_cannot_be_read_is_not_copied_and_the_reason_is_said() {
    let ctx = Context::default();
    // A small file that asks for more pixels than are ever decoded.
    let huge = raster(ImageFormat::Png, 9000, 1);
    start(&ctx, What::Copy, || Ok(file("huge.png", huge)));
    assert!(settle(&ctx, 0).is_empty());
    let said = toast::said(&ctx);
    assert!(said[0].starts_with("Couldn't copy image. "), "{said:?}");
}

#[test]
fn a_picture_that_is_to_be_saved_while_another_dialog_is_open_is_not_forgotten_silently() {
    let ctx = Context::default();
    assert!(picker::picture(
        &ctx,
        "a.png".into(),
        &["png"],
        vec![].into()
    ));
    let png = raster(ImageFormat::Png, 1, 1);
    start(&ctx, What::Save, || Ok(file("b.png", png)));
    settle(&ctx, 0);
    let said = toast::said(&ctx);
    assert_eq!(said, ["Couldn't save image. Another file dialog is open."]);
}

#[test]
fn the_bytes_take_the_place_of_a_link_and_of_nothing_when_they_cannot() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let bytes = raster(ImageFormat::Png, 3, 3);
    let to = dir.path().join("a.png");
    fs::write(&to, "old")?;
    write(&to, &bytes)?;
    assert_eq!(fs::read(&to)?, bytes);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let other = dir.path().join("other");
        fs::write(&other, "not to be touched")?;
        // As any new file of the user, not a private one.
        assert_eq!(fs::metadata(&to)?.mode(), fs::metadata(&other)?.mode());
        let link = dir.path().join("link.png");
        std::os::unix::fs::symlink(&other, &link)?;
        write(&link, &bytes)?;
        assert_eq!(fs::read_to_string(&other)?, "not to be touched");
        assert!(!fs::symlink_metadata(&link)?.is_symlink());
        assert_eq!(fs::read(&link)?, bytes);
    }
    // A folder stands there, or the folder is gone.
    let folder = dir.path().join("folder.png");
    fs::create_dir(&folder)?;
    fs::write(folder.join("inside"), "kept")?;
    let before = fs::read_dir(dir.path())?.count();
    let ctx = Context::default();
    save(&ctx, bytes.into(), folder.clone());
    save(&ctx, vec![1].into(), dir.path().join("gone/a.png"));
    settle(&ctx, 0);
    let said = toast::said(&ctx);
    assert_eq!(said.len(), 2);
    for why in said {
        assert!(why.starts_with("Couldn't save image. "), "{why}");
    }
    assert_eq!(fs::read_dir(dir.path())?.count(), before);
    assert_eq!(fs::read_to_string(folder.join("inside"))?, "kept");
    Ok(())
}
