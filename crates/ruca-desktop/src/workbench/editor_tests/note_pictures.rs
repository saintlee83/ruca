//! Pictures pasted and dropped into a Markdown file, with their files and links.
use super::{super::note_pictures::Picture, typing::*, *};
use crate::{
    input_method_tests::{Ask, Mac, Stroke, korean},
    terminal::image_paste,
};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

const PNG: &[u8] = include_bytes!("../../../assets/ruca.png");

/// The note is in a folder, and its editor has the keyboard.
fn note(root: &Path, marked: &str) -> io::Result<Window> {
    fs::create_dir_all(root.join("project/docs"))?;
    let mut h = open(root, "docs/note.md", "")?;
    crate::terminal::install_image_paste(&h.ctx);
    set(&mut h, "docs/note.md", marked);
    Ok(h)
}

fn text(h: &Window) -> String {
    shown(h, "docs/note.md")
}

/// One frame of the window, as eframe draws it.
fn step(h: &mut Window) {
    h.step();
    crate::terminal::finish_paste_frame(&h.ctx);
}

/// Pastes what is on a clipboard with the picture `read` gives, and maybe a text besides.
fn paste(h: &mut Window, said: Option<&str>, read: image_paste::Reader) {
    step(h);
    step(h);
    image_paste::inject(&h.ctx, read);
    let event = egui_winit::clipboard::paste_event(&h.ctx, said.map(str::to_owned), false);
    h.input_mut().events.push(event.expect("the note takes it"));
    step(h);
}

fn settle(h: &mut Window) {
    let until = Instant::now() + Duration::from_secs(10);
    while h.state().note_pictures.saving() {
        assert!(Instant::now() < until, "the picture was never saved");
        std::thread::sleep(Duration::from_millis(5));
        step(h);
    }
    h.run_steps(3);
}

fn files(h: &Window) -> Vec<String> {
    let root = h.state().workspace.as_ref().unwrap();
    let files = fs::read_dir(root.join("docs")).unwrap();
    let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<_> = names.filter(|name| name != "note.md").collect();
    names.sort();
    names
}

/// A picture that is read once its sender says so.
fn slow() -> (mpsc::Sender<()>, image_paste::Reader) {
    let (go, wait) = mpsc::channel();
    let read = move || {
        wait.recv().map_err(io::Error::other)?;
        Ok(PNG.to_vec())
    };
    (go, Box::new(read))
}

#[test]
fn a_pasted_picture_is_saved_beside_the_note_and_linked() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = note(temp.path(), "a ^old| b")?;
    paste(&mut h, None, Box::new(|| Ok(PNG.to_vec())));
    settle(&mut h);
    let [name] = &files(&h)[..] else {
        panic!("{:?}", files(&h));
    };
    assert!(
        name.starts_with("ruca-paste-") && name.ends_with(".png"),
        "{name}"
    );
    let root = h.state().workspace.clone().unwrap();
    assert_eq!(fs::read(root.join("docs").join(name))?, PNG);
    assert_eq!(text(&h), format!("a ![]({name})| b"));
    assert!(h.state().has_edits());
    // The link goes with one step back. The file stays.
    press(&mut h, UNDO);
    assert_eq!(text(&h), "a ^old| b");
    assert_eq!(files(&h).len(), 1);
    press(&mut h, REDO);
    assert_eq!(text(&h), format!("a ![]({name})| b"));

    // Text goes before a picture that is on the clipboard too.
    paste(&mut h, Some("cells"), Box::new(|| Ok(PNG.to_vec())));
    settle(&mut h);
    assert_eq!(text(&h), format!("a ![]({name})cells| b"));
    assert_eq!(files(&h).len(), 1);
    Ok(())
}

#[test]
fn copied_picture_files_are_linked_and_other_files_are_named() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = note(temp.path(), "a ^old| b")?;
    let copy = |h: &Window, names: &[&str]| {
        let files = names.iter().map(|name| temp.path().join(name));
        image_paste::copy_files(&h.ctx, &files.collect::<Vec<_>>());
    };
    for name in ["one.png", "two.svg"] {
        fs::write(temp.path().join(name), PNG)?;
    }
    let icon = || -> image_paste::Reader { Box::new(|| panic!("the files go before it")) };
    copy(&h, &["one.png", "two.svg"]);
    paste(&mut h, Some("one.png\ntwo.svg"), icon());
    settle(&mut h);
    assert_eq!(files(&h), ["one.png", "two.svg"]);
    let shown = text(&h);
    let links = shown.strip_prefix("a ").and_then(|s| s.strip_suffix("| b"));
    let links: Vec<_> = links.unwrap().split_whitespace().collect();
    assert_eq!(links.concat(), "![](one.png)![](two.svg)", "{shown}");
    copy(&h, &["one.png", "table.csv"]);
    paste(&mut h, Some("table.csv"), icon());
    assert!(text(&h).ends_with("table.csv| b"), "{}", text(&h));
    Ok(())
}

#[test]
fn what_is_typed_meanwhile_stays_and_pictures_keep_their_order() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = note(temp.path(), "가나|다")?;
    let (first, read) = slow();
    paste(&mut h, None, read);
    let (second, read) = slow();
    paste(&mut h, None, read);
    h.get_by_label("Saving picture…");
    assert_eq!(files(&h), [""; 0]);
    type_text(&mut h, "x");
    press(&mut h, (NONE, Key::Home));
    type_text(&mut h, "처음");
    assert_eq!(text(&h), "처음|가나x다", "no link before its file");
    second.send(()).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    h.run_steps(3);
    assert_eq!(text(&h), "처음|가나x다", "it waits for the one before");
    first.send(()).unwrap();
    settle(&mut h);
    let names = files(&h);
    let link = |name: &String| format!("![]({name})");
    let both = [
        link(&names[0]) + &link(&names[1]),
        link(&names[1]) + &link(&names[0]),
    ];
    let shown = text(&h);
    let between = shown.strip_prefix("처음|가나").unwrap();
    let between = between.strip_suffix("x다").unwrap();
    assert!(both.iter().any(|both| both == between), "{shown}");
    Ok(())
}

#[test]
fn a_picture_whose_place_is_gone_is_kept_and_named() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    for closed in [false, true] {
        let root = temp.path().join(closed.to_string());
        let mut h = note(&root, "one\nx|y\nthree")?;
        let (go, read) = slow();
        paste(&mut h, None, read);
        if closed {
            let explorer = h.state_mut().explorer.as_mut().unwrap();
            explorer.documents.pop();
            explorer.active = 0;
        } else {
            press(&mut h, (COMMAND.plus(SHIFT), Key::K));
            assert_eq!(text(&h), "one\nt|hree");
        }
        go.send(()).unwrap();
        settle(&mut h);
        let [name] = &files(&h)[..] else {
            panic!("{:?}", files(&h));
        };
        let said = crate::toast::said(&h.ctx).join("\n");
        assert!(
            said.contains(name.as_str()) && said.contains("docs/note.md"),
            "{said}"
        );
        if !closed {
            assert_eq!(text(&h), "one\nt|hree");
        }
    }
    Ok(())
}

#[test]
fn a_dropped_picture_never_takes_the_place_of_a_file() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let away = temp.path().join("away");
    fs::create_dir(&away)?;
    let mut h = note(temp.path(), "a^b|c")?;
    let root = h.state().workspace.clone().unwrap();
    fs::write(root.join("docs/shot.png"), "mine")?;
    for name in ["shot.png", "큰 그림.svg", "table.csv"] {
        fs::write(away.join(name), name)?;
    }
    fs::write(away.join("huge.jpg"), vec![0; 16 * 1024 * 1024 + 1])?;
    let drop = |h: &mut Window, field: &str, names: &[&str]| {
        let at = source(h, field).interact_rect.center();
        h.input_mut().events.push(Event::PointerMoved(at));
        for name in names {
            h.input_mut().dropped_files.push(egui::DroppedFile {
                path: Some(away.join(name)),
                ..Default::default()
            });
        }
        step(h);
        settle(h);
    };
    drop(&mut h, "docs/note.md", &["table.csv"]);
    assert_eq!(
        (text(&h).as_str(), files(&h)),
        ("a^b|c", vec!["shot.png".into()])
    );
    drop(
        &mut h,
        "docs/note.md",
        &["shot.png", "table.csv", "huge.jpg", "큰 그림.svg"],
    );
    // At the caret, not in the place of what is selected.
    let links = "![](shot%20copy.png) ![](%ED%81%B0%20%EA%B7%B8%EB%A6%BC.svg)";
    assert_eq!(
        h.state().explorer.as_ref().unwrap().documents[1].text,
        format!("ab{links}c")
    );
    assert_eq!(files(&h), ["shot copy.png", "shot.png", "큰 그림.svg"]);
    assert_eq!(fs::read(root.join("docs/shot.png"))?, b"mine");
    assert_eq!(fs::read(root.join("docs/shot copy.png"))?, b"shot.png");
    let said = h.state_mut().error.take().unwrap_or_default();
    assert!(
        said.contains("huge.jpg: It is larger than 16 MiB"),
        "{said}"
    );
    fs::create_dir(root.join("folder.png"))?;
    drop(
        &mut h,
        "docs/note.md",
        &["gone.png", "../project/folder.png"],
    );
    let said = h.state_mut().error.take().unwrap_or_default();
    assert!(said.contains("gone.png: "), "{said}");
    assert!(said.contains("folder.png: Only a regular file"), "{said}");
    assert_eq!(files(&h).len(), 3);

    // One of the workspace is linked where it is.
    fs::write(root.join("logo.png"), PNG)?;
    set(&mut h, "docs/note.md", "|");
    let id = source(&h, "docs/note.md").id;
    let ctx = h.ctx.clone();
    let own = vec![Picture::File(root.join("logo.png"))];
    let path = Path::new("docs/note.md");
    h.state_mut().give_pictures(&ctx, path, id, own, false);
    settle(&mut h);
    assert_eq!(text(&h), "![](../logo.png)|");
    assert_eq!(files(&h).len(), 3);

    // Other files and a rendered document do not take any.
    drop(&mut h, "left.txt", &["shot.png"]);
    assert_eq!(texts(&h)[0], "idle");
    h.state_mut().explorer.as_mut().unwrap().documents[1].read_only = true;
    drop(&mut h, "docs/note.md", &["shot.png"]);
    assert_eq!(text(&h), "![](../logo.png)|");
    assert_eq!(files(&h).len(), 3);
    Ok(())
}

#[test]
fn a_picture_that_cannot_be_saved_leaves_nothing() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = note(temp.path(), "a|")?;
    paste(&mut h, None, Box::new(|| Ok(b"no picture".to_vec())));
    settle(&mut h);
    let said = h.state_mut().error.take().unwrap_or_default();
    assert!(said.contains("Unsupported clipboard image"), "{said}");
    assert_eq!((text(&h).as_str(), files(&h).len()), ("a|", 0));
    // An archived worktree is not written to.
    let path = h.state().workspace.clone().unwrap();
    let mut archived = h.state().workspaces.clone();
    archived.retain(|w| w.path == path);
    assert_eq!(archived.len(), 1);
    h.state_mut().archived = archived;
    paste(&mut h, None, Box::new(|| Ok(PNG.to_vec())));
    settle(&mut h);
    let said = h.state_mut().error.take().unwrap_or_default();
    assert!(said.contains("archived"), "{said}");
    assert_eq!((text(&h).as_str(), files(&h).len()), ("a|", 0));
    Ok(())
}

#[test]
fn ruca_closes_after_the_picture_is_in_its_note() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = note(temp.path(), "a|")?;
    let (go, read) = slow();
    paste(&mut h, None, read);
    h.state_mut().next = Some(crate::navigation::Navigation::Close);
    h.run_steps(3);
    assert!(h.state().next.is_some());
    assert!(h.query_by_label("Unsaved Changes").is_none());
    go.send(()).unwrap();
    settle(&mut h);
    assert!(text(&h).starts_with("a![](ruca-paste-"));
    h.get_by_label("Unsaved Changes");
    Ok(())
}

#[test]
fn a_comparison_holds_the_link_back_but_never_the_end_of_ruca() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = note(temp.path(), "a|")?;
    let root = h.state().workspace.clone().unwrap();
    let (go, read) = slow();
    paste(&mut h, None, read);
    fs::write(root.join("docs/note.md"), "from elsewhere")?;
    h.state_mut().explorer.as_mut().unwrap().refresh();
    crate::tests::documents_read(&mut h);
    h.run_steps(3);
    h.get_by_label("Compare").click();
    let until = Instant::now() + Duration::from_secs(10);
    let more = |h: &mut Window| {
        assert!(Instant::now() < until, "it never happened");
        std::thread::sleep(Duration::from_millis(5));
        step(h);
    };
    while !h.state().disk_change.comparing() {
        more(&mut h);
    }
    go.send(()).unwrap();
    while files(&h).is_empty() {
        more(&mut h);
    }
    (0..20).for_each(|_| more(&mut h));
    assert_eq!(texts(&h)[1], "a");
    assert!(h.state().note_pictures.saving());
    h.state_mut().next = Some(crate::navigation::Navigation::Close);
    settle(&mut h);
    assert!(texts(&h)[1].starts_with("a![](ruca-paste-"));
    Ok(())
}

#[test]
fn a_syllable_being_composed_is_left_whole() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = note(temp.path(), "|")?;
    let mut mac = Mac::new(&h.ctx);
    mac.types(&mut h, &korean("그림 하"), 1);
    let (go, read) = slow();
    paste(&mut h, None, read);
    go.send(()).unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    let more = |h: &mut Window| {
        assert!(Instant::now() < until, "it never happened");
        std::thread::sleep(Duration::from_millis(5));
        step(h);
    };
    while files(&h).is_empty() {
        more(&mut h);
    }
    (0..20).for_each(|_| more(&mut h));
    mac.types(
        &mut h,
        &[Stroke(vec![Ask::Mark("한".into())], Key::S, "s")],
        1,
    );
    assert_eq!(texts(&h)[1], "그림 한");
    let end = vec![Ask::Insert("한".into()), Ask::Insert(" ".into())];
    mac.types(&mut h, &[Stroke(end, Key::Space, " ")], 1);
    settle(&mut h);
    let link = format!("![]({})", files(&h)[0]);
    assert_eq!(text(&h), format!("그림 한{link} |"));

    // Closing Ruca does not wait for the end of a syllable.
    mac.types(&mut h, &korean("끝"), 1);
    paste(&mut h, None, Box::new(|| Ok(PNG.to_vec())));
    h.state_mut().next = Some(crate::navigation::Navigation::Close);
    settle(&mut h);
    assert!(texts(&h)[1].starts_with(&format!("그림 한{link} 끝![](")));
    Ok(())
}
