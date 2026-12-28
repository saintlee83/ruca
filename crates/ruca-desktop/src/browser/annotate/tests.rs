//! The page's answers cross the same channel as in the app. No page is loaded.
use super::*;
use crate::browser::{
    Told,
    commands::Action,
    embedded_tests::{Window, page},
};
use crate::tests::window;
use egui::{Event, Modifiers, PointerButton};
use egui_kittest::kittest::Queryable;
use std::{io, sync::mpsc::Sender};

fn annotate<'a>(h: &'a mut Window, path: &Path, id: Uuid) -> &'a mut Annotate {
    let tabs = h.state_mut().benches.get_mut(path).unwrap();
    &mut tabs.browser_pages.open(id).annotate
}

/// Rows inside the strip are clicked at their centre, one step per pair of events.
fn press(h: &mut Window, label: &str) {
    let at = h.get_by_label(label).rect().center();
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerMoved(at));
        h.input_mut().events.push(Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.step();
    }
}

fn click(h: &mut Window, label: &str) {
    press(h, label);
    h.run_steps(3);
}

fn answer(name: &str) -> String {
    answer_to(name, &[])
}

fn answer_to(name: &str, known: &[u64]) -> String {
    serde_json::json!({
        "rect": [10, 20, 100, 40], "known": known, "url": "https://example.org/a#part", "tag": "button",
        "role": "", "name": name, "selector": "main > button", "text": "Save it",
    })
    .to_string()
}

fn tiff() -> Vec<u8> {
    let mut out = io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(40, 20)
        .write_to(&mut out, image::ImageFormat::Tiff)
        .unwrap();
    out.into_inner()
}

/// The user clicks the page, and the page answers.
fn pick(h: &mut Window, tx: &Sender<Told>, path: &Path, id: Uuid, name: &str) {
    tx.send(Told::Pick(20.0, 30.0, false)).unwrap();
    h.run_steps(2);
    let request = annotate(h, path, id).request;
    tx.send(Told::Picked(request, Some(answer(name)), Some(tiff())))
        .unwrap();
    h.run_steps(3);
}

/// The user clicks with Shift or Command held. The element is one hit before by `known`.
fn add(h: &mut Window, tx: &Sender<Told>, path: &Path, id: Uuid, name: &str, known: &[u64]) -> u64 {
    tx.send(Told::Pick(20.0, 30.0, true)).unwrap();
    h.run_steps(2);
    let request = annotate(h, path, id).request;
    let answer = answer_to(name, known);
    tx.send(Told::Picked(request, Some(answer), Some(tiff())))
        .unwrap();
    h.run_steps(3);
    request
}

fn selected(h: &mut Window, path: &Path, id: Uuid) -> Vec<String> {
    let notes = &annotate(h, path, id).selected;
    notes.iter().map(Note::label).collect()
}

fn note(h: &mut Window, tx: &Sender<Told>, path: &Path, id: Uuid, text: &str) {
    pick(h, tx, path, id, text);
    h.input_mut().events.push(Event::Text(text.into()));
    h.run_steps(2);
    click(h, "Add note");
}

fn saved(h: &mut Window, path: &Path, id: Uuid) {
    for _ in 0..3_000 {
        h.run_steps(2);
        let waiting = |n: &Note| matches!(n.shot, Shot::Saving(_));
        let annotate = annotate(h, path, id);
        if !annotate.notes.iter().chain(&annotate.card).any(waiting) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("the picture was never saved");
}

#[test]
fn only_the_toolbar_starts_the_picker_and_anything_else_ends_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (path, id, tx) = page(&mut h, "https://example.org/a");
    // Nothing the page's view reports is taken before the user asks.
    tx.send(Told::Pick(1.0, 1.0, false)).unwrap();
    tx.send(Told::Picked(0, Some(answer("Fake")), None))
        .unwrap();
    h.run_steps(3);
    assert!(annotate(&mut h, &path, id).card.is_none());

    let before = h.state().benches[&path].browser_pages.open[&id].page.place;
    let ends: [fn(&mut Window, &Sender<Told>); 5] = [
        |h, _| h.key_press(Key::Escape),
        |_, tx| tx.send(Told::Shortcut(Action::StopPicking)).unwrap(),
        |_, tx| tx.send(Told::Provisional(None, false)).unwrap(),
        |h, _| {
            // The window's own frame does this for a tab that was not drawn.
            for tabs in h.state_mut().benches.values_mut() {
                for page in tabs.browser_pages.open.values_mut() {
                    page.annotate.stop();
                }
            }
        },
        |h, _| click(h, "Stop annotating"),
    ];
    for end in ends {
        click(&mut h, "Annotate, grab or draw");
        assert!(annotate(&mut h, &path, id).picking());
        let place = h.state().benches[&path].browser_pages.open[&id].page.place;
        assert!(place.unwrap().bottom() < before.unwrap().bottom());
        tx.send(Told::Pick(20.0, 30.0, false)).unwrap();
        h.run_steps(2);
        assert!(annotate(&mut h, &path, id).waiting);
        let request = annotate(&mut h, &path, id).request;
        end(&mut h, &tx);
        h.run_steps(3);
        assert!(!annotate(&mut h, &path, id).on);
        // The answer to the click before that comes too late.
        tx.send(Told::Picked(request, Some(answer("Late")), None))
            .unwrap();
        h.run_steps(3);
        assert!(annotate(&mut h, &path, id).card.is_none());
        tx.send(Told::Finished("https://example.org/a".into()))
            .unwrap();
        h.run_steps(2);
    }
    // An answer that is not the script's leaves the picker on, and says so.
    click(&mut h, "Annotate, grab or draw");
    tx.send(Told::Pick(20.0, 30.0, false)).unwrap();
    h.run_steps(2);
    let request = annotate(&mut h, &path, id).request;
    tx.send(Told::Picked(request, Some("[1]".into()), None))
        .unwrap();
    h.run_steps(3);
    h.get_by_label("This element could not be read. Click another one.");
    assert!(annotate(&mut h, &path, id).picking());
    Ok(())
}

#[test]
fn a_picked_element_is_copied_only_when_asked() -> io::Result<()> {
    use egui::OutputCommand::{CopyImage, CopyText};
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (path, id, tx) = page(&mut h, "https://example.org/a");
    click(&mut h, "Annotate, grab or draw");
    pick(&mut h, &tx, &path, id, "Save");
    saved(&mut h, &path, id);
    assert!(h.output().platform_output.commands.is_empty());
    press(&mut h, "Copy contents");
    let commands = &h.output().platform_output.commands;
    assert!(
        matches!(&commands[..], [CopyText(text)] if text.starts_with("Page: https://example.org/a#part\nElement: button \"Save\"") && text.ends_with("Save it\n"))
    );
    press(&mut h, "Copy screenshot");
    for _ in 0..400 {
        if let [CopyImage(image)] = &h.output().platform_output.commands[..] {
            assert_eq!(image.size, [40, 20]);
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        h.step();
    }
    panic!("the screenshot was never copied");
}

#[test]
fn notes_outlive_a_tab_switch_and_a_closed_tab_and_go_stale_with_the_page() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (path, id, tx) = page(&mut h, "https://example.org/a");
    click(&mut h, "Annotate, grab or draw");
    note(&mut h, &tx, &path, id, "First");
    note(&mut h, &tx, &path, id, "Second");
    note(&mut h, &tx, &path, id, "Third");
    assert!(annotate(&mut h, &path, id).picking());
    click(&mut h, "Remove note 1");
    h.get_by_label("1. button \"Second\"");
    // An element that left the page takes its number along.
    let annotated = annotate(&mut h, &path, id);
    annotated.refresh();
    let turn = annotated.turn;
    let moved = |turn, json: &str| tx.send(Told::Tracked(turn, Some(json.into()))).unwrap();
    moved(turn + 1, "[null,null]");
    moved(turn, "[null]");
    moved(turn, "\"x\"");
    h.run_steps(2);
    let stale = |h: &mut Window| -> Vec<bool> {
        let notes = &annotate(h, &path, id).notes;
        notes.iter().map(|note| note.stale).collect()
    };
    assert_eq!(stale(&mut h), [false, false]);
    moved(turn, "[[1,2,3,4],null]");
    h.run_steps(2);
    assert_eq!(stale(&mut h), [false, true]);

    // A comment being written stays when the page goes on, too.
    pick(&mut h, &tx, &path, id, "Fourth");
    h.input_mut().events.push(Event::Text("unfinished".into()));
    h.run_steps(2);
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let front = tabs.front;
    tabs.reveal(Tab::Chat);
    h.run_steps(3);
    h.state_mut().benches.get_mut(&path).unwrap().focus(front);
    h.run_steps(3);
    assert_eq!(stale(&mut h), [false, true]);
    tx.send(Told::Started("https://example.org/b".into()))
        .unwrap();
    tx.send(Told::Finished("https://example.org/b".into()))
        .unwrap();
    h.run_steps(3);
    assert_eq!(stale(&mut h), [true, true]);
    let card = annotate(&mut h, &path, id).card.as_ref().unwrap();
    assert!(card.stale && card.comment == "unfinished");
    assert_eq!(card.element.address, "https://example.org/a#part");
    let asked = crate::unsent::tests::asked;
    let place = ["Notes on a web page: https://example.org/a#part"];
    assert_eq!(asked(&h), place);

    let pages = &mut h.state_mut().benches.get_mut(&path).unwrap().browser_pages;
    pages.close(id);
    assert_eq!(asked(&h), place, "a closed page keeps its notes");
    let pages = &mut h.state_mut().benches.get_mut(&path).unwrap().browser_pages;
    let comments: Vec<_> = pages.open(id).annotate.notes.iter().collect();
    let comments: Vec<_> = comments.iter().map(|n| n.comment.as_str()).collect();
    assert_eq!(comments, ["Second", "Third", "unfinished"]);
    Ok(())
}

#[test]
fn a_reopened_tab_types_into_one_note_at_a_time() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (path, id, tx) = page(&mut h, "https://example.org/a");
    click(&mut h, "Annotate, grab or draw");
    note(&mut h, &tx, &path, id, "Before");
    let pages = &mut h.state_mut().benches.get_mut(&path).unwrap().browser_pages;
    pages.close(id);
    let (tx, rx) = std::sync::mpsc::channel();
    let page = &mut pages.open(id).page;
    page.wanted = None;
    page.told = Some(rx);
    h.run_steps(3);
    let page = &mut h.state_mut().benches.get_mut(&path).unwrap().browser_pages;
    let page = &mut page.open(id).page;
    page.shown = page.place;
    click(&mut h, "Annotate, grab or draw");
    note(&mut h, &tx, &path, id, "After");
    let ids: Vec<_> = annotate(&mut h, &path, id)
        .notes
        .iter()
        .map(|n| n.id)
        .collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    click(&mut h, "Comment of note 2");
    h.input_mut().events.push(Event::Text("!".into()));
    h.run_steps(2);
    let notes = &annotate(&mut h, &path, id).notes;
    assert_eq!(notes[0].comment, "Before");
    assert!(notes[1].comment.contains('!'));
    Ok(())
}

#[test]
fn notes_on_a_preview_outlive_its_refresh_and_its_closed_tab() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let file = path.join("page.html");
    std::fs::write(&file, "<p>page</p>")?;
    let ctx = h.ctx.clone();
    h.state_mut().open_page(&file, &ctx);
    h.run_steps(3);
    let Some(&Tab::BrowserPage(id)) = h.state().front_tab() else {
        panic!("no preview")
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let browser = tabs.browser_pages.open(id);
    browser.viewport = Some((320.0, 568.0));
    browser.page.wanted = None;
    browser.page.told = Some(rx);
    browser.page.shown = browser.page.place;
    click(&mut h, "Annotate, grab or draw");
    note(&mut h, &tx, &path, id, "Wider");
    h.state_mut().open_page(&file, &ctx);
    h.run_steps(3);
    assert!(matches!(h.state().front_tab(), Some(Tab::BrowserPage(same)) if *same == id));
    let pages = &mut h.state_mut().benches.get_mut(&path).unwrap().browser_pages;
    let browser = pages.open(id);
    // The file is read anew, below the notes that were made on it.
    assert!(browser.page.wanted.is_some());
    assert_eq!(browser.viewport, Some((320.0, 568.0)));
    assert!(browser.annotate.notes[0].stale);
    pages.close(id);
    let browser = pages.open(id);
    assert!(browser.address().is_none() && browser.local_root.is_none());
    assert_eq!(browser.annotate.notes[0].comment, "Wider");
    Ok(())
}

#[test]
fn notes_wait_in_the_chat_s_composer_with_as_many_pictures_as_it_takes() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (path, id, tx) = page(&mut h, "https://example.org/a");
    click(&mut h, "Annotate, grab or draw");
    for n in 1..=11 {
        note(&mut h, &tx, &path, id, &format!("Note {n}"));
    }
    saved(&mut h, &path, id);
    // A terminal that is gone gets nothing, and the notes stay unsent.
    let ctx = h.ctx.clone();
    let gone = Target::Terminal(Uuid::new_v4());
    h.state_mut().send_page_notes(&ctx, &path, Some(id), gone);
    assert!(annotate(&mut h, &path, id).notes.iter().all(|n| !n.sent));

    h.state_mut()
        .send_page_notes(&ctx, &path, Some(id), Target::Chat);
    h.run_steps(3);
    assert!(matches!(h.state().front_tab(), Some(Tab::Chat)));
    let chat = &h.state().chat_panes[&path];
    let text = chat.composer();
    assert!(text.contains("10. button \"Note 10\""), "{text}");
    assert!(text.contains("Picture: attached image 10\n   Comment: Note 10"));
    assert!(
        text.contains("11. button \"Note 11\"\n   Selector: main > button\n   Comment: Note 11")
    );
    assert_eq!(chat.pictures_held(), (10, 10));
    // Nothing was sent: no conversation exists.
    assert!(!chat.submitting() && chat.conversation().is_none());

    // The next batch is what came or changed since.
    let annotate = annotate(&mut h, &path, id);
    assert!(annotate.notes.iter().all(|note| note.sent));
    annotate.notes[1].sent = false;
    let next: Vec<usize> = annotate.outgoing().map(|(number, _)| number).collect();
    assert_eq!(next, [2]);
    Ok(())
}

#[test]
fn markers_are_drawn_anew_when_a_number_changes_and_go_with_the_page() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (path, id, tx) = page(&mut h, "https://example.org/a");
    click(&mut h, "Annotate, grab or draw");
    // What the frame does for a page that is really there.
    let refresh = |h: &mut Window| annotate(h, &path, id).refresh();
    pick(&mut h, &tx, &path, id, "First");
    let first = annotate(&mut h, &path, id).request;
    assert_eq!(refresh(&mut h), Some(vec![first]));
    assert_eq!(refresh(&mut h), None);
    // The card's element is the same one as a note, but now has a number.
    h.input_mut().events.push(Event::Text("First".into()));
    h.run_steps(2);
    click(&mut h, "Add note");
    assert_eq!(refresh(&mut h), Some(vec![first]));
    note(&mut h, &tx, &path, id, "Second");
    note(&mut h, &tx, &path, id, "Third");
    let ids: Vec<u64> = annotate(&mut h, &path, id)
        .notes
        .iter()
        .map(|note| note.id)
        .collect();
    assert_eq!(refresh(&mut h), Some(ids.clone()));

    pick(&mut h, &tx, &path, id, "Not wanted");
    assert_eq!(refresh(&mut h).unwrap().len(), 4);
    click(&mut h, "Cancel");
    assert_eq!(refresh(&mut h), Some(ids.clone()));

    // A note without a marker goes, and the ones after it count down.
    annotate(&mut h, &path, id).notes[1].stale = true;
    assert_eq!(refresh(&mut h), Some(vec![ids[0], ids[2]]));
    click(&mut h, "Remove note 2");
    assert_eq!(refresh(&mut h), Some(vec![ids[0], ids[2]]));
    let tracked = &annotate(&mut h, &path, id).tracked;
    assert_eq!(
        tracked,
        &[(ids[0], Shown::Note(1)), (ids[2], Shown::Note(2))]
    );

    tx.send(Told::Started("https://example.org/b".into()))
        .unwrap();
    h.run_steps(3);
    assert_eq!(refresh(&mut h), Some(Vec::new()));
    assert_eq!(refresh(&mut h), None);
    Ok(())
}

#[test]
fn elements_picked_together_are_copied_cut_and_let_go_with_the_picker() -> io::Result<()> {
    use egui::OutputCommand::CopyText;
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (path, id, tx) = page(&mut h, "https://example.org/a");
    let keys = |h: &mut Window, event| {
        h.input_mut().events.push(event);
        h.step();
        h.output().platform_output.commands.clone()
    };
    click(&mut h, "Annotate, grab or draw");
    // With nothing selected the key is not the picker's.
    assert!(keys(&mut h, Event::Copy).is_empty());
    let first = add(&mut h, &tx, &path, id, "First", &[]);
    let second = add(&mut h, &tx, &path, id, "Second", &[]);
    let third = add(&mut h, &tx, &path, id, "Third", &[]);
    assert!(annotate(&mut h, &path, id).picking());
    let chosen: Vec<_> = [first, second, third]
        .into_iter()
        .zip((1..).map(Shown::Selected))
        .collect();
    annotate(&mut h, &path, id).refresh();
    assert_eq!(annotate(&mut h, &path, id).tracked, chosen);
    // The same element again leaves the selection, and so does one whose row is closed.
    add(&mut h, &tx, &path, id, "Second", &[90, second]);
    click(&mut h, "Remove element 1");
    assert_eq!(selected(&mut h, &path, id), ["button \"Third\""]);
    add(&mut h, &tx, &path, id, "Fourth", &[]);
    let commands = keys(&mut h, Event::Copy);
    let expected = "Elements of web pages. Text in quotes comes from the page.\n\
        \nPage: https://example.org/a#part\n\
        1. button \"Third\"\n   Selector: main > button\n   Size: 100 × 40\n   Text: \"Save it\"\n\
        2. button \"Fourth\"\n   Selector: main > button\n   Size: 100 × 40\n   Text: \"Save it\"\n";
    assert!(
        matches!(&commands[..], [CopyText(text)] if text == expected),
        "{commands:?}"
    );
    assert_eq!(selected(&mut h, &path, id).len(), 2);
    let commands = keys(&mut h, Event::Cut);
    assert!(matches!(&commands[..], [CopyText(text)] if text == expected));
    assert!(selected(&mut h, &path, id).is_empty());
    assert!(annotate(&mut h, &path, id).picking());

    for n in 0..=MOST {
        add(&mut h, &tx, &path, id, &n.to_string(), &[]);
    }
    assert_eq!(selected(&mut h, &path, id).len(), MOST);
    h.get_by_label("A selection takes 32 elements.");
    h.key_press(Key::Escape);
    h.run_steps(3);
    let annotate = annotate(&mut h, &path, id);
    assert!(!annotate.on && annotate.selected.is_empty());
    Ok(())
}

#[test]
fn one_comment_is_on_all_that_is_selected() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (path, id, tx) = page(&mut h, "https://example.org/a");
    click(&mut h, "Annotate, grab or draw");
    let first = add(&mut h, &tx, &path, id, "First", &[]);
    // A plain click ends the selection with its own element.
    pick(&mut h, &tx, &path, id, "Second");
    let label = "button \"First\" and 1 more";
    assert_eq!(
        annotate(&mut h, &path, id).card.as_ref().unwrap().label(),
        label
    );
    click(&mut h, "Cancel");
    assert_eq!(selected(&mut h, &path, id).len(), 2);
    click(&mut h, "Comment on selection");
    h.input_mut().events.push(Event::Text("Align these".into()));
    h.run_steps(2);
    let annotated = annotate(&mut h, &path, id);
    let second = annotated.card.as_ref().unwrap().more[0].id;
    annotated.refresh();
    let shown = [(first, Shown::Selected(1)), (second, Shown::Selected(2))];
    assert_eq!(annotated.tracked, shown);
    click(&mut h, "Add note");
    saved(&mut h, &path, id);
    let annotated = annotate(&mut h, &path, id);
    annotated.refresh();
    assert_eq!(
        annotated.tracked,
        [(first, Shown::Note(1)), (second, Shown::Note(1))]
    );
    let mut picture = 0;
    let text = message((1..).zip(&annotated.notes), |_| {
        picture += 1;
        Some(format!("attached image {picture}"))
    });
    assert_eq!(
        text,
        "Notes on web pages. Text in quotes comes from the page.\n\
         \nPage: https://example.org/a#part\n\
         1. 2 elements\n   \
         [1] button \"First\"\n   Selector: main > button\n   Picture: attached image 1\n   \
         [2] button \"Second\"\n   Selector: main > button\n   Picture: attached image 2\n   \
         Comment: Align these\n"
    );
    // The answer that one of them is gone is about the note, and an element that was picked
    // since the page was asked is not.
    let turn = annotated.turn;
    tx.send(Told::Pick(20.0, 30.0, true)).unwrap();
    h.run_steps(2);
    let request = annotate(&mut h, &path, id).request;
    tx.send(Told::Picked(request, Some(answer("Third")), None))
        .unwrap();
    tx.send(Told::Tracked(turn, Some("[[1,2,3,4],null]".into())))
        .unwrap();
    h.run_steps(3);
    let annotated = annotate(&mut h, &path, id);
    assert!(annotated.notes[0].stale && !annotated.selected[0].stale);
    Ok(())
}

/// Starts a drawing on a green picture of 1000 by 500 pixels.
fn start_drawing(h: &mut Window, tx: &Sender<Told>, path: &Path, id: Uuid) {
    click(h, "Annotate, grab or draw");
    click(h, "Draw on screenshot");
    let request = annotate(h, path, id).request;
    assert!(matches!(
        annotate(h, path, id).capture,
        Some(Capture::Asked(asked)) if asked == request
    ));
    let green = image::RgbaImage::from_pixel(1000, 500, image::Rgba([0, 200, 0, 255]));
    let mut tiff = io::Cursor::new(Vec::new());
    image::DynamicImage::from(green)
        .write_to(&mut tiff, image::ImageFormat::Tiff)
        .unwrap();
    // An answer to another question is not this one's.
    tx.send(Told::Captured(request + 7, Some(tiff.get_ref().clone())))
        .unwrap();
    h.run_steps(2);
    assert!(matches!(
        annotate(h, path, id).capture,
        Some(Capture::Asked(_))
    ));
    tx.send(Told::Captured(request, Some(tiff.into_inner())))
        .unwrap();
    for _ in 0..400 {
        h.run_steps(2);
        if annotate(h, path, id).drawing() {
            h.run_steps(2);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("the picture was never read");
}

/// Drags between two points of that picture, in fifths of its pixels.
fn drag(h: &mut Window, from: (f32, f32), to: (f32, f32)) {
    let board = h.get_by_label("Drawing").rect();
    let zoom = (board.width() / 200.0).min(board.height() / 100.0);
    let origin = board.center() - egui::vec2(100.0, 50.0) * zoom;
    let at = |(x, y): (f32, f32)| origin + egui::vec2(x, y) * zoom;
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let middle = ((from.0 + to.0) / 2.0, (from.1 + to.1) / 2.0);
    for event in [
        Event::PointerMoved(at(from)),
        button(at(from), true),
        Event::PointerMoved(at(middle)),
        Event::PointerMoved(at(to)),
        button(at(to), false),
    ] {
        h.input_mut().events.push(event);
        h.step();
    }
    h.run_steps(2);
}

#[test]
fn a_drawing_is_copied_with_its_marks_and_can_be_had_back_once_discarded() -> io::Result<()> {
    use crate::app_menu::{Action, choose_for_test};
    use crate::right_sidebar::{Activity, put_back::Moved, steps::Step};
    use egui::OutputCommand::CopyImage;
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (path, id, tx) = page(&mut h, "https://example.org/a");
    start_drawing(&mut h, &tx, &path, id);
    drag(&mut h, (20.0, 20.0), (80.0, 20.0));
    click(&mut h, "Rectangle");
    click(&mut h, "Blue");
    drag(&mut h, (120.0, 20.0), (180.0, 80.0));
    click(&mut h, "Text");
    click(&mut h, "White");
    click(&mut h, "48 px");
    drag(&mut h, (10.0, 40.0), (10.0, 40.0));
    h.input_mut().events.push(Event::Text("HH".into()));
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    // A file moved in the explorer before stays where it is: the drawing was clicked since.
    let app = h.state_mut();
    let moved = Step::Moved(Moved {
        now: "moved".into(),
        was: "notes".into(),
        folder: None,
        entry: None,
    });
    let folder = app.explorer.as_ref().unwrap().id;
    app.tree_history.add(&path, folder, moved);
    (app.tree_keys, app.right_sidebar_open) = (true, true);
    app.activity = Activity::Explorer;
    h.run_steps(3);
    assert!(h.state().tree_has_keys(&h.ctx));
    // The eraser takes what it goes over, and Undo brings it back.
    click(&mut h, "Eraser");
    drag(&mut h, (150.0, 5.0), (150.0, 30.0));
    let marks = |h: &mut Window| {
        let drawing = annotate(h, &path, id).drawing.as_ref();
        drawing.map(|drawing| drawing.marks())
    };
    assert_eq!(marks(&mut h), Some(2));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert_eq!(marks(&mut h), Some(3));
    // So does the application menu, one step at a time, but not past an open menu.
    egui::Popup::open_id(&h.ctx, egui::Id::new("some-menu"));
    assert_eq!(h.state().drawing_steps(&h.ctx), (false, false));
    egui::Popup::close_all(&h.ctx);
    assert_eq!(h.state().drawing_steps(&h.ctx), (true, true));
    for (action, left) in [(Action::Redo, 2), (Action::Undo, 3)] {
        choose_for_test(h.state_mut(), action);
        h.run_steps(2);
        assert_eq!(marks(&mut h), Some(left));
    }
    assert!(h.state().tree_can_undo());

    // The page going on, or another tab in front, leaves the drawing.
    tx.send(Told::Started("https://example.org/b".into()))
        .unwrap();
    h.run_steps(2);
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    let front = tabs.front;
    tabs.reveal(Tab::Chat);
    h.run_steps(3);
    h.state_mut().benches.get_mut(&path).unwrap().focus(front);
    h.run_steps(3);
    assert_eq!(marks(&mut h), Some(3));
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert_eq!(marks(&mut h), None);
    click(&mut h, "Undo");
    assert_eq!(marks(&mut h), Some(3));

    press(&mut h, "Copy drawing");
    for _ in 0..400 {
        if let [CopyImage(image)] = &h.output().platform_output.commands[..] {
            assert_eq!(image.size, [1000, 500]);
            let at = |x: usize, y: usize| image[(x * 5, y * 5)];
            let green = egui::Color32::from_rgb(0, 200, 0);
            assert_eq!(at(50, 20), egui::Color32::from_rgb(239, 68, 68));
            assert_eq!(at(120, 50), egui::Color32::from_rgb(59, 130, 246));
            assert_eq!([at(150, 50), at(50, 5)], [green; 2]);
            let words = (10..60).flat_map(|x| (40..70).map(move |y| (x, y)));
            let white = words.filter(|&(x, y)| at(x, y) == egui::Color32::WHITE);
            assert!(white.count() > 5);
            h.run_steps(3);
            assert_eq!(marks(&mut h), None);
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        h.step();
    }
    panic!("the drawing was never copied");
}

#[test]
fn a_page_that_goes_on_or_gives_no_picture_starts_no_drawing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let (path, id, tx) = page(&mut h, "https://example.org/a");
    for end in [
        Told::Provisional(None, false),
        Told::Captured(0, None),
        Told::Shortcut(Action::StopPicking),
    ] {
        click(&mut h, "Annotate, grab or draw");
        click(&mut h, "Draw on screenshot");
        let request = annotate(&mut h, &path, id).request;
        let end = match end {
            Told::Captured(..) => Told::Captured(request, None),
            end => end,
        };
        tx.send(end).unwrap();
        tx.send(Told::Captured(request, Some(tiff()))).unwrap();
        h.run_steps(3);
        let annotated = annotate(&mut h, &path, id);
        assert!(annotated.capture.is_none() && !annotated.drawing());
        tx.send(Told::Finished("https://example.org/a".into()))
            .unwrap();
        h.run_steps(2);
    }
    Ok(())
}
