use super::*;
use crate::image_decode::fixtures::raster;
use egui::{Event, Modifiers, PointerButton};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use file::{Source, Target as FileTarget, View};
use std::{
    fs,
    time::{Duration, Instant},
};

struct State {
    review: Review,
    path: PathBuf,
    file: Option<Box<View>>,
}

type Window = Harness<'static, State>;

fn git(path: &Path, args: &[&str]) {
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
}

fn write(path: &Path, name: &str, side: u32) {
    let png = raster(image::ImageFormat::Png, side, side);
    fs::write(path.join(name), png).unwrap();
}

/// `a.png` is 2 pixels wide on main, 3 on the branch, 4 in the index and 5 on disk.
fn repo() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let path = ruca_workspace::canonical_path(tmp.path()).unwrap();
    git(&path, &["init", "-q", "-b", "main"]);
    write(&path, "a.png", 2);
    git(&path, &["add", "."]);
    git(&path, &["commit", "-qm", "base"]);
    git(&path, &["switch", "-qc", "topic"]);
    write(&path, "a.png", 3);
    git(&path, &["commit", "-qam", "topic"]);
    write(&path, "a.png", 4);
    git(&path, &["add", "."]);
    write(&path, "a.png", 5);
    (tmp, path)
}

fn window(path: &Path, set: impl FnOnce(&mut State)) -> Window {
    let mut state = State {
        review: Review {
            worktree: Some(path.to_owned()),
            ..Default::default()
        },
        path: path.to_owned(),
        file: None,
    };
    set(&mut state);
    let h = Harness::builder()
        .with_size(vec2(900.0, 800.0))
        .build_state(
            |ctx, state: &mut State| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let State { review, path, file } = state;
                    match file {
                        Some(file) => review.show_file(ui, path, file, true, &[]),
                        None => review.show(ui, path, &[], true),
                    }
                });
            },
            state,
        );
    crate::configure_style(&h.ctx);
    crate::image_decode::install(&h.ctx);
    h
}

fn wait(h: &mut Window, text: &str) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while h.query_by_label_contains(text).is_none() {
        assert!(Instant::now() < deadline, "waiting for {text}");
        std::thread::sleep(Duration::from_millis(10));
        h.step();
    }
}

fn target(path: &str, source: Source) -> FileTarget {
    FileTarget {
        path: path.into(),
        old_path: None,
        source,
    }
}

fn revision(path: &Path) -> Revision {
    let (revision, _) =
        comparison::snapshot(path, &comparison::Base::Primary, Scope::CommittedFiles).unwrap();
    revision
}

#[test]
fn each_comparison_shows_the_pictures_of_its_own_two_versions() {
    let (_tmp, path) = repo();
    let check = |mut h: Window, old: u32, new: u32| {
        for (label, side) in [("Original", old), ("Modified", new)] {
            wait(&mut h, &format!("{label} a.png: {side} × {side}"));
        }
        assert!(h.query_by_label_contains("Binary files").is_none());
    };
    for split in [false, true] {
        for (view, committed_only, old, new) in [
            (ChangeView::Unstaged, false, 4, 5),
            (ChangeView::Staged, false, 3, 4),
            (ChangeView::Branch, false, 2, 5),
            (ChangeView::Branch, true, 2, 3),
        ] {
            let set = |state: &mut State| {
                state.review.view = view;
                state.review.split = split;
                state.review.committed_only = committed_only;
            };
            check(window(&path, set), old, new);
        }
        for (source, old, new) in [
            (Source::Unstaged, 4, 5),
            (Source::Staged, 3, 4),
            (Source::Committed(revision(&path)), 2, 3),
            (Source::Commit(revision(&path).head), 2, 3),
        ] {
            let set = |state: &mut State| {
                state.review.split = split;
                state.file = Some(View::new(target("a.png", source), false));
            };
            check(window(&path, set), old, new);
        }
    }
}

#[test]
fn added_deleted_and_renamed_pictures_say_which_side_is_missing() {
    let (_tmp, path) = repo();
    let file = |source| {
        let set = |state: &mut State| {
            state.file = Some(View::new(target("a.png", source), false));
        };
        window(&path, set)
    };
    git(&path, &["rm", "-qf", "a.png"]);
    let mut h = file(Source::Staged);
    wait(&mut h, "Original a.png: 3 × 3");
    h.get_by_label("Modified a.png: No preview");

    write(&path, "a.png", 6);
    let mut h = file(Source::Untracked);
    wait(&mut h, "Modified a.png: 6 × 6");
    h.get_by_label("Original a.png: No preview");

    fs::remove_file(path.join("a.png")).unwrap();
    git(&path, &["reset", "-q", "--hard"]);
    git(&path, &["mv", "a.png", "b.png"]);
    let staged = |state: &mut State| state.review.view = ChangeView::Staged;
    let mut h = window(&path, staged);
    wait(&mut h, "Renamed, unchanged b.png: 3 × 3");
    assert!(h.query_by_label_contains("Original").is_none());
    assert!(h.query_by_label_contains("Modified").is_none());
}

/// Saves a picture as Git LFS has it on this computer, and gives the text that stands for it.
fn lfs(path: &Path, side: u32) -> (String, PathBuf) {
    let png = raster(image::ImageFormat::Png, side, side);
    let id: String = (ring::digest::digest(&ring::digest::SHA256, &png)
        .as_ref()
        .iter())
    .map(|byte| format!("{byte:02x}"))
    .collect();
    let folder = path.join(".git/lfs/objects").join(&id[..2]).join(&id[2..4]);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(&id), &png).unwrap();
    let version = "https://git-lfs.github.com/spec/v1";
    let text = format!("version {version}\noid sha256:{id}\nsize {}\n", png.len());
    (text, folder.join(id))
}

#[test]
fn pictures_in_git_lfs_show_above_the_text_that_git_has_of_them() {
    let (_tmp, path) = repo();
    git(&path, &["reset", "-q", "--hard"]);
    let mut files = vec![];
    for side in [6, 7, 8] {
        let (text, file) = lfs(&path, side);
        fs::write(path.join("a.png"), text).unwrap();
        git(&path, &["commit", "-qam", "lfs"]);
        files.push(file);
    }
    let shown = |file_tab: bool, split: bool, name: &str| {
        let set = |state: &mut State| {
            state.review.split = split;
            state.review.view = ChangeView::Branch;
            state.review.committed_only = true;
            let id = std::process::Command::new("git")
                .current_dir(&path)
                .args(["rev-parse", name])
                .output();
            let id = String::from_utf8(id.unwrap().stdout).unwrap();
            state.file = file_tab.then(|| {
                let source = Source::Commit(id.trim().to_owned());
                View::new(target("a.png", source), false)
            });
        };
        window(&path, set)
    };
    for split in [false, true] {
        let mut h = shown(true, split, "HEAD");
        wait(&mut h, "Original a.png: 7 × 7");
        wait(&mut h, "Modified a.png: 8 × 8");
        // The commit that moved the picture to Git LFS.
        let mut h = shown(true, split, "HEAD~2");
        wait(&mut h, "Original a.png: 3 × 3");
        wait(&mut h, "Modified a.png: 6 × 6");
        let mut h = shown(false, split, "HEAD");
        wait(&mut h, "Original a.png: 2 × 2");
        wait(&mut h, "Modified a.png: 8 × 8");
    }
    fs::remove_file(&files[1]).unwrap();
    let mut h = shown(true, false, "HEAD");
    wait(&mut h, "Modified a.png: 8 × 8");
    wait(&mut h, "Git LFS has this version");
}

#[test]
fn an_expanded_picture_stays_open_while_its_file_is_read_again() {
    let (_tmp, path) = repo();
    let mut h = window(&path, |state| {
        state.file = Some(View::new(target("a.png", Source::Unstaged), false));
    });
    wait(&mut h, "Expand image: a.png, Modified");
    h.run_steps(3);
    h.get_by_label("Expand image: a.png, Modified").click();
    h.run_steps(3);
    let large = "Image preview: Modified a.png, 5 × 5";
    h.get_by_label(large);
    h.state_mut().review.file_generation += 1;
    h.step();
    // The patch and its controls are away for the read.
    assert!(h.query_by_label("Viewed").is_none());
    let deadline = Instant::now() + Duration::from_secs(30);
    while h.query_by_label("Viewed").is_none() {
        h.get_by_label(large);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        h.step();
    }
    h.get_by_label(large);
}

#[test]
fn a_new_picture_in_a_submodule_shows() {
    let ((_lib, lib), (_tmp, path)) = (repo(), repo());
    let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q"];
    git(&path, &[&add[..], &[lib.to_str().unwrap(), "lib"]].concat());
    git(&path, &["commit", "-qam", "lib"]);
    write(&path.join("lib"), "new.png", 7);
    let source = Source::Submodule {
        root: "lib".into(),
        staged: false,
        view: comparison::file::SubmoduleView::Untracked,
    };
    let mut h = window(&path, |state| {
        state.file = Some(View::new(target("lib/new.png", source), false));
    });
    wait(&mut h, "Modified lib/new.png: 7 × 7");
    h.get_by_label("Original lib/new.png: No preview");
}

#[test]
fn corrupt_and_oversized_pictures_say_why_beside_the_readable_side() {
    let (_tmp, path) = repo();
    let huge = raster(image::ImageFormat::Png, 8193, 1);
    for (bytes, why) in [
        (b"\x89PNG\r\n\x1a\n\0\0broken".to_vec(), ""),
        (huge, "limit"),
        (vec![0; (16 << 20) + 1], "This file is over 16 MiB"),
    ] {
        fs::write(path.join("a.png"), bytes).unwrap();
        let mut h = window(&path, |_| {});
        wait(&mut h, "Original a.png: 4 × 4");
        let message = "Modified a.png: Failed to load file preview";
        wait(&mut h, message);
        let node = h.get_by_label_contains(message);
        let label = node.accesskit_node().label().unwrap();
        assert!(label.contains(why), "{label}");
    }
}

#[test]
fn a_picture_s_header_still_takes_a_note_on_the_whole_file() {
    let (_tmp, path) = repo();
    for split in [false, true] {
        let mut h = window(&path, |state| state.review.split = split);
        wait(&mut h, "Original a.png: 4 × 4");
        h.run_steps(3);
        let picture = h.get_by_label_contains("Original a.png").rect();
        // Above it: the pane's margin, the index line and the header.
        let row = crate::editor_text::diff_font(&h.ctx);
        let row = h.ctx.fonts(|fonts| fonts.row_height(&row));
        // In two columns only the right one takes notes.
        let pos = pos2(600.0, picture.top() - 12.0 - 1.5 * row);
        for pressed in [true, false] {
            h.input_mut().events.extend([
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Secondary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
            h.run_steps(2);
        }
        h.get_by_label("a.png (whole file)");
        h.input_mut().events.push(Event::Text("too blurry".into()));
        h.run_steps(2);
        h.get_by_label("Add note").click();
        h.run_steps(3);
        let note = &h.state().review.notes[&path][0];
        assert_eq!((note.path.as_str(), note.line), ("a.png", 0));
    }
}
