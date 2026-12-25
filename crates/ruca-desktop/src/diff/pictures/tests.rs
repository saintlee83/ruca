use super::*;
use crate::image_decode::fixtures::raster;
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    fs,
    sync::mpsc,
    time::{Duration, Instant},
};

type Window = Harness<'static, (DiffView, bool)>;

const PATCH: &str =
    "diff --git a/a.png b/a.png\nnew file\nBinary files /dev/null and b/a.png differ\n";

fn window(path: &Path, patch: &str) -> Window {
    let mut view = DiffView::new(patch.into());
    view.compare_pictures(path, &Source::Untracked);
    let h = Harness::builder()
        .with_size(vec2(900.0, 700.0))
        .build_state(
            |ctx, (view, shown): &mut (DiffView, bool)| {
                crate::focus::begin(ctx);
                egui::CentralPanel::default().show(ctx, |ui| {
                    if *shown {
                        view.show(ui);
                    }
                });
                crate::focus::finish(ctx, false);
            },
            (view, true),
        );
    crate::configure_style(&h.ctx);
    crate::image_decode::install(&h.ctx);
    h
}

fn wait(h: &mut Window, text: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while h.query_by_label_contains(text).is_none() {
        assert!(Instant::now() < deadline, "waiting for {text}");
        std::thread::sleep(Duration::from_millis(10));
        h.step();
    }
}

fn repo() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(tmp.path())
        .status();
    assert!(git.unwrap().success());
    tmp
}

impl DiffView {
    /// The files whose pictures are being read or held.
    pub(crate) fn pictures_held(&self) -> Vec<&str> {
        let held = |pane: &Pane| pane.reading.is_some() || pane.loaded.is_some();
        let pictures = self.pictures.list.values();
        pictures
            .filter(|picture| picture.panes.iter().any(held))
            .map(|picture| picture.path.as_str())
            .collect()
    }

    /// Lets `job` answer for the new version of the first picture.
    pub(crate) fn answer_picture(&mut self, job: Job<Arc<[u8]>>) {
        let picture = self.pictures.list.values_mut().next().unwrap();
        (picture.panes[1].reading, picture.panes[1].loaded) = (Some(job), None);
    }
}

/// `a.png`, 4 pixels wide before and 90 after, in objects no commit names.
fn changed() -> (tempfile::TempDir, Window) {
    let tmp = repo();
    let ids = [4, 90].map(|side| {
        let file = tmp.path().join("object");
        fs::write(&file, raster(image::ImageFormat::Png, side, side)).unwrap();
        let out = std::process::Command::new("git")
            .args(["hash-object", "-w", "object"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    });
    let patch = format!(
        "diff --git a/a.png b/a.png\nindex {}..{} 100644\nBinary files a/a.png and b/a.png differ\n",
        ids[0], ids[1]
    );
    let mut h = window(tmp.path(), &patch);
    let source = Source::Commit("0".repeat(40));
    h.state_mut().0.compare_pictures(tmp.path(), &source);
    (tmp, h)
}

const OLD: &str = "Image preview: Original a.png, 4 × 4";
const NEW: &str = "Image preview: Modified a.png, 90 × 90";

fn press(h: &mut Window, label: &str) {
    let pos = h.get_by_label(label).rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }
    h.run_steps(3);
}

#[test]
fn the_button_on_a_side_shows_that_side_large_until_it_is_closed() {
    let (_tmp, mut h) = changed();
    for split in [false, true] {
        h.state_mut().0.split = split;
        for (side, shown, other) in [("Original", OLD, NEW), ("Modified", NEW, OLD)] {
            wait(&mut h, "Original a.png: 4 × 4");
            wait(&mut h, "Modified a.png: 90 × 90");
            h.run_steps(3);
            press(&mut h, &format!("Expand image: a.png, {side}"));
            h.get_by_label(shown);
            assert!(h.query_by_label(other).is_none());
            press(&mut h, "Close preview");
            assert!(h.query_by_label_contains("Image preview").is_none());
        }
    }
}

#[test]
fn the_large_view_opens_zooms_and_closes_with_the_keyboard() {
    let (_tmp, mut h) = changed();
    wait(&mut h, "Modified a.png: 90 × 90");
    let button = "Expand image: a.png, Modified";
    for _ in 0..30 {
        if h.query_by_label(button)
            .is_some_and(|node| node.is_focused())
        {
            break;
        }
        h.key_press(egui::Key::Tab);
        h.run_steps(2);
    }
    assert!(h.get_by_label(button).is_focused());
    h.key_press(egui::Key::Enter);
    h.run_steps(6);
    h.get_by_label(NEW);
    let zoom = |h: &mut Window| pane(h).large.unwrap().rect(Rect::ZERO, 1.0).width();
    assert_eq!(zoom(&mut h), 90.0);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Equals);
    h.run_steps(3);
    assert_eq!(zoom(&mut h), 90.0 * 1.25);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Num0);
    h.run_steps(3);
    assert_eq!(zoom(&mut h), 90.0);
    h.key_press(egui::Key::Escape);
    h.run_steps(6);
    assert!(h.query_by_label_contains("Image preview").is_none());
    assert!(h.get_by_label(button).is_focused());
}

#[test]
fn a_large_picture_stays_with_its_file_when_the_patch_changes() {
    let (tmp, mut h) = changed();
    wait(&mut h, "Modified a.png: 90 × 90");
    h.run_steps(3);
    press(&mut h, "Expand image: a.png, Modified");
    h.get_by_label(NEW);
    for (name, size) in [("a.png", 7), ("b.png", 8)] {
        let png = raster(image::ImageFormat::Png, size, size);
        fs::write(tmp.path().join(name), png).unwrap();
        // The file has moved far out of view.
        let patch = "a line\n".repeat(200) + &PATCH.replace("a.png", name);
        let mut next = DiffView::new(patch);
        next.compare_pictures(tmp.path(), &Source::Untracked);
        next.keep_pictures(&mut h.state_mut().0);
        h.state_mut().0 = next;
        if name == "a.png" {
            wait(&mut h, "Image preview: Modified a.png, 7 × 7");
        } else {
            h.run_steps(3);
            assert!(h.query_by_label_contains("Image preview").is_none());
        }
    }
}

fn textures(ctx: &Context) -> usize {
    let loaders = ctx.loaders();
    let textures = loaders.texture.lock();
    let ours = textures
        .iter()
        .find(|loader| loader.id() == "ruca-workspace-pictures");
    ours.unwrap().byte_size()
}

fn pane(h: &mut Window) -> &mut Pane {
    let picture = h.state_mut().0.pictures.list.values_mut().next().unwrap();
    &mut picture.panes[1]
}

#[test]
fn an_answer_for_an_older_diff_never_shows() {
    let tmp = repo();
    fs::write(
        tmp.path().join("a.png"),
        raster(image::ImageFormat::Png, 4, 4),
    )
    .unwrap();
    for replaced in [false, true] {
        let mut h = window(tmp.path(), PATCH);
        let (answer, late) = mpsc::channel();
        let (ended, end) = mpsc::channel();
        let ctx = h.ctx.clone();
        let read = Job::start(&ctx, move || {
            let bytes: Vec<u8> = late.recv().unwrap();
            let _ = ended.send(());
            Ok(Arc::from(bytes))
        });
        // The first read can have ended with the first frames.
        let pane_now = pane(&mut h);
        (pane_now.reading, pane_now.loaded) = (Some(read), None);
        h.step();
        h.get_by_label("Modified a.png: Loading preview…");
        if replaced {
            // The patch of another file takes its place.
            fs::rename(tmp.path().join("a.png"), tmp.path().join("b.png")).unwrap();
            let mut next = DiffView::new(PATCH.replace("a.png", "b.png"));
            next.compare_pictures(tmp.path(), &Source::Untracked);
            next.keep_pictures(&mut h.state_mut().0);
            h.state_mut().0 = next;
        } else {
            h.state_mut().0.reread_pictures();
            assert!(pane(&mut h).reading.is_none(), "the old read is dropped");
        }
        answer.send(raster(image::ImageFormat::Png, 9, 9)).unwrap();
        end.recv_timeout(Duration::from_secs(30)).unwrap();
        wait(&mut h, "4 × 4");
        for _ in 0..5 {
            h.step();
            assert!(h.query_by_label_contains("9 × 9").is_none());
        }
    }
}

#[test]
fn a_file_changed_on_disk_replaces_its_picture_and_hidden_ones_free_their_textures() {
    let tmp = repo();
    let file = tmp.path().join("a.png");
    fs::write(&file, raster(image::ImageFormat::Png, 4, 4)).unwrap();
    let mut h = window(tmp.path(), PATCH);
    wait(&mut h, "4 × 4");
    let uri = |h: &mut Window| match &pane(h).loaded {
        Some(Ok(shown)) => shown.uri.clone(),
        _ => panic!("no picture"),
    };
    let first = uri(&mut h);
    let ctx = h.ctx.clone();
    assert!(textures(&ctx) > 0);
    // The same bytes keep their texture, others replace it.
    h.state_mut().0.reread_pictures();
    let deadline = Instant::now() + Duration::from_secs(30);
    h.step();
    while pane(&mut h).stale || pane(&mut h).reading.is_some() {
        assert!(Instant::now() < deadline);
        h.step();
    }
    assert_eq!(uri(&mut h), first);
    fs::write(&file, raster(image::ImageFormat::Png, 5, 7)).unwrap();
    h.state_mut().0.reread_pictures();
    wait(&mut h, "5 × 7");
    assert!(ctx.try_load_bytes(&first).is_err());

    h.state_mut().1 = false;
    h.run_steps(4);
    assert_eq!(textures(&ctx), 0);
    h.state_mut().1 = true;
    wait(&mut h, "5 × 7");

    let second = uri(&mut h);
    h.state_mut().0.fold(0, true);
    h.run_steps(4);
    assert_eq!(textures(&ctx), 0);
    assert!(ctx.try_load_bytes(&second).is_err());
    h.state_mut().0.fold(0, false);
    wait(&mut h, "5 × 7");
}
