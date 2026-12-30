use super::*;
use crate::browser::{
    Action, Told, Uuid,
    embedded_tests::{Window, page},
};
use egui::{Event, Key, Modifiers};
use egui_kittest::kittest::Queryable;
use std::{cell::RefCell, io, path::Path, rc::Rc};

type Heard = Rc<RefCell<Vec<Option<String>>>>;

fn asked(kind: Kind, heard: &Heard) -> Told {
    let heard = heard.clone();
    let origin = Url::parse("https://frame.example:8443/a?b").unwrap();
    Told::Dialog(Asked::new(
        kind,
        Some(&origin),
        "Words of the page",
        "first",
        move |answer| {
            heard.borrow_mut().push(answer.map(str::to_owned));
        },
    ))
}

fn loaded(h: &mut Window) -> (std::path::PathBuf, Uuid, std::sync::mpsc::Sender<Told>) {
    let page = page(h, "https://example.org/");
    page.2
        .send(Told::Started("https://example.org/".into()))
        .unwrap();
    page
}

fn key(h: &mut Window, key: Key) {
    for pressed in [true, false] {
        h.input_mut().events.push(Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        h.step();
    }
    h.run_steps(2);
}

fn click(h: &mut Window, label: &str) {
    let pos = h.get_by_label(label).rect().center();
    for event in [
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        },
        Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        },
    ] {
        h.input_mut().events.push(event);
        h.step();
    }
    h.run_steps(2);
}

fn dialogs<'a>(h: &'a mut Window, path: &Path, id: Uuid) -> &'a mut Dialogs {
    let tabs = h.state_mut().benches.get_mut(path).unwrap();
    &mut tabs.browser_pages.open(id).page.dialogs
}

#[test]
fn a_question_names_its_frame_and_takes_the_keyboard_only_after_a_moment() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let (path, id, told) = loaded(&mut h);
    let heard = Heard::default();
    told.send(asked(Kind::Confirm, &heard)).unwrap();
    h.step();
    h.step();
    h.get_by_label("https://frame.example:8443 says");
    h.get_by_label("Words of the page");
    // The page is a view above the window and steps aside for what lies over it.
    let place = h.state().benches[&path]
        .browser_pages
        .get(id)
        .unwrap()
        .page
        .place;
    assert!(crate::browser::covered(&h.ctx, place.unwrap()));
    // The key that made the page ask is still down.
    dialogs(&mut h, &path, id).open.as_mut().unwrap().since = Some(1000.0);
    key(&mut h, Key::Enter);
    key(&mut h, Key::Escape);
    assert!(heard.borrow().is_empty());
    dialogs(&mut h, &path, id).open.as_mut().unwrap().since = Some(0.0);
    h.run_steps(3);
    key(&mut h, Key::Enter);
    assert_eq!(*heard.borrow(), [Some("first".to_owned())]);
    assert!(h.query_by_label("Words of the page").is_none());

    told.send(asked(Kind::Prompt, &heard)).unwrap();
    h.run_steps(6);
    h.input_mut().events.push(Event::Text("새 답".into()));
    h.run_steps(2);
    key(&mut h, Key::Enter);
    assert_eq!(heard.borrow()[1].as_deref(), Some("새 답"));
    told.send(asked(Kind::Prompt, &heard)).unwrap();
    h.run_steps(6);
    key(&mut h, Key::Escape);
    assert_eq!(heard.borrow()[2..], [None]);
    Ok(())
}

#[test]
fn camera_is_denied_by_default_and_only_this_request_can_be_accepted() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let (path, id, told) = loaded(&mut h);
    let heard = Rc::new(RefCell::new(Vec::new()));
    let ask = || {
        let heard = heard.clone();
        let site = Url::parse("https://talk.example:8443/room?token=private").unwrap();
        Told::Dialog(Asked::media(&site, "camera", move |accepted| {
            heard.borrow_mut().push(accepted);
        }))
    };
    told.send(ask()).unwrap();
    h.run_steps(3);
    h.get_by_label("Allow access to the camera?");
    h.get_by_label("https://talk.example:8443 wants to use the camera. Only allow this if you asked to use it on this page.");
    h.get_by_label("Deny");
    dialogs(&mut h, &path, id).open.as_mut().unwrap().since = Some(-1000.);
    h.run_steps(3);
    key(&mut h, Key::Enter);
    assert_eq!(*heard.borrow(), [false]);
    told.send(ask()).unwrap();
    h.run_steps(6);
    click(&mut h, "Allow once");
    assert_eq!(*heard.borrow(), [false, true]);
    told.send(ask()).unwrap();
    h.run_steps(2);
    dialogs(&mut h, &path, id).leave();
    assert_eq!(*heard.borrow(), [false, true, false]);
    Ok(())
}

#[test]
fn a_page_that_keeps_asking_can_be_silenced_until_it_is_replaced() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let (_, _, told) = loaded(&mut h);
    let heard = Heard::default();
    let stop = "Don’t let this page open more dialogs";
    told.send(asked(Kind::Alert, &heard)).unwrap();
    h.run_steps(6);
    assert!(h.query_by_label(stop).is_none() && h.query_by_label("Cancel").is_none());
    click(&mut h, "OK");
    told.send(asked(Kind::Confirm, &heard)).unwrap();
    h.run_steps(6);
    click(&mut h, stop);
    click(&mut h, "Cancel");
    assert_eq!(heard.borrow().len(), 2);
    told.send(asked(Kind::Confirm, &heard)).unwrap();
    h.run_steps(3);
    assert_eq!(heard.borrow()[1..], [None, None]);
    told.send(Told::Started("https://example.org/next".into()))
        .unwrap();
    told.send(asked(Kind::Alert, &heard)).unwrap();
    h.run_steps(3);
    h.get_by_label("Words of the page");
    Ok(())
}

#[test]
fn every_way_out_of_a_page_answers_it_once() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let heard = Heard::default();
    // Another page in place of it, a dead page process, the user going back, a closed tab.
    for way in 0..4 {
        let (path, id, told) = loaded(&mut h);
        told.send(asked(Kind::Confirm, &heard)).unwrap();
        // A second frame's question does not wait behind the first.
        told.send(asked(Kind::Confirm, &heard)).unwrap();
        h.run_steps(3);
        assert_eq!(heard.borrow().len(), 1);
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        match way {
            0 => told
                .send(Told::Started("https://example.org/b".into()))
                .unwrap(),
            1 => told.send(Told::Crashed).unwrap(),
            2 => tabs
                .browser_pages
                .open(id)
                .navigate(Url::parse("https://b.example/").unwrap()),
            _ => tabs.browser_pages.close(id),
        }
        if way < 3 {
            h.run_steps(3);
        }
        assert_eq!(
            heard.borrow_mut().drain(..).collect::<Vec<_>>(),
            [None, None],
            "{way}"
        );
        if way == 2 {
            // The page the user is leaving asks again before it goes.
            told.send(asked(Kind::Confirm, &heard)).unwrap();
            h.run_steps(2);
            assert_eq!(heard.borrow_mut().drain(..).collect::<Vec<_>>(), [None]);
        }
    }
    Ok(())
}

#[test]
fn a_page_out_of_view_waits_and_its_tab_says_so() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let (path, id, told) = loaded(&mut h);
    let heard = Heard::default();
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.reveal(crate::Tab::Chat);
    h.run_steps(2);
    told.send(asked(Kind::Alert, &heard)).unwrap();
    // `embed` does this for a page that is not drawn, which needs a real window.
    let ctx = h.ctx.clone();
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.browser_pages.open(id).receive(&ctx, None);
    h.run_steps(4);
    assert!(h.query_by_label("Words of the page").is_none());
    assert!(heard.borrow().is_empty());
    h.get_by_label("example.org").hover();
    h.run_steps(8);
    h.get_by_label("Page is waiting for a response");
    let tabs = h.state_mut().benches.get_mut(&path).unwrap();
    tabs.reveal(crate::Tab::BrowserPage(id));
    h.run_steps(3);
    h.get_by_label("Words of the page");
    Ok(())
}

#[test]
fn a_long_message_leaves_a_sheet_its_buttons() {
    use super::native::brief;
    assert_eq!(
        brief("Leave this page?\r\nReally?\n"),
        "Leave this page?\nReally?"
    );
    assert_eq!(brief(&"한".repeat(1000)), "한".repeat(1000));
    assert_eq!(brief(&"한".repeat(1001)), format!("{}…", "한".repeat(1000)));
    let tall = brief(&"line\n".repeat(5000));
    assert_eq!(tall.lines().count(), 20);
    assert!(tall.ends_with("line…"));
}

#[test]
fn a_link_leaves_for_another_app_only_after_the_user_read_where_to() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let (_, _, told) = loaded(&mut h);
    let site = Url::parse("https://frame.example:8443/a?b").unwrap();
    let link = Url::parse("mailto:a@b.example?subject=Hi").unwrap();
    let opened = Rc::new(std::cell::Cell::new(0));
    let ask = |app| {
        let opened = opened.clone();
        let open = move || opened.set(opened.get() + 1);
        told.send(Told::Dialog(Asked::app(Some(&site), &link, app, open)))
            .unwrap();
    };
    ask(Some("Mail"));
    h.run_steps(6);
    h.get_by_label("Open Mail?");
    h.get_by_label(
        "https://frame.example:8443 wants to open another application.\n\nmailto:a@b.example?subject=Hi",
    );
    click(&mut h, "Cancel");
    assert_eq!(opened.get(), 0);
    ask(Some("Mail"));
    h.run_steps(6);
    click(&mut h, "Open Mail");
    assert_eq!(opened.get(), 1);
    // Without an app for it, the page's link says so and has nothing to agree to.
    ask(None);
    h.run_steps(6);
    h.get_by_label("No app for this link");
    h.get_by_label_contains("No app on this Mac opens mailto links.");
    assert!(h.query_by_label("Cancel").is_none());
    click(&mut h, "OK");
    assert_eq!(opened.get(), 1);
    Ok(())
}

#[test]
fn a_form_is_sent_again_only_once_the_user_agreed_to_the_site() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let (path, id, told) = loaded(&mut h);
    h.run_steps(2);
    let ctx = h.ctx.clone();
    let site = Url::parse("https://shop.example:8443/pay?card=1").unwrap();
    let sent = Rc::new(RefCell::new(Vec::new()));
    let resend = || {
        let sent = sent.clone();
        let answer = move |yes| sent.borrow_mut().push(yes);
        told.send(Told::Dialog(Asked::resend(&site, answer)))
            .unwrap();
    };
    // Reload does the same, but without a web view, as here, it opens the address anew.
    let go = |h: &mut Window| {
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        tabs.browser_pages.open(id).apply(&ctx, Action::Back);
    };
    let title = "Send the form again?";
    // The user asked for it, so a page that was silenced or is being left does not matter.
    dialogs(&mut h, &path, id).quiet = true;
    go(&mut h);
    resend();
    h.run_steps(6);
    h.get_by_label(title);
    h.get_by_label_contains("send a form to https://shop.example:8443 again.");
    assert!(sent.borrow().is_empty());
    click(&mut h, "Cancel");
    assert_eq!(*sent.borrow(), [false]);
    // The page stays, as silent as it was. One that was not silenced is heard at once.
    assert!(std::mem::take(&mut dialogs(&mut h, &path, id).quiet));
    let heard = Heard::default();
    told.send(asked(Kind::Confirm, &heard)).unwrap();
    h.run_steps(6);
    h.get_by_label("Words of the page");
    click(&mut h, "Cancel");
    go(&mut h);
    resend();
    h.run_steps(6);
    click(&mut h, "Send Again");
    assert_eq!(*sent.borrow(), [false, true]);
    // Now the page goes, and says no more.
    told.send(asked(Kind::Confirm, &heard)).unwrap();
    h.run_steps(2);
    assert_eq!(*heard.borrow(), [None, None]);
    // A silenced page cannot go on asking by itself, and going elsewhere sends nothing.
    let dialogs = dialogs(&mut h, &path, id);
    (dialogs.quiet, dialogs.left) = (true, None);
    resend();
    h.run_steps(3);
    assert!(h.query_by_label(title).is_none());
    go(&mut h);
    resend();
    h.run_steps(3);
    h.get_by_label(title);
    go(&mut h);
    assert_eq!(*sent.borrow(), [false, true, false, false]);
    Ok(())
}
