use super::*;
use crate::{job::calm::settle, tests::window};
use egui_kittest::{Harness, kittest::Queryable};
use std::{fs, io, path::Path};

type Window = Harness<'static, Desktop>;

fn click(h: &mut Window, label: &str) {
    h.run_steps(2);
    let at = h.get_by_label(label).rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.run_steps(1);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    h.run_steps(2);
}

/// Puts another program in the place of `path`, as an installer does.
fn install(path: &Path, content: &str) -> io::Result<()> {
    let count = fs::read_dir(path.parent().unwrap())?.count();
    fs::rename(path, path.with_extension(format!("old-{count}")))?;
    fs::write(path, content)
}

/// The user worked in another window, and comes back.
fn come_back(h: &mut Window) {
    for front in [false, true] {
        h.input_mut().focused = front;
        h.run_steps(1);
    }
    settle(h);
}

fn edit(h: &mut Window) {
    h.state_mut().settings.autosave = false;
    h.state_mut().next = Some(Navigation::File("notes".into()));
    h.run_steps(2);
    settle(h);
    h.state_mut().explorer.as_mut().unwrap().documents[0].text = "unsaved".into();
}

#[test]
fn an_upgrade_is_told_of_once_and_its_restart_asks_about_unsaved_files() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("ruca");
    // The lengths differ, as some disks keep the time to the second.
    fs::write(&path, "build 1")?;
    let mut h = window(tmp.path())?;
    let program = Box::leak(Box::new(Installed::open(path.clone())?));
    h.state_mut().updated_on_disk = Watch::of(Some(program));
    come_back(&mut h);
    let showing = |h: &Window| toast::showing(&h.ctx, NOTICE);
    assert!(!showing(&h));

    // Gone in the middle of an upgrade, it is no news and no error.
    fs::rename(&path, tmp.path().join("aside"))?;
    come_back(&mut h);
    assert!(!showing(&h) && h.state().error.is_none());
    fs::rename(tmp.path().join("aside"), &path)?;

    install(&path, "build no. 2")?;
    h.run_steps(3);
    assert!(!showing(&h), "nobody looks before the window comes back");
    come_back(&mut h);
    assert!(showing(&h));
    click(&mut h, "Later");
    assert!(!showing(&h));
    come_back(&mut h);
    assert!(!showing(&h), "it was closed");

    install(&path, "build number 3")?;
    come_back(&mut h);
    assert!(showing(&h));
    edit(&mut h);
    click(&mut h, RESTART);
    assert!(h.query_by_label("Unsaved Changes").is_some());
    click(&mut h, "Cancel");
    assert!(h.state().next.is_none());
    let explorer = h.state().explorer.as_ref().unwrap();
    assert_eq!(explorer.documents[0].text, "unsaved");
    Ok(())
}

/// Without a visit to another window: an upgrade in a terminal of Ruca.
#[test]
fn a_window_that_stays_in_front_looks_again_after_a_while() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("ruca");
    fs::write(&path, "build 1")?;
    let mut h = window(tmp.path())?;
    let program = Box::leak(Box::new(Installed::open(path.clone())?));
    h.state_mut().updated_on_disk = Watch::of(Some(program));
    settle(&mut h);
    install(&path, "build no. 2")?;
    h.state_mut().updated_on_disk.looked = Instant::now().checked_sub(LOOK_AGAIN);
    settle(&mut h);
    assert!(toast::showing(&h.ctx, NOTICE));
    Ok(())
}

/// With nothing else that draws, as in an empty workspace without the status bar.
#[test]
fn an_idle_window_wakes_for_the_next_look() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("ruca");
    fs::write(&path, "build 1")?;
    let mut watch = Watch::of(Some(Box::leak(Box::new(Installed::open(path)?))));
    let mut h = Harness::new(move |ctx| {
        watch.found(ctx);
    });
    settle(&mut h);
    h.run_steps(8);
    let delay = h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    assert!(delay <= LOOK_AGAIN && delay > LOOK_AGAIN / 2, "{delay:?}");
    Ok(())
}
