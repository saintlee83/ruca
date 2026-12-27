use super::super::Activity;
use super::*;
use crate::{Desktop, Store, configure_style};
use eframe::egui::{self, Event, HoveredFile, Modifiers, PointerButton, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use std::{fs, io, time::Instant};

type Window = Harness<'static, Desktop>;

/// `docs` and `long`, a folder of 200 files, before the file `notes`, in 60 frames a second.
fn window(root: &Path) -> io::Result<(Window, PathBuf)> {
    let dir = root.join("project");
    fs::create_dir_all(dir.join("docs/deep"))?;
    fs::write(dir.join("docs/guide.md"), "guide")?;
    fs::create_dir(dir.join("long"))?;
    for n in 0..200 {
        fs::write(dir.join(format!("long/{n:03}")), "")?;
    }
    fs::write(dir.join("notes"), "first")?;
    let store = Store::new(root.join("profile"));
    store.add(&dir)?;
    let mut app = Desktop::new(store)?;
    app.right_sidebar_open = true;
    app.activity = Activity::Explorer;
    app.settings.status_bar = false;
    let mut h = Harness::builder()
        .with_size(vec2(1280., 800.))
        .with_step_dt(1. / 60.)
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    h.run_steps(3);
    crate::tests::tree_read(&mut h);
    Ok((h, dir))
}

fn row(h: &Window, name: &str) -> Option<Rect> {
    let mut rows = h.query_all_by_label(name).map(|node| node.rect());
    rows.rfind(|rect| rect.left() > 900.)
}

fn open(h: &Window, name: &str) -> bool {
    let rows = h.state().explorer.as_ref().unwrap().rows();
    rows.iter()
        .any(|row| row.path == Path::new(name) && row.expanded)
}

fn point(h: &mut Window, pos: Pos2, pressed: Option<bool>) {
    h.input_mut().events.push(Event::PointerMoved(pos));
    if let Some(pressed) = pressed {
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    h.step();
    h.run_steps(2);
}

/// Takes `name` up and holds it at `to`.
fn drag(h: &mut Window, name: &str, to: Pos2) {
    let at = row(h, name).unwrap().center();
    point(h, at, Some(true));
    point(h, at + vec2(12., 0.), None);
    point(h, to, None);
}

/// Holds a file from another program at `to`.
fn hold(h: &mut Window, file: &Path, to: Pos2) {
    h.input_mut().hovered_files = vec![HoveredFile {
        path: Some(file.to_owned()),
        ..Default::default()
    }];
    point(h, to, None);
}

fn let_go(h: &mut Window, file: &Path) {
    h.input_mut().hovered_files.clear();
    h.input_mut().dropped_files.push(egui::DroppedFile {
        path: Some(file.to_owned()),
        ..Default::default()
    });
    h.step();
    let until = Instant::now() + Duration::from_secs(90);
    while h.state().file_copy.pasting() {
        assert!(Instant::now() < until, "the copy never ended");
        std::thread::sleep(Duration::from_millis(5));
        h.step();
    }
    crate::tests::tree_read(h);
}

/// What the window marks as the place of the drop.
fn marked(h: &Window) -> Vec<Rect> {
    let ring = crate::theme::palette(&h.ctx).ring;
    let shapes = h.output().shapes.iter();
    let rects = shapes.filter_map(|shape| match &shape.shape {
        egui::Shape::Rect(rect) if rect.stroke.color == ring && rect.stroke.width == 2. => {
            Some(rect.rect.expand(2.))
        }
        _ => None,
    });
    rects.collect()
}

#[test]
fn a_drag_that_rests_on_a_closed_folder_opens_it_once() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    let docs = row(&h, "docs").unwrap().center();
    drag(&mut h, "notes", docs);
    h.run_steps(20);
    assert!(!open(&h, "docs"));
    // Passing over another row starts the time again.
    let long = row(&h, "long").unwrap().center();
    point(&mut h, long, None);
    point(&mut h, docs, None);
    h.run_steps(22);
    assert!(!open(&h, "docs") && !open(&h, "long"));
    h.run_steps(12);
    crate::tests::tree_read(&mut h);
    assert!(open(&h, "docs"));
    // It stays open, and what is in it is a place to drop now.
    h.run_steps(60);
    assert!(open(&h, "docs"));
    let deep = row(&h, "deep").unwrap().center();
    point(&mut h, deep, None);
    point(&mut h, deep, Some(false));
    h.run_steps(3);
    assert!(dir.join("docs/deep/notes").is_file());
    crate::tests::tree_read(&mut h);

    // A folder does not open under its own drag, nor under a pointer that drags nothing.
    let long = row(&h, "long").unwrap().center();
    drag(&mut h, "long", long + vec2(20., 0.));
    h.run_steps(40);
    assert!(!open(&h, "long"));
    point(&mut h, egui::pos2(600., 400.), None);
    point(&mut h, egui::pos2(600., 400.), Some(false));
    point(&mut h, long, None);
    h.run_steps(40);
    assert!(!open(&h, "long"));
    Ok(())
}

#[test]
fn a_folder_that_stays_closed_is_not_tried_again_under_the_same_rest() {
    let ctx = Context::default();
    let opens = |time: f64, over: Option<&str>| {
        let mut told = false;
        let input = egui::RawInput {
            time: Some(time),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| told = super::opens(ctx, over.map(Path::new)));
        told
    };
    let locked = Some("locked");
    assert!(!opens(0.0, locked) && !opens(0.4, locked));
    assert!(opens(0.6, locked));
    assert!(!opens(0.7, locked) && !opens(9.0, locked));
    assert!(!opens(9.1, None) && !opens(9.2, locked) && opens(9.8, locked));
}

#[test]
fn a_drag_near_an_edge_scrolls_the_tree_until_its_end() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = window(root.path())?;
    let top = row(&h, "docs").unwrap().center();
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.toggle(Path::new("long"));
    crate::tests::tree_read(&mut h);
    h.run_steps(2);
    let first = |h: &Window| (0..200).find(|n| row(h, &format!("{n:03}")).is_some());
    let middle = row(&h, "010").unwrap().center();
    drag(&mut h, "docs", middle);
    h.run_steps(30);
    assert_eq!(first(&h), Some(0));
    let bottom = egui::pos2(middle.x, 770.);
    point(&mut h, bottom, None);
    h.run_steps(60);
    let after = first(&h).unwrap();
    assert!((5..40).contains(&after), "{after}");
    // In the middle it stands still.
    point(&mut h, middle, None);
    let stands = first(&h);
    h.run_steps(30);
    assert_eq!(first(&h), stands);
    point(&mut h, bottom, None);
    h.run_steps(1500);
    assert!(row(&h, "notes").is_some_and(|at| at.bottom() < 800.));
    // The same way up, and no further once the drag has ended.
    let end = first(&h).unwrap();
    point(&mut h, top, None);
    h.run_steps(30);
    assert!(first(&h).unwrap() < end);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    let ended = first(&h);
    h.run_steps(30);
    assert_eq!(first(&h), ended);
    Ok(())
}

#[test]
fn files_from_outside_land_where_the_tree_marks() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, dir) = window(root.path())?;
    let bring = |name: &str| {
        let file = root.path().join(name);
        fs::write(&file, name).map(|()| file)
    };
    let file = bring("one")?;
    assert!(marked(&h).is_empty());
    let docs = row(&h, "docs").unwrap();
    hold(&mut h, &file, docs.center());
    assert_eq!(marked(&h), [docs]);
    // It opens under them as well, and all of the folder is the place.
    h.run_steps(34);
    crate::tests::tree_read(&mut h);
    h.run_steps(2);
    let guide = row(&h, "guide.md").unwrap();
    assert_eq!(marked(&h), [docs.union(guide)]);
    // A file stands for the folder it is in.
    hold(&mut h, &file, guide.center());
    assert_eq!(marked(&h), [docs.union(guide)]);
    let_go(&mut h, &file);
    assert_eq!(fs::read_to_string(dir.join("docs/one"))?, "one");
    assert!(marked(&h).is_empty() && h.state().error.is_none());

    // A file at the top and the empty area stand for the displayed folder.
    let file = bring("two")?;
    let notes = row(&h, "notes").unwrap();
    hold(&mut h, &file, notes.center());
    let all = marked(&h);
    assert!(all.len() == 1 && all[0].height() > 500., "{all:?}");
    hold(&mut h, &file, notes.center() + vec2(0., 300.));
    assert_eq!(marked(&h), all);
    let_go(&mut h, &file);
    assert!(dir.join("two").is_file());

    // A row that comes in above between the last mark and the drop does not lead them elsewhere.
    let file = bring("late")?;
    let long = row(&h, "long").unwrap().center();
    hold(&mut h, &file, long);
    fs::create_dir(dir.join("above"))?;
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.refresh();
    explorer.settle()?;
    let_go(&mut h, &file);
    assert!(row(&h, "long").unwrap().top() > long.y);
    assert!(dir.join("long/late").is_file(), "{:?}", h.state().error);

    // Beside the tree and behind a dialog it takes nothing and marks nothing.
    let docs = row(&h, "docs").unwrap();
    let file = bring("three")?;
    hold(&mut h, &file, egui::pos2(600., 400.));
    assert!(marked(&h).iter().all(|rect| rect.left() < 900.));
    let_go(&mut h, &file);
    h.state_mut().prompt = Some(crate::sidebar::Prompt::Rename {
        workspace: h.state().workspace.clone().unwrap(),
        path: "notes".into(),
        name: "notes".into(),
    });
    h.run_steps(3);
    hold(&mut h, &file, docs.center());
    assert!(marked(&h).is_empty());
    let_go(&mut h, &file);
    assert!(!dir.join("three").exists() && !dir.join("docs/three").exists());
    // Nor does the sidebar behind it, which adds a folder as a project.
    let folder = root.path().join("folder");
    fs::create_dir(&folder)?;
    let sidebar = egui::pos2(100., 400.);
    for (behind, projects) in [(true, 1), (false, 2)] {
        if !behind {
            h.state_mut().prompt = None;
            h.run_steps(8);
        }
        hold(&mut h, &folder, sidebar);
        let_go(&mut h, &folder);
        let until = Instant::now() + Duration::from_secs(90);
        while h.state().busy() {
            assert!(Instant::now() < until, "the project was never added");
            std::thread::sleep(Duration::from_millis(5));
            h.step();
        }
        h.run_steps(2);
        assert_eq!(h.state().projects.len(), projects);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn the_pointer_is_followed_only_while_files_from_the_finder_are_held() {
    use egui::{RawInput, pos2};
    let ctx = Context::default();
    let (at, on) = (pos2(30., 40.), pos2(90., 40.));
    let events = |held: bool, dropped: bool, now: egui::Pos2| {
        let mut raw = RawInput::default();
        if held {
            raw.hovered_files.push(HoveredFile::default());
        }
        if dropped {
            raw.dropped_files.push(egui::DroppedFile::default());
        }
        finder::follow(&ctx, &mut raw, || Some(now));
        raw.events
    };
    let moved = |to| [Event::PointerMoved(to)];
    assert!(events(false, false, at).is_empty());
    assert_eq!(events(true, false, on), moved(on));
    assert_eq!(events(true, false, at), moved(at));
    // They land where they were marked, though the pointer has gone on by the next frame.
    assert_eq!(events(false, true, on), moved(at));
    assert!(events(false, false, on).is_empty());
    // Taken away again, the pointer is nowhere. Dropped at once, it is where AppKit says.
    assert_eq!(events(true, false, at), moved(at));
    assert_eq!(events(false, false, at), [Event::PointerGone]);
    assert!(events(false, false, at).is_empty());
    assert_eq!(events(false, true, on), moved(on));
}

#[test]
fn a_drop_on_a_row_goes_to_its_folder_and_beside_the_rows_to_the_displayed_one() {
    let entry = |name: &str, is_dir| crate::explorer::Entry {
        name: name.into(),
        is_dir,
        can_open: true,
    };
    let entries = [("sub/in", true), ("sub/in/a", false), ("sub/b", false)];
    let entries = entries.map(|(path, is_dir)| (path, entry("", is_dir)));
    let rows: Vec<_> = entries
        .iter()
        .map(|(path, entry)| Row {
            path: path.into(),
            entry,
            depth: 0,
            expanded: entry.is_dir,
            opening: false,
        })
        .collect();
    let into = |at| target(&rows, at, Path::new("sub"));
    for at in [0, 1] {
        assert_eq!(into(Some(at)), (PathBuf::from("sub/in"), Some(0..=1)));
    }
    for at in [Some(2), Some(9), None] {
        assert_eq!(into(at), (PathBuf::from("sub"), None));
    }
}
