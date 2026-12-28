//! What a frame does for the open files while nothing happens, and what one change costs.
use super::{changes_mode::fixture, preview_find::toggle, *};
use crate::{document::COMPARES, markdown::parsed, watch::ASKED};

fn long() -> String {
    let words = "Words that fill some lines of the page. ".repeat(20);
    let sections = (0..80).map(|n| format!("## Part {n}\n\n{words}\n\n{words}\n\n"));
    sections.collect()
}

/// How often the disk was asked, texts were compared, and documents parsed and laid out.
fn work(h: &mut Window, frames: usize) -> [usize; 4] {
    let counts = [&ASKED, &COMPARES, &parsed::PARSED, &parsed::LAID_OUT];
    for count in counts {
        count.set(0);
    }
    h.run_steps(frames);
    counts.map(|count| count.get())
}

/// Waits until no frame asks for another one at once.
fn rests(h: &mut Window) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(90);
    let at_once = std::time::Duration::from_millis(200);
    while h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay < at_once {
        let causes = h.ctx.repaint_causes();
        assert!(std::time::Instant::now() < until, "{causes:?}");
        h.run_steps(1);
    }
}

#[test]
fn frames_in_which_nothing_happens_do_no_work_for_the_open_files() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = fixture(temp.path())?;
    let root = h.state().workspace.clone().unwrap();
    let app = h.state_mut();
    for n in 0..30 {
        let name = format!("{n}.txt");
        fs::write(root.join(&name), "text")?;
        app.explorer
            .as_mut()
            .unwrap()
            .preview(name.clone().into())?;
        let tabs = app.benches.get_mut(&root).unwrap();
        tabs.reveal(Tab::File(name.into()));
    }
    let text = format!("![gone](gone.gif)\n\n{}", long());
    fs::write(root.join("note.md"), text)?;
    app.previews.insert("note.md".into());
    app.next = Some(crate::navigation::Navigation::File("note.md".into()));
    h.run_steps(5);
    // One with edits of its own, too.
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.documents[3].text.push('!');
    assert!(
        h.state()
            .md_images
            .values()
            .all(|link| link.revision.is_none())
    );
    assert_eq!(h.state().md_images.len(), 1);
    h.run_steps(2);
    let [asked, compared, parsed, laid_out] = work(&mut h, 10);
    assert_eq!([asked, compared, parsed], [0; 3]);
    assert!(laid_out < 100, "{laid_out} parts in ten frames");
    assert!(h.state().has_edits());
    rests(&mut h);

    // The picture shows once it is there, and one change asks for each thing once.
    fs::write(root.join("gone.gif"), crate::image_decode::fixtures::gif())?;
    let ctx = h.ctx.clone();
    h.state_mut().read_again(&ctx);
    let [asked, compared, parsed, _] = work(&mut h, 10);
    assert!((1..4).contains(&asked), "{asked}");
    assert_eq!([compared, parsed], [0; 2]);
    assert!(
        h.state()
            .md_images
            .values()
            .all(|link| link.revision.is_some())
    );
    Ok(())
}

#[test]
fn typing_beside_the_preview_of_a_long_file_lays_out_little_of_it() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let text = long();
    let mut h = split(
        temp.path(),
        [("left.txt", "left"), ("note.md", &text)],
        false,
    )?;
    h.state_mut().side_previews.insert("note.md".into());
    h.run_steps(4);
    click_source(&mut h, "note.md");
    h.run_steps(3);
    // The pointer rests over the preview, where a line could take a note.
    let scroll = editor_view::id(h.state().workspace.as_ref().unwrap(), Path::new("note.md"));
    let body = h.ctx.read_response(scroll.with("preview-body")).unwrap();
    let at = body.rect.center();
    h.input_mut().events.push(Event::PointerMoved(at));
    h.run_steps(3);
    for letter in ["a", "b", "한"] {
        h.input_mut().events.push(Event::Text(letter.into()));
        let [asked, _, parsed, laid_out] = work(&mut h, 2);
        assert_eq!((asked, parsed), (0, 1), "{letter}");
        assert!(laid_out < 40, "{laid_out} parts for {letter}");
    }
    assert!(texts(&h)[1].contains("ab한"));
    // After a pause the lines under the pointer are known again.
    h.run_steps(4);
    h.get_by_role_and_label(Role::Button, "Add note");
    rests(&mut h);
    Ok(())
}

#[test]
fn a_preview_that_was_turned_to_goes_on_with_the_text_that_was_typed() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = split(
        temp.path(),
        [("left.txt", "left"), ("note.md", "# Old\n")],
        false,
    )?;
    click_source(&mut h, "note.md");
    toggle(&mut h);
    h.get_by_label("Old");
    toggle(&mut h);
    command(&mut h, Key::A);
    type_text(&mut h, "# New");
    toggle(&mut h);
    h.get_by_label("New");
    // Undone while the preview shows it, as the menu does.
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.documents[1].discard();
    h.run_steps(2);
    h.get_by_label("Old");
    assert!(h.query_by_label("New").is_none());
    Ok(())
}
