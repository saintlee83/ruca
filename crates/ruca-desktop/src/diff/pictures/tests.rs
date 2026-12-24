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
                egui::CentralPanel::default().show(ctx, |ui| {
                    if *shown {
                        view.show(ui);
                    }
                });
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
        pane(&mut h).reading = Some(Job::start(&ctx, move || {
            let bytes: Vec<u8> = late.recv().unwrap();
            let _ = ended.send(());
            Ok(Arc::from(bytes))
        }));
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
