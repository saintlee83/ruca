use super::*;
use crate::{
    split::Split,
    state::{SavedTab, SavedTabs},
    terminal_owners::tests::Running,
    terminal_session::READS,
};
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    fs, thread,
    time::{Duration, Instant},
};

/// A window with the reader of its terminals, as the user has it.
fn app(root: &Path) -> io::Result<(Desktop, PathBuf)> {
    let project = root.join("project");
    fs::create_dir(&project)?;
    let store = ruca_workspace::Store::new(root.join("state"));
    store.add(&project)?;
    let mut app = Desktop::new(store)?;
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    app.reader = Some(Default::default());
    let path = app.workspace.clone().unwrap();
    Ok((app, path))
}

/// Opens the workspace as one that was left with these tabs.
fn visit(app: &mut Desktop, path: &Path, saved: SavedTabs) -> io::Result<()> {
    app.benches.remove(path);
    let key = path.to_str().unwrap().to_owned();
    app.saved.workspaces.insert(key, saved);
    app.restore_sessions(path)
}

fn window(app: Desktop) -> Harness<'static, Desktop> {
    let mut h = Harness::builder()
        .with_size(egui::vec2(1200.0, 800.0))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    h.run_steps(1);
    h
}

fn until(h: &mut Harness<'static, Desktop>, done: impl Fn(&Desktop) -> bool) {
    let limit = Instant::now() + Duration::from_secs(60);
    while !done(h.state()) {
        assert!(Instant::now() < limit);
        thread::sleep(Duration::from_millis(5));
        h.step();
    }
}

fn leaf(id: Uuid) -> SavedTab {
    SavedTab::Terminal(Split::Leaf(id))
}

fn ids(app: &Desktop, path: &Path) -> Vec<Uuid> {
    let splits = app.benches[path].terminals();
    splits
        .flat_map(|s| s.leaves())
        .map(|pane| pane.id())
        .collect()
}

#[test]
fn forty_terminals_stand_in_the_strip_before_one_was_read() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, path) = app(temp.path())?;
    let running: Vec<_> = (0..41)
        .map(|_| Running::start(&app, &path))
        .collect::<io::Result<_>>()?;
    let id = |i: usize| running[i].id;
    // Back to front, with a split and other tabs between them. The last one was started elsewhere.
    let (split, _) = Split::Leaf(id(39)).insert(&|_| true, false, id(38));
    let mut tabs = vec![SavedTab::Terminal(split), SavedTab::File("gone.txt".into())];
    tabs.extend((0..38).rev().map(|i| leaf(id(i))));
    tabs.push(SavedTab::Chat);
    let saved = SavedTabs {
        tabs,
        front: 7,
        terminal_chats: vec![id(3)],
        ..Default::default()
    };
    READS.set(0);
    visit(&mut app, &path, saved.clone())?;
    let all: Vec<_> = (0..40).rev().map(id).collect();
    assert_eq!(ids(&app, &path), all);
    assert_eq!(app.benches[&path].front, 7);
    // Quitting now loses nothing of the strip.
    let strip = |app: &Desktop| {
        let strip = app.snapshot(&Default::default());
        let strip = &strip.workspaces[path.to_str().unwrap()];
        (
            strip.tabs.clone(),
            strip.front,
            strip.terminal_chats.clone(),
        )
    };
    let left = (saved.tabs, saved.front, saved.terminal_chats);
    assert!(strip(&app) == left);
    let mut h = window(app);
    assert!(h.state().error.is_none(), "{:?}", h.state().error);
    until(&mut h, |app| app.fillings.is_empty());
    assert_eq!(READS.get(), 0, "The frames read no session.");
    let app = h.state();
    assert_eq!(ids(app, &path), [all, vec![id(40)]].concat());
    assert_eq!(app.benches[&path].front, 7);
    for pane in app.benches[&path].terminals().flat_map(|s| s.leaves()) {
        assert!(!pane.is_opening() && !pane.ended);
    }
    let (tabs, front, _) = strip(app);
    assert!(tabs.starts_with(&left.0) && front == 7);
    Ok(())
}

#[test]
fn a_click_and_a_key_go_to_the_terminal_that_was_not_there_yet() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, path) = app(temp.path())?;
    let (first, second) = (Running::start(&app, &path)?, Running::start(&app, &path)?);
    let place = |id| Terminal::opening(id, &path, false);
    let mut places = [place(first.id), place(second.id)];
    let seats = places.each_mut().map(|place| place.seat().unwrap());
    let tabs = places.map(|place| Tab::Terminal(Split::Leaf(place)));
    app.benches.insert(path.clone(), Tabs::new(tabs.into(), 0));
    let sessions = app.sessions.clone();
    let mut h = window(app);
    let area = h.get_by_label("Terminal").rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(area));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: area,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.step();
    }
    h.run_steps(2);
    let opening = |app: &Desktop| {
        let panes = app.benches[&path].terminals().flat_map(|s| s.leaves());
        panes.map(Terminal::is_opening).collect::<Vec<_>>()
    };
    assert_eq!(opening(h.state()), [true, true]);
    // The other one is read first, and the one in front only while the key waits for it.
    let late = thread::spawn(move || {
        for seat in seats.into_iter().rev() {
            thread::sleep(Duration::from_millis(100));
            let terminal = Terminal::attach(sessions.open(seat.id).unwrap()).unwrap();
            let _ = seat.found.send(Found::Here(Box::new(terminal)));
        }
    });
    h.input_mut().events.push(egui::Event::Text("ls".into()));
    h.key_press(egui::Key::Enter);
    h.step();
    late.join().unwrap();
    h.run_steps(4);
    assert_eq!(opening(h.state()), [false, true]);
    let input = |db: &rusqlite::Connection| -> Vec<u8> {
        let mut rows = db.prepare("SELECT data FROM input ORDER BY id").unwrap();
        let rows = rows.query_map([], |row| row.get::<_, Vec<u8>>(0)).unwrap();
        rows.flat_map(Result::unwrap).collect()
    };
    assert_eq!(input(&first.db), b"ls\r");
    assert_eq!(input(&second.db), b"");
    Ok(())
}

#[test]
fn a_tab_closed_while_it_is_read_stops_its_own_sessions() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, path) = app(temp.path())?;
    let running: Vec<_> = (0..3)
        .map(|_| Running::start(&app, &path))
        .collect::<io::Result<_>>()?;
    // The first pane of the split is gone, and the tab's key with it.
    let gone = Uuid::from_u128(7);
    let (split, _) = Split::Leaf(gone).insert(&|_| true, false, running[1].id);
    let tabs = vec![
        leaf(Uuid::from_u128(8)),
        leaf(running[0].id),
        SavedTab::Terminal(split),
        leaf(running[2].id),
    ];
    let saved = SavedTabs {
        tabs,
        ..Default::default()
    };
    visit(&mut app, &path, saved)?;
    let skipped = &mut app.settings.skipped_confirmations;
    skipped.push(super::super::CLOSE_BUSY_KEY.into());
    app.close_or_ask(&path, 2);
    let mut h = window(app);
    h.run_steps(3);
    until(&mut h, |app| {
        app.fillings.is_empty() && app.closing.is_none()
    });
    assert_eq!(ids(h.state(), &path), [running[0].id, running[2].id]);
    assert!(running[1].stopped());
    assert!(!running[0].stopped() && !running[2].stopped());
    Ok(())
}

// Windows moves no folder in which a file is open.
#[cfg(unix)]
#[test]
fn a_strip_that_could_not_be_read_stays_and_the_next_visit_reads_it() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, path) = app(temp.path())?;
    let running = Running::start(&app, &path)?;
    let folder = app.store.profile_dir().join("sessions");
    let away = folder.with_file_name("away");
    fs::rename(&folder, &away)?;
    fs::write(&folder, "no folder")?;
    let saved = SavedTabs {
        tabs: vec![leaf(running.id)],
        ..Default::default()
    };
    visit(&mut app, &path, saved)?;
    assert!(app.fill_now(&path).is_err());
    assert_eq!(ids(&app, &path), [running.id]);
    // Nothing is sent to a session that nobody has opened.
    let split = app.benches.get_mut(&path).unwrap().terminals_mut().next();
    assert!(split.unwrap().focused_mut().stop().is_err());
    fs::remove_file(&folder)?;
    fs::rename(&away, &folder)?;
    app.restore_sessions(&path)?;
    app.fill_now(&path)?;
    let split = app.benches[&path].terminals().next().unwrap();
    assert!(!split.focused().is_opening());
    Ok(())
}

#[test]
fn a_new_workspace_gets_its_first_shell_once_it_is_known_to_have_none() -> io::Result<()> {
    for elsewhere in [false, true] {
        let temp = tempfile::tempdir()?;
        let (mut app, path) = app(temp.path())?;
        let running = elsewhere.then(|| Running::start(&app, &path)).transpose()?;
        app.benches.remove(&path);
        app.saved.workspaces.clear();
        app.restore_sessions(&path)?;
        assert!(app.opening_terminal(&path) && !app.benches[&path].initial_shell);
        app.fill_now(&path)?;
        assert_eq!(app.benches[&path].initial_shell, !elsewhere);
        let found: Vec<_> = running.iter().map(|r| r.id).collect();
        assert_eq!(ids(&app, &path), found);
    }
    Ok(())
}

#[test]
fn a_sleeping_workspace_wakes_once_its_strip_was_read() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, path) = app(temp.path())?;
    // The failed launch supplies an inert record. No real shell runs.
    assert!(app.sessions.start(&path, &[], &path).is_err());
    let shell = app.sessions.list()?.remove(0).id;
    let ctx = egui::Context::default();
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("next-test-shell"), shell));
    let saved = SavedTabs {
        tabs: vec![SavedTab::Browser],
        asleep: true,
        ..Default::default()
    };
    visit(&mut app, &path, saved)?;
    app.wake_workspace(&ctx);
    app.wake_workspace(&ctx);
    assert!(app.session_starts.is_empty(), "It may have a terminal.");
    let limit = Instant::now() + Duration::from_secs(30);
    while !app.fillings.is_empty() {
        assert!(Instant::now() < limit);
        thread::yield_now();
        app.fill_strips(&ctx);
    }
    assert_eq!(app.session_starts.len(), 1);
    Ok(())
}

#[test]
fn the_tab_of_a_missing_file_stays_and_opens_it_once_it_is_back() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, path) = app(temp.path())?;
    fs::write(path.join("here.txt"), "here")?;
    fs::write(path.join("later.txt"), "later")?;
    let tabs = ["gone.txt", "here.txt", "later.txt"].map(|name| SavedTab::File(name.into()));
    let saved = SavedTabs {
        tabs: tabs.to_vec(),
        front: 1,
        ..Default::default()
    };
    let strip = |app: &Desktop| {
        let saved = app.snapshot(&Default::default());
        saved.workspaces[path.to_str().unwrap()].tabs.clone()
    };
    visit(&mut app, &path, saved)?;
    assert!(app.explorer.as_ref().unwrap().documents.is_empty());
    let mut h = window(app);
    // The one in front does not wait for the others.
    let open = |app: &Desktop, name: &str| {
        let explorer = app.explorer.as_ref().unwrap();
        explorer.documents.iter().any(|d| d.path == Path::new(name))
    };
    assert!(open(h.state(), "here.txt"));
    until(&mut h, |app| open(app, "later.txt"));
    let gone = Path::new("gone.txt");
    until(&mut h, |app| {
        app.explorer.as_ref().unwrap().why_not_open(gone).is_some()
    });
    assert!(strip(h.state()) == tabs);
    h.get_by_label("gone.txt").click();
    h.run_steps(3);
    assert!(
        h.query_by_label_contains("This file could not be opened")
            .is_some()
    );
    fs::write(path.join("gone.txt"), "back")?;
    h.state_mut().explorer.as_mut().unwrap().refresh();
    until(&mut h, |app| open(app, "gone.txt"));
    h.run_steps(2);
    let explorer = h.state().explorer.as_ref().unwrap();
    assert_eq!(explorer.documents[explorer.active].text, "back");
    assert!(strip(h.state()) == tabs);

    // Closing it is up to the user.
    fs::remove_file(path.join("gone.txt"))?;
    let mut app = Desktop::new(ruca_workspace::Store::new(temp.path().join("state")))?;
    let saved = SavedTabs {
        tabs: tabs.to_vec(),
        ..Default::default()
    };
    visit(&mut app, &path, saved)?;
    app.close_or_ask(&path, 0);
    assert!(strip(&app) == tabs[1..]);
    Ok(())
}
