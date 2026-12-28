use super::*;
use crate::image_decode::fixtures::raster;
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    fs,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

enum Pane {
    History(Box<History>),
    Tab(Box<CommitDiff>, PathBuf),
}

type Window = Harness<'static, Pane>;

fn git(path: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(path)
        .args(["-c", "user.name=Test"])
        .args(["-c", "user.email=test@example.invalid"])
        .args(["-c", "commit.gpgSign=false"])
        .args(args)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?}: {error}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn write(path: &Path, name: &str, side: u32) {
    let png = raster(image::ImageFormat::Png, side, side);
    fs::write(path.join(name), png).unwrap();
}

fn commit(path: &Path) -> String {
    git(path, &["add", "-A"]);
    git(path, &["commit", "-qm", "Pictures"]);
    git(path, &["rev-parse", "HEAD"])
}

fn repo() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let path = ruca_workspace::canonical_path(tmp.path()).unwrap();
    git(&path, &["init", "-q", "-b", "main"]);
    (tmp, path)
}

fn window(pane: impl FnOnce(&egui::Context) -> Pane) -> Window {
    let ctx = egui::Context::default();
    let pane = pane(&ctx);
    let h = Harness::builder()
        .with_size(egui::vec2(900.0, 1900.0))
        .build_state(
            |ctx, pane: &mut Pane| {
                egui::CentralPanel::default().show(ctx, |ui| match pane {
                    Pane::History(history) => history.show(ui, false),
                    Pane::Tab(tab, path) => tab.show(ui, path, &mut false, true),
                });
            },
            pane,
        );
    crate::configure_style(&h.ctx);
    crate::image_decode::install(&h.ctx);
    h
}

fn history(path: &Path, id: &str) -> Window {
    window(|ctx| Pane::History(Box::new(History::open_at(path, id, ctx))))
}

fn opened(h: &mut Window) -> &mut History {
    match h.state_mut() {
        Pane::History(history) => history,
        Pane::Tab(..) => panic!("no history"),
    }
}

fn wait(h: &mut Window, text: &str) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while h.query_by_label_contains(text).is_none() {
        assert!(Instant::now() < deadline, "waiting for {text}");
        std::thread::sleep(Duration::from_millis(10));
        h.step();
    }
}

#[test]
fn a_commit_shows_its_added_changed_and_deleted_pictures() {
    let (_tmp, path) = repo();
    write(&path, "changed.png", 2);
    write(&path, "gone.png", 3);
    commit(&path);
    write(&path, "changed.png", 4);
    write(&path, "new.png", 5);
    fs::remove_file(path.join("gone.png")).unwrap();
    let id = commit(&path);
    // What came later is not what the commit changed.
    write(&path, "changed.png", 6);
    commit(&path);
    write(&path, "changed.png", 7);
    let tab = window(|_| Pane::Tab(CommitDiff::new(id.clone()), path.clone()));
    for mut h in [history(&path, &id), tab] {
        for shown in [
            "Original changed.png: 2 × 2",
            "Modified changed.png: 4 × 4",
            "Original gone.png: 3 × 3",
            "Modified gone.png: No preview",
            "Original new.png: No preview",
            "Modified new.png: 5 × 5",
        ] {
            wait(&mut h, shown);
        }
    }
}

#[test]
fn a_late_answer_never_shows_on_the_commit_chosen_after_it() {
    let (_tmp, path) = repo();
    write(&path, "a.png", 2);
    let first = commit(&path);
    write(&path, "a.png", 3);
    let second = commit(&path);
    let mut h = history(&path, &first);
    wait(&mut h, "Modified a.png: 2 × 2");
    let ctx = h.ctx.clone();
    let (answer, late) = mpsc::channel::<Vec<u8>>();
    let (ended, end) = mpsc::channel();
    let shown = &mut opened(&mut h).patch.as_mut().unwrap().stack;
    shown
        .views()
        .next()
        .unwrap()
        .answer_picture(Job::start(&ctx, move || {
            let bytes = late.recv().unwrap();
            let _ = ended.send(());
            Ok(Arc::from(bytes))
        }));
    h.step();
    h.get_by_label("Modified a.png: Loading preview…");
    opened(&mut h).load(Some(second), &ctx);
    answer.send(raster(image::ImageFormat::Png, 9, 9)).unwrap();
    end.recv_timeout(Duration::from_secs(30)).unwrap();
    wait(&mut h, "Modified a.png: 3 × 3");
    wait(&mut h, "Original a.png: 2 × 2");
    for _ in 0..5 {
        h.step();
        assert!(h.query_by_label_contains("9 × 9").is_none());
    }
}

#[test]
fn a_commit_of_many_pictures_reads_only_those_in_view() {
    let (_tmp, path) = repo();
    for at in 0..40 {
        write(&path, &format!("{at:02}.png"), at + 1);
    }
    let id = commit(&path);
    let mut h = history(&path, &id);
    wait(&mut h, "Modified 00.png: 1 × 1");
    let pictures = |h: &mut Window| -> Vec<String> {
        let stack = &mut opened(h).patch.as_mut().unwrap().stack;
        let held = stack.views().flat_map(|view| view.pictures_held());
        held.map(str::to_owned).collect()
    };
    let mut most = 0;
    let mut held = |h: &mut Window| {
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(5));
            h.step();
            most = most.max(pictures(h).len());
        }
        pictures(h).join(" ")
    };
    let first = held(&mut h);
    assert!(first.starts_with("00.png 01.png"), "{first}");
    assert!(!first.contains("20.png"), "{first}");
    let stack = &mut opened(&mut h).patch.as_mut().unwrap().stack;
    assert!(stack.reveal("20.png"));
    wait(&mut h, "Modified 20.png: 21 × 21");
    let then = held(&mut h);
    assert!(then.contains("20.png"), "{then}");
    assert!(
        !then.contains("00.png") && !then.contains("39.png"),
        "{then}"
    );
    assert!((2..12).contains(&most), "{most} at once");
}
