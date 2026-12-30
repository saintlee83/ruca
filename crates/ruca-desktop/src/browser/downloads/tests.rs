use super::*;
use crate::{Tab, tests::window};
use egui_kittest::{Harness, kittest::Queryable};

const URL: &str = "https://files.example/report";

type Heard = Rc<RefCell<Vec<Event>>>;

fn heard() -> (Heard, impl Fn(Event) -> bool + 'static) {
    let events = Heard::default();
    let log = events.clone();
    (events, move |event| {
        log.borrow_mut().push(event);
        true
    })
}

fn refusal(events: &Heard) -> String {
    match events.borrow().last() {
        Some(Event::Refused { why, .. }) => why.clone(),
        _ => panic!("expected a refusal"),
    }
}

#[test]
fn a_name_from_a_page_is_one_plain_visible_file_name() {
    for (asked, name) in [
        ("report.pdf", "report.pdf"),
        ("보고서 최종.pdf", "보고서 최종.pdf"),
        ("../../.ssh/authorized_keys", "authorized_keys"),
        ("..\\..\\start.bat", "start.bat"),
        ("C:evil.txt", "C_evil.txt"),
        (".bashrc", "bashrc"),
        (". . .hidden. ", "hidden"),
        ("a\0b\n\u{1b}c.txt", "abc.txt"),
        ("invoice\u{202e}fdp.exe", "invoicefdp.exe"),
        ("..", "download"),
        ("", "download"),
        ("a/", "download"),
        ("con", "_con"),
        ("NUL.tar.gz", "_NUL.tar.gz"),
        ("com1 .log", "_com1 .log"),
        ("LPT².txt", "_LPT².txt"),
        ("console.log", "console.log"),
        ("com10.txt", "com10.txt"),
    ] {
        assert_eq!(clean_name(asked), name, "{asked:?}");
    }
    let long = clean_name(&format!("{}.pdf", "한".repeat(300)));
    assert!(long.len() <= NAME && long.ends_with("한.pdf"), "{long}");
    assert!(clean_name(&format!("a.{}", "b".repeat(300))).len() <= NAME);
}

#[test]
fn a_download_gets_a_free_name_in_the_folder_and_never_replaces_a_file() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let folder = root.path().join("Downloads");
    let (events, tell) = heard();
    let (mut start, end) = handlers(false, Some(folder.clone()), tell);
    // Whatever path the engine offers, only its last name counts.
    let mut begin = |url: &str, offered: &str| {
        let mut path = root.path().join("elsewhere").join(offered);
        start(url.to_owned(), &mut path).then_some(path)
    };
    // The folder is made, and a running download holds its name before its file exists.
    assert_eq!(
        begin("https://a.example/1", "a.txt"),
        Some(folder.join("a.txt"))
    );
    assert_eq!(
        begin("https://a.example/2", "a.txt"),
        Some(folder.join("a (1).txt"))
    );
    fs::write(folder.join("b.tar.gz"), "mine")?;
    assert_eq!(
        begin("https://a.example/3", "b.tar.gz"),
        Some(folder.join("b.tar (1).gz"))
    );
    #[cfg(unix)]
    {
        // A link that leads nowhere is still someone's.
        std::os::unix::fs::symlink(root.path().join("gone"), folder.join("c"))?;
        assert_eq!(
            begin("https://a.example/4", "../c"),
            Some(folder.join("c (1)"))
        );
    }
    assert_eq!(fs::read_to_string(folder.join("b.tar.gz"))?, "mine");
    assert!(!root.path().join("elsewhere").exists());

    end("https://a.example/2".into(), None, true);
    assert!(matches!(
        events.borrow().last(),
        Some(Event::Ended { id: 1, saved: true })
    ));
    Ok(())
}

#[test]
fn an_address_runs_once_and_its_refusal_does_not_end_the_running_download() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (events, tell) = heard();
    let (mut start, end) = handlers(false, Some(root.path().to_owned()), tell);
    let mut path = PathBuf::from("/x/report.pdf");
    assert!(start(URL.into(), &mut path));
    assert!(!start(URL.into(), &mut path));
    assert_eq!(refusal(&events), "This file is already downloading.");
    // The engine reports the refused one as failed, by the same address.
    let told = events.borrow().len();
    end(URL.into(), None, false);
    assert_eq!(events.borrow().len(), told);
    end(URL.into(), None, true);
    assert!(matches!(
        events.borrow().last(),
        Some(Event::Ended { id: 0, saved: true })
    ));
    assert!(start(URL.into(), &mut path));
    Ok(())
}

#[test]
fn a_page_cannot_start_downloads_without_end_or_out_of_sight() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let folder = Some(root.path().to_owned());
    let (events, tell) = heard();
    let (mut start, end) = handlers(false, folder.clone(), tell);
    let mut begin = |n: usize| start(format!("{URL}/{n}"), &mut PathBuf::from("/x/a.bin"));
    for n in 0..AT_ONCE {
        assert!(begin(n));
    }
    assert!(!begin(AT_ONCE));
    assert!(refusal(&events).starts_with("Too many files are downloading."));
    for n in 0..PER_PAGE {
        end(format!("{URL}/{n}"), None, true);
        if n + AT_ONCE < PER_PAGE {
            assert!(begin(n + AT_ONCE), "{n}");
        }
    }
    assert!(!begin(PER_PAGE));
    assert!(refusal(&events).starts_with("This page has saved 100 files."));

    // Nobody is there to show it, or there is nowhere to put it.
    let (mut start, _) = handlers(false, folder.clone(), |_| false);
    assert!(!start(URL.into(), &mut PathBuf::from("/x/unseen.bin")));
    assert!(!root.path().join("unseen.bin").exists());
    let (events, tell) = heard();
    let (mut start, _) = handlers(false, None, tell);
    assert!(!start(URL.into(), &mut PathBuf::from("/x/a.bin")));
    assert_eq!(
        refusal(&events),
        "Ruca could not find your Downloads folder."
    );
    Ok(())
}

#[test]
fn a_local_preview_still_saves_nothing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (events, tell) = heard();
    let (mut start, end) = handlers(true, Some(root.path().to_owned()), tell);
    let mut path = PathBuf::from("/x/page.html");
    assert!(!start("ruca-file://workspace/page.html".into(), &mut path));
    end("ruca-file://workspace/page.html".into(), None, false);
    assert!(events.borrow().is_empty());
    assert_eq!(fs::read_dir(root.path())?.count(), 0);
    Ok(())
}

#[test]
fn a_tab_lists_its_downloads_until_they_are_dismissed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    let app = h.state_mut();
    app.benches
        .get_mut(&workspace)
        .unwrap()
        .reveal(Tab::Browser);
    let page = app.browser.downloads.source();
    let started = |id: usize, name: &str| Event::Started {
        id,
        origin: "https://files.example".into(),
        path: root.path().join(name),
    };
    // As a page in a window of its own reports it.
    let line = serde_json::to_vec(&started(0, "one.pdf"))?;
    page.send(serde_json::from_slice(&line)?).unwrap();
    page.send(started(1, "two.pdf")).unwrap();
    h.run_steps(3);
    let shown = |h: &Harness<'_, _>, text: &str| h.query_all_by_label(text).count();
    assert_eq!(shown(&h, "Downloading from https://files.example"), 2);
    // There is no progress, and nothing that could stop it.
    assert_eq!(shown(&h, "Dismiss") + shown(&h, "Open"), 0);

    page.send(Event::Ended { id: 0, saved: true }).unwrap();
    page.send(Event::Ended {
        id: 1,
        saved: false,
    })
    .unwrap();
    h.run_steps(3);
    h.get_by_label("Downloaded");
    h.get_by_label_contains("Download failed.");
    assert_eq!(shown(&h, "Dismiss"), 2);
    // The file is gone, so nothing is opened. Only the saved one offers to.
    h.get_by_label("Show").click();
    h.run_steps(3);
    h.get_by_label_contains("Could not find the downloaded file.");
    h.get_by_label("Open");

    // The newest is first.
    let first = h
        .get_all_by_label("Dismiss")
        .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()));
    first.unwrap().click();
    h.run_steps(3);
    assert_eq!(shown(&h, "two.pdf"), 0);
    h.get_by_label("one.pdf");

    page.send(started(2, "three.pdf")).unwrap();
    drop(page);
    h.run_steps(3);
    h.get_by_label_contains("The page closed during this download.");
    Ok(())
}

#[test]
fn the_list_is_bounded_and_repeated_refusals_take_one_row() {
    let mut list = List::default();
    let page = list.source();
    let start = |id| Event::Started {
        id,
        origin: String::new(),
        path: format!("{id}").into(),
    };
    page.send(start(0)).unwrap();
    for id in 1..50 {
        page.send(start(id)).unwrap();
        page.send(Event::Ended { id, saved: true }).unwrap();
        page.send(Event::Refused {
            name: format!("{id}"),
            why: "Too many".into(),
        })
        .unwrap();
    }
    page.send(Event::Refused {
        name: "other".into(),
        why: "No folder".into(),
    })
    .unwrap();
    let seen = std::cell::Cell::new(0);
    list.poll(|event| seen.set(seen.get() + usize::from(matches!(event, Event::Started { .. }))));
    assert_eq!(seen.get(), 50);
    assert_eq!(list.rows.len(), KEPT + 1);
    // One still running is never dropped.
    assert!(list.rows.last().unwrap().running());
    let refused = |row: &&Row| matches!(row.state, State::Failed(_));
    let refused: Vec<_> = list.rows.iter().filter(refused).collect();
    assert_eq!(refused.len(), 2);
    assert_ne!(refused[0].key, refused[1].key);
}

#[test]
fn a_window_of_its_own_saves_nothing_once_its_tab_is_closed() -> io::Result<()> {
    let (window, app) = io::pipe()?;
    let (answers, answer) = io::pipe()?;
    let mut list = List::default();
    let saves = list.source();
    let relay =
        std::thread::spawn(|| relay(io::BufReader::new(window), answer, saves, |_| (), |_| ()));
    let started = |id| Event::Started {
        id,
        origin: "https://example.com".into(),
        path: "report.pdf".into(),
    };
    assert!(ask(&started(0), &app, &answers));
    list.poll(|_| ());
    assert_eq!(list.rows.len(), 1);
    // The window stays open, and nobody reads its reports until the next one.
    drop(list);
    assert!(!ask(&started(1), &app, &answers));
    relay.join().unwrap();
    Ok(())
}
