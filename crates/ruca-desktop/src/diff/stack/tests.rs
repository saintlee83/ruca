use super::*;
use crate::diff::{
    begin_frame,
    fold_tests::{A, B, C},
    preference_tests::{MIXED, SPACE},
    ranges,
};
use crate::state::Settings;
use egui::{Event, Modifiers, PointerButton};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::{
    ChangeView,
    comparison::{Base, Scope},
};
use std::{
    fs,
    time::{Duration, Instant},
};

struct Page {
    stack: Stack,
    saved: Vec<Note>,
    scroll: Option<Id>,
    /// Another page is open.
    away: bool,
}

type Window = Harness<'static, Page>;

fn window(stack: Stack) -> Window {
    let mut h = Harness::builder()
        .with_size(vec2(980.0, 600.0))
        .build_state(
            |ctx, page: &mut Page| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if page.away {
                        return;
                    }
                    page.saved.extend(page.stack.show(ui, true));
                    page.scroll = Some(ui.make_persistent_id(Id::new("scroll_area")));
                });
            },
            Page {
                stack,
                saved: vec![],
                scroll: None,
                away: false,
            },
        );
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    h
}

/// A page whose files are all read.
fn page(patch: &str, split: bool) -> Window {
    let mut stack = Stack::of(patch);
    (stack.split, stack.notes) = (split, true);
    window(stack)
}

fn click(h: &mut Window, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

fn press(h: &mut Window, modifiers: Modifiers) {
    h.key_press_modifiers(modifiers, egui::Key::F7);
    h.run_steps(3);
}

#[track_caller]
fn visible(h: &Window, name: &str, expected: bool) {
    for line in [format!("-original {name}"), format!("+changed {name}")] {
        let found = h.query_by_label_contains(&line).is_some();
        assert_eq!(found, expected, "{line}");
    }
}

/// Moves the page as the bar beside it does.
fn scroll(h: &mut Window, by: f32) {
    let id = h.state().scroll.unwrap();
    let mut state = State::load(&h.ctx, id).unwrap();
    state.offset.y += by;
    state.store(&h.ctx, id);
    h.step();
}

fn header(h: &Window, name: &str) -> f32 {
    let label = format!("Mark {name} as viewed");
    h.get_by_label(&label).rect().top()
}

/// Draws until nothing is read any more, and looks at every frame.
fn finish(h: &mut Window, mut look: impl FnMut(&mut Window)) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        h.step();
        look(h);
        // One of them is held by the page itself.
        assert!(Arc::strong_count(&h.state().stack.reads) <= READS + 1);
        if !h.state().stack.reading() {
            break;
        }
        assert!(Instant::now() < deadline, "the files were never read");
        std::thread::sleep(Duration::from_millis(3));
    }
    h.run_steps(2);
}

fn git(path: &Path, args: &[&str]) {
    let who = ["-c", "user.name=Test", "-c", "user.email=t@example.invalid"];
    let mut git = std::process::Command::new("git");
    git.current_dir(path).args(who).args(args);
    let out = git.output().unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?}: {error}");
}

fn lines(name: &str, count: usize) -> String {
    (1..=count).map(|n| format!("{name} line {n}\n")).collect()
}

fn note_on(path: &str, line: u32) -> Note {
    Note {
        path: path.into(),
        source: None,
        line,
        start_line: None,
        selected_text: None,
        text: "why".into(),
        sent: false,
    }
}

/// The line of a patch that is at the top of the view.
fn top_line(h: &Window) -> String {
    let stack = &h.state().stack;
    let i = stack.section_at(stack.offset);
    let (line, _) = stack.line_at(i, stack.offset - stack.tops[i]).unwrap();
    let view = stack.sections[i].view.as_ref().unwrap();
    view.text.lines().nth(line).unwrap().to_owned()
}

/// Forty changed files, every other one new, with thirty lines each.
fn repo() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let path = ruca_workspace::canonical_path(tmp.path()).unwrap();
    git(&path, &["init", "-q", "-b", "main"]);
    git(&path, &["config", "core.autocrlf", "false"]);
    let names: Vec<_> = (0..40).map(|n| format!("f{n:02}")).collect();
    for name in names.iter().step_by(2) {
        fs::write(path.join(name), "base\n").unwrap();
    }
    git(&path, &["add", "."]);
    git(&path, &["commit", "-qm", "base"]);
    for name in &names {
        fs::write(path.join(name), lines(name, 30)).unwrap();
    }
    (tmp, path)
}

fn listed(path: &Path) -> List {
    let (base, scope) = (Base::Primary, Scope::WorkingTree);
    whole::list(path, ChangeView::Unstaged, &base, scope).unwrap()
}

fn read(h: &Window) -> usize {
    let sections = h.state().stack.sections.iter();
    sections.filter(|section| section.read()).count()
}

#[test]
fn every_file_is_on_the_page_and_read_once_it_comes_near() {
    let (_tmp, path) = repo();
    let mut h = window(Stack::new(&path, listed(&path)));
    h.get_by_label("40 changed files");
    finish(&mut h, |_| {});
    h.get_by_label_contains("+f00 line 1\n");
    assert!((2..12).contains(&read(&h)), "{} read", read(&h));
    // A new file as well, and one far below.
    assert!(h.state_mut().stack.reveal("f39"));
    finish(&mut h, |_| {});
    h.get_by_label_contains("+f39 line 30");
    assert!((4..24).contains(&read(&h)), "{} read", read(&h));
    // A step into a file that is not read yet waits for it.
    let mut h = window(Stack::new(&path, listed(&path)));
    press(&mut h, Modifiers::SHIFT);
    finish(&mut h, |_| {});
    assert_eq!(h.state().stack.at.map(|at| at.0), Some(39));
    h.get_by_label_contains("+f39 line 1\n");
    press(&mut h, Modifiers::NONE);
    assert_eq!(h.state().stack.at.map(|at| at.0), Some(0));
}

#[test]
fn what_is_looked_at_stays_in_place_while_files_load_and_after_a_refresh() {
    let (_tmp, path) = repo();
    let mut h = window(Stack::new(&path, listed(&path)));
    assert!(h.state_mut().stack.reveal("f20"));
    h.step();
    let top = header(&h, "f20");
    // Into the lines of the file before it, whose height is only guessed here.
    scroll(&mut h, -100.0);
    let place = header(&h, "f20");
    assert!((place - top - 100.0).abs() < 1.5, "{top} to {place}");
    assert!(h.query_by_label_contains("+f19 line 30").is_none());
    let still = |h: &mut Window| {
        let now = header(h, "f20");
        assert!((now - place).abs() < 1.5, "{place} to {now}");
    };
    finish(&mut h, still);
    h.get_by_label_contains("+f19 line 30");

    h.state_mut().stack.fold(19, true);
    h.run_steps(3);
    let place = header(&h, "f20");
    fs::write(path.join("added"), lines("added", 9)).unwrap();
    fs::write(path.join("f05"), lines("f05", 90)).unwrap();
    git(&path, &["checkout", "-q", "f10"]);
    h.state_mut().stack.refresh(listed(&path));
    finish(&mut h, |h| {
        let now = header(h, "f20");
        assert!((now - place).abs() < 1.5, "{place} to {now}");
    });
    h.get_by_label("40 changed files");
    h.get_by_label("Expand f19");
    // From the page's start what is new above is seen at once.
    scroll(&mut h, -1e6);
    finish(&mut h, |_| {});
    fs::write(path.join("a"), "a\n").unwrap();
    h.state_mut().stack.refresh(listed(&path));
    finish(&mut h, |_| {});
    h.get_by_label("Mark a as viewed");
}

#[test]
fn a_refresh_takes_the_mark_of_a_file_that_changed_and_keeps_a_note_whose_file_is_gone() {
    let (_tmp, path) = repo();
    let mut stack = Stack::new(&path, listed(&path));
    stack.notes = true;
    let mut h = window(stack);
    finish(&mut h, |_| {});
    click(&mut h, "Mark f00 as viewed");
    click(&mut h, "Mark f01 as viewed");
    // Out of view the marked files are read again all the same.
    assert!(h.state_mut().stack.reveal("f30"));
    finish(&mut h, |_| {});
    let note = note_on("f30", 3);
    let page = &mut h.state_mut().stack;
    let view = page.sections[30].view.as_mut().unwrap();
    view.comments.begin(note.clone());
    fs::write(path.join("f01"), lines("other", 30)).unwrap();
    // The same bytes, written again.
    fs::write(path.join("f00"), lines("f00", 30)).unwrap();
    git(&path, &["checkout", "-q", "f30"]);
    page.refresh(listed(&path));
    finish(&mut h, |_| {});
    let page = &h.state().stack;
    assert_eq!((&page.viewed, &page.folded), (&[0].into(), &[0].into()));
    assert_eq!(page.unfinished(), Some(note.clone()));
    click(&mut h, "Add note");
    assert_eq!(h.state().saved, [note]);
    assert!(h.state().stack.unfinished().is_none());
}

#[test]
fn large_and_generated_files_wait_for_a_click_and_a_failed_read_can_be_tried_again() {
    let (_tmp, path) = repo();
    git(&path, &["checkout", "-q", "."]);
    git(&path, &["clean", "-qfd"]);
    fs::write(path.join("f00"), lines("long", 10_001)).unwrap();
    fs::write(path.join("yarn.lock"), "locked\n").unwrap();
    fs::write(path.join("z"), "x".repeat(300 * 1024)).unwrap();
    fs::create_dir(path.join("nested")).unwrap();
    git(&path.join("nested"), &["init", "-q"]);
    fs::write(path.join("nested/own"), "own\n").unwrap();
    let mut h = window(Stack::new(&path, listed(&path)));
    finish(&mut h, |_| {});
    assert_eq!(read(&h), 0);
    h.get_by_label("Large diffs are not shown by default.");
    h.get_by_label("Generated files are not shown by default.");
    h.get_by_label("Large files are not shown by default.");
    h.get_by_label_contains("a repository of its own");
    // Steps stop there, as there is something to see.
    press(&mut h, Modifiers::NONE);
    assert_eq!(h.state().stack.at, Some((0, 0)));
    let buttons: Vec<_> = h.get_all_by_label_contains("Load diff: ").collect();
    assert_eq!(buttons.len(), 3);
    drop(buttons);
    // A note on its header outlasts the click.
    fn comments(h: &mut Window) -> &mut ranges::State {
        let section = &mut h.state_mut().stack.sections[2];
        &mut section.view.as_mut().unwrap().comments
    }
    comments(&mut h).begin(note_on("yarn.lock", 0));
    click(&mut h, "Load diff: yarn.lock");
    finish(&mut h, |_| {});
    h.get_by_label_contains("+locked");
    assert_eq!(read(&h), 1);
    let note = h.state().stack.unfinished();
    assert_eq!(note, Some(note_on("yarn.lock", 0)));
    *comments(&mut h) = Default::default();

    let lock = path.join("yarn.lock");
    h.state_mut().stack.outdate();
    fs::remove_file(&lock).unwrap();
    finish(&mut h, |_| {});
    fs::write(&lock, "again\n").unwrap();
    click(&mut h, "Retry: yarn.lock");
    finish(&mut h, |_| {});
    h.get_by_label_contains("+again");
}

/// The patch of a new file with sixty lines.
fn added(name: &str) -> String {
    let body: String = (1..=60).map(|n| format!("+{name} {n:02}\n")).collect();
    format!("diff --git a/{name} b/{name}\n--- a/{name}\n+++ b/{name}\n@@ -0,0 +1,60 @@\n{body}")
}

/// Drags the pointer, which rests at `to` for some frames.
fn drag(h: &mut Window, from: egui::Pos2, to: egui::Pos2, frames: usize) {
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let events = [Event::PointerMoved(from), button(from, true)];
    h.input_mut().events.extend(events);
    h.step();
    h.input_mut().events.push(Event::PointerMoved(to));
    h.run_steps(frames);
    h.input_mut().events.push(button(to, false));
    h.step();
}

#[test]
fn a_drag_at_the_edge_moves_the_page_and_its_lines_get_the_note() {
    let mut h = page(&(added("one") + &added("two")), false);
    let line = h.get_by_label("Add note on one:2").rect().center();
    drag(&mut h, line, egui::pos2(line.x, 595.0), 12);
    let scrolled = h.state().stack.offset;
    assert!(scrolled > 40.0, "{scrolled}");
    h.run_steps(2);
    assert!(h.query_by_label_contains("one:2-").is_some());
    // Its note stays open however far its lines are.
    scroll(&mut h, 1e6);
    h.run_steps(3);
    let section = h.state().stack.sections[0].view.as_ref().unwrap();
    assert!(section.held());
}

#[test]
fn text_far_from_the_view_is_let_go_and_its_marks_stay() {
    let long = "x".repeat(1024 * 1024);
    let patch: String = (0..24)
        .map(|n| {
            A.replace("one", &format!("n{n:02}"))
                .replace("+another", &format!("+{long}"))
        })
        .collect();
    let mut stack = Stack::of(&patch);
    stack.fold_all(true);
    stack.sections[23].view.as_mut().unwrap().mark((true, true));
    let before = stack.text().len();
    let mut h = window(stack);
    h.run_steps(3);
    // All of them are in view, folded as they are.
    assert_eq!(h.state().stack.text().len(), before);
    h.state_mut().stack.tidy(&(0..2), 0);
    let stack = &h.state().stack;
    assert!((1024 * 1024..=TEXT).contains(&stack.text().len()));
    assert!(stack.sections[0].read() && !stack.sections[23].read());
    assert_eq!(stack.viewed, [23].into());
    assert!(stack.folded.contains(&23) && stack.sections[23].height.is_some());
    // The mark is for that text only.
    let read = |name: &str| {
        let text = patch.lines().skip(23 * 8).map(|line| format!("{line}\n"));
        let text = text.collect::<String>().replace("+changed n23", name);
        let view = Box::new(DiffView::section(text, "n23"));
        let truncated = false;
        Ok(Read { view, truncated })
    };
    let stack = &mut h.state_mut().stack;
    stack.take(23, read("+changed n23"));
    assert_eq!(stack.viewed, [23].into());
    stack.tidy(&(0..2), 0);
    assert!(!stack.sections[23].read());
    stack.take(23, read("+changed again"));
    assert!(stack.viewed.is_empty());
    stack.viewed.insert(23);
    stack.take(23, Err(io::Error::other("gone")));
    assert!(stack.viewed.is_empty());
}

#[test]
fn the_change_last_gone_to_is_the_same_one_after_lines_above_it_changed() {
    let patch = |above: &str, now: &str| {
        let same: String = (1..20).map(|n| format!(" line {n}\n")).collect();
        let count = 21 + above.lines().count();
        format!(
            "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,21 +1,{count} @@\n{above}{same}-old\n+{now}\n end\n"
        )
    };
    let read = |text: String| {
        let view = Box::new(DiffView::section(text, "f"));
        let truncated = false;
        Ok(Read { view, truncated })
    };
    let mut stack = Stack::of(&patch("", "new"));
    let change = patch("", "new").lines().position(|line| line == "-old");
    stack.at = change.map(|line| (0, line));
    // Also when the change itself is another one, as after an edit of it.
    for (above, now) in [("+one\n+two\n", "new"), ("+one\n", "newer")] {
        let text = patch(above, now);
        let change = text.lines().position(|line| line == "-old");
        stack.take(0, read(text));
        let at = stack.at.unwrap().1;
        assert_eq!(Some(at), change, "{now}");
    }
}

/// Two files with conflicts, one of them settled for this side.
fn conflicts() -> (tempfile::TempDir, PathBuf) {
    let (tmp, path) = repo();
    let write = |text: &str| {
        for name in ["f00", "f02"] {
            fs::write(path.join(name), text).unwrap();
        }
    };
    git(&path, &["checkout", "-q", "."]);
    git(&path, &["clean", "-qfd"]);
    git(&path, &["switch", "-qc", "other"]);
    write("their line\n");
    git(&path, &["commit", "-qam", "theirs"]);
    git(&path, &["switch", "-q", "main"]);
    write("ours\n");
    git(&path, &["commit", "-qam", "ours"]);
    git(&path, &["read-tree", "-m", "main~", "main", "other"]);
    let both = "<<<<<<<\nours\n=======\ntheir line\n>>>>>>>\n";
    fs::write(path.join("f02"), both).unwrap();
    (tmp, path)
}

#[test]
fn a_mark_goes_with_a_change_that_the_patch_does_not_show() {
    let (_tmp, path) = conflicts();
    let write = |name: &str, bytes: &[u8]| fs::write(path.join(name), bytes).unwrap();
    write("picture", b"a\0b");
    write("text", b"text\n");
    let mut h = window(Stack::new(&path, listed(&path)));
    finish(&mut h, |_| {});
    for name in ["f00", "picture", "text"] {
        click(&mut h, &format!("Mark {name} as viewed"));
    }
    assert_eq!(h.state().stack.viewed, [0, 2, 3].into());
    // Settled for the other side, of which the patch says as little as before.
    write("f00", b"their line\n");
    write("picture", b"a\0bc");
    write("text", b"text\n");
    h.state_mut().stack.refresh(listed(&path));
    finish(&mut h, |_| {});
    assert_eq!(h.state().stack.viewed, [3].into());
}

#[test]
fn a_header_and_the_tree_count_the_lines_of_a_conflict_alike() {
    let (_tmp, path) = conflicts();
    let mut h = window(Stack::new(&path, listed(&path)));
    finish(&mut h, |_| {});
    let stack = &h.state().stack;
    let header = &stack.sections[1].view.as_ref().unwrap().files[0];
    let tree = &stack.files[1];
    assert_eq!((&*tree.1, tree.2, tree.3), ("f02", 4, 0));
    assert_eq!((header.2, header.3), (4, 0));
}

/// Side by side, drags over the two line numbers of the first of three files, and on to `down`.
fn drag_split(down: Option<f32>) -> Window {
    let mut h = page(&format!("{A}{}{}", added("two"), added("three")), true);
    let line = |n| h.get_by_label(&format!("Add note on one:{n}")).rect();
    let (from, mut to) = (line(1).center(), line(2).center());
    to.y = down.unwrap_or(to.y);
    drag(&mut h, from, to, 12);
    h
}

#[test]
fn a_drag_side_by_side_does_not_move_the_page_at_the_end_of_a_file() {
    let mut h = drag_split(None);
    assert_eq!(h.state().stack.offset, 0.0);
    h.run_steps(2);
    h.get_by_label("one:1-2");
}

#[test]
fn a_drag_side_by_side_moves_the_page_at_its_edge_and_keeps_its_lines() {
    let mut h = drag_split(Some(595.0));
    assert!(h.state().stack.offset > 40.0);
    // The file is out of view by now.
    h.run_steps(2);
    h.get_by_label("one:1-2");
}

/// The same with lines that are wrapped.
fn long(name: &str) -> String {
    added(name).replace("\n+", &(" and more".repeat(40) + "\n+"))
}

#[test]
fn another_layout_keeps_the_line_at_the_top() {
    let mut h = page(&(long("one") + &long("two")), false);
    scroll(&mut h, 300.0);
    let line = top_line(&h);
    assert!(line.starts_with("+one"), "{line}");
    for (wrap, split) in [(true, false), (false, false), (false, true), (true, false)] {
        crate::diff::set_wrap(&h.ctx, wrap);
        h.state_mut().stack.split = split;
        h.run_steps(3);
        assert_eq!(top_line(&h), line, "{wrap} {split}");
    }
}

/// Another size and line height of the text, as the settings have them.
fn set_text(h: &Window, size: f32, line_height: f32) {
    let settings = Settings {
        editor_font_size: size,
        editor_line_height: line_height,
        ..Default::default()
    };
    crate::editor_text::share(&h.ctx, &settings);
}

#[test]
fn another_text_size_keeps_the_line_at_the_top() {
    let patch = long("one") + &added("two") + &long("three") + &added("four");
    for (wrap, split, tree) in [
        (false, false, false),
        (true, false, true),
        (false, true, false),
        (false, true, true),
    ] {
        let mut h = page(&patch, split);
        crate::diff::set_wrap(&h.ctx, wrap);
        if tree {
            show_tree(&mut h);
        }
        h.state_mut().stack.fold(0, true);
        // Right below its header, and with the next file in view.
        for down in [28.0, 700.0] {
            assert!(h.state_mut().stack.reveal("two"));
            h.run_steps(3);
            scroll(&mut h, down);
            h.run_steps(2);
            let line = top_line(&h);
            for (size, line_height) in [(32.0, 2.0), (8.0, 1.0), (13.0, 1.6), (13.0, 1.0)] {
                for away in [false, true] {
                    h.state_mut().away = away;
                    h.run_steps(2);
                    set_text(&h, size, line_height);
                    h.run_steps(2);
                    h.state_mut().away = false;
                    h.run_steps(3);
                    let about = format!("{size} {line_height} {away} {wrap} {split} {down}");
                    assert_eq!(top_line(&h), line, "{about}");
                    set_text(&h, 13.0, 1.0);
                    h.run_steps(3);
                    assert_eq!(top_line(&h), line, "and back: {about}");
                }
            }
        }
    }
}

#[test]
fn another_text_size_keeps_the_line_while_more_files_are_read() {
    let (_tmp, path) = repo();
    let mut h = window(Stack::new(&path, listed(&path)));
    assert!(h.state_mut().stack.reveal("f20"));
    finish(&mut h, |_| {});
    scroll(&mut h, 200.0);
    let line = top_line(&h);
    assert!(line.starts_with("+f20 line"), "{line}");
    let before = read(&h);
    for size in [30.0, 8.0, 13.0] {
        set_text(&h, size, 1.0);
        finish(&mut h, |h| assert_eq!(top_line(h), line, "{size}"));
    }
    assert!(read(&h) > before);
    // The page is made anew after another one, whose files come first again.
    let stack = Stack::new(&path, listed(&path));
    let left = std::mem::replace(&mut h.state_mut().stack, stack);
    drop(left);
    set_text(&h, 26.0, 1.0);
    finish(&mut h, |_| {});
    assert_eq!(top_line(&h), line);
}

#[test]
fn a_file_above_the_view_has_another_height_in_another_layout() {
    let mut h = page(&(long("one") + &long("two") + &long("three")), false);
    for change in [
        |h: &Window| crate::diff::set_wrap(&h.ctx, true),
        |h: &Window| set_text(h, 24.0, 1.5),
    ] {
        assert!(h.state_mut().stack.reveal("two"));
        h.run_steps(3);
        change(&h);
        h.run_steps(3);
        let top = header(&h, "two");
        scroll(&mut h, -100.0);
        let now = header(&h, "two");
        assert!((now - top - 100.0).abs() < 1.5, "{top} to {now}");
    }
}

#[test]
fn the_line_at_the_top_stays_when_its_file_changes_above_it() {
    let (_tmp, path) = repo();
    let mut h = window(Stack::new(&path, listed(&path)));
    assert!(h.state_mut().stack.reveal("f20"));
    finish(&mut h, |_| {});
    scroll(&mut h, 200.0);
    let line = top_line(&h);
    assert!(line.starts_with("+f20 line"), "{line}");
    let text = lines("new", 5) + &lines("f20", 30);
    fs::write(path.join("f20"), text).unwrap();
    h.state_mut().stack.refresh(listed(&path));
    finish(&mut h, |h| assert_eq!(top_line(h), line));
    let view = h.state().stack.sections[20].view.as_ref().unwrap();
    assert!(view.text.contains("+new line 5\n"));
}

fn copied(h: &mut Window) -> Option<String> {
    h.input_mut().events.push(Event::Copy);
    h.step();
    let commands = &h.output().platform_output.commands;
    commands.iter().find_map(|command| match command {
        egui::OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    })
}

#[test]
fn selected_text_stays_when_a_file_is_added_above_it() {
    let (_tmp, path) = repo();
    let mut h = window(Stack::new(&path, listed(&path)));
    finish(&mut h, |_| {});
    let line = h.get_by_label_contains("+f00 line 1\n").rect();
    let from = egui::pos2(line.left() + 1.0, line.center().y);
    drag(&mut h, from, from + vec2(60.0, 30.0), 1);
    let text = copied(&mut h).expect("some lines are selected");
    fs::write(path.join("above"), "new\n").unwrap();
    h.state_mut().stack.refresh(listed(&path));
    finish(&mut h, |_| {});
    h.get_by_label("Mark above as viewed");
    assert_eq!(copied(&mut h), Some(text));
}

#[test]
fn selected_text_can_still_be_copied_after_it_was_scrolled_away() {
    let mut h = page(&(added("one") + &added("two")), false);
    let line = h.get_by_label_contains("+one 01\n").rect();
    let row = line.height() / 64.0;
    let at = |n: f32| egui::pos2(line.left() + 1.0, line.top() + (n + 0.5) * row);
    drag(&mut h, at(4.0), at(6.0), 1);
    let text = copied(&mut h).expect("two lines are selected");
    assert!(text.starts_with("+one 01\n+one 02"), "{text}");
    scroll(&mut h, 1e6);
    h.run_steps(3);
    assert!(
        h.query_by_label("Mark one as viewed")
            .is_none_or(|header| header.rect().left() < 0.0)
    );
    assert_eq!(copied(&mut h), Some(text));
}

/// The setting that shows the tree from the start.
fn show_tree(h: &mut Window) {
    let settings = Settings {
        diff_tree_visible: true,
        ..Settings::default()
    };
    begin_frame(&h.ctx, &settings);
    h.run_steps(3);
}

#[test]
fn split_marking_folds_both_sides_and_tree_navigation_keeps_the_check() {
    let mut h = page(&format!("{A}{B}"), true);
    visible(&h, "one", true);
    visible(&h, "two", true);
    click(&mut h, "Mark one as viewed");
    visible(&h, "one", false);
    visible(&h, "two", true);
    h.get_by_label("Expand one");
    h.get_by_label("Unmark one as viewed");
    click(&mut h, "Show file tree");
    click(&mut h, "✔ one  +2 −1");
    visible(&h, "one", true);
    h.get_by_label("Unmark one as viewed");
    click(&mut h, "Collapse one");
    visible(&h, "one", false);
    click(&mut h, "Unmark one as viewed");
    visible(&h, "one", true);
    click(&mut h, "Mark two as viewed");
    visible(&h, "one", true);
    visible(&h, "two", false);
    click(&mut h, "Expand two");
    visible(&h, "two", true);
    h.get_by_label("Unmark two as viewed");
}

#[test]
fn a_long_section_list_still_routes_overlay_clicks_to_the_right_files() {
    let text = (0..32)
        .map(|i| A.replace("one", &format!("part{i:02}")))
        .collect::<String>();
    let mut h = page(&text, true);
    click(&mut h, "Mark part00 as viewed");
    click(&mut h, "Show file tree");
    let row = h.get_by_label("part12  +2 −1").rect();
    assert!(
        h.ctx.screen_rect().contains(row.center()),
        "tree row {row:?}"
    );
    click(&mut h, "part12  +2 −1");
    assert_eq!(h.state().stack.at, Some((12, 0)));
    h.get_by_label("Mark part12 as viewed");
    assert!(h.state_mut().stack.reveal("part23"));
    h.run_steps(4);
    click(&mut h, "Mark part23 as viewed");
    assert_eq!(h.state().stack.viewed, [0, 23].into());
    assert!(h.state().stack.folded.contains(&23));
    visible(&h, "part23", false);
}

#[test]
fn repeated_filenames_in_different_directories_have_separate_paths_and_checks() {
    let source = A.replace("one", "src/shared.rs");
    let tests = A.replace("one", "tests/shared.rs");
    let mut h = page(&format!("{source}{tests}"), true);
    click(&mut h, "Mark tests/shared.rs as viewed");
    visible(&h, "src/shared.rs", true);
    visible(&h, "tests/shared.rs", false);
    click(&mut h, "Show file tree");
    h.get_by_label("src/shared.rs  +2 −1");
    click(&mut h, "✔ tests/shared.rs  +2 −1");
    visible(&h, "tests/shared.rs", true);
    h.get_by_label("Unmark tests/shared.rs as viewed");
}

#[test]
fn f7_opens_the_next_section_after_rows_above_it_were_removed() {
    let mut h = page(&format!("{A}{B}{C}"), true);
    click(&mut h, "Mark two as viewed");
    click(&mut h, "Mark one as viewed");
    press(&mut h, Modifiers::NONE);
    visible(&h, "one", true);
    visible(&h, "two", false);
    click(&mut h, "Collapse one");
    press(&mut h, Modifiers::NONE);
    visible(&h, "one", false);
    visible(&h, "two", true);
    h.get_by_label("Unmark two as viewed");
    assert_eq!(h.state().stack.at, Some((1, 5)));
}

#[test]
fn folder_visibility_and_bulk_fold_are_window_choices_not_review_marks() {
    let patch = format!("{}{MIXED}", SPACE.replace("demo.rs", "first.rs"));
    for split in [false, true] {
        let mut h = page(&patch, split);
        assert!(h.query_by_label("demo.rs  +4 −4").is_none());
        click(&mut h, "Show file tree");
        click(&mut h, "Mark first.rs as viewed");
        click(&mut h, "demo.rs  +4 −4");
        let selected = h.state().stack.at;
        assert_eq!(selected, Some((1, 0)));
        click(&mut h, "Hide file tree");
        click(&mut h, "Whitespace Off");
        click(&mut h, "Collapse All");
        assert_eq!(h.state().stack.folded.len(), 2);
        assert_eq!(h.state().stack.viewed, [0].into());
        assert_eq!(h.state().stack.at, selected);
        click(&mut h, "Show file tree");
        click(&mut h, "demo.rs  +4 −4");
        assert_eq!(h.state().stack.folded, [0].into());
        assert_eq!(h.state().stack.viewed, [0].into());
        // A newly mounted patch inherits the window choices only.
        h.state_mut().stack = Stack::of(&patch);
        h.run_steps(3);
        assert_eq!(h.state().stack.folded.len(), 2);
        assert!(h.state().stack.viewed.is_empty());
        h.get_by_label("Hide file tree");
        click(&mut h, "Expand All");
        assert!(h.state().stack.folded.is_empty());
    }
    let mut h = page(&patch, false);
    show_tree(&mut h);
    h.get_by_label("Hide file tree");
    h.get_by_label("first.rs  +1 −1");
    assert!(h.state().stack.folded.is_empty() && h.state().stack.viewed.is_empty());
}

#[test]
fn collapsing_a_folder_only_hides_its_tree_rows_and_never_a_similarly_named_sibling() {
    let text = ["src/main.rs", "src/ui/main.rs", "src.rs", "src2/main.rs"]
        .map(|path| SPACE.replace("demo.rs", path))
        .join("");
    let mut h = page(&text, true);
    // It adds nothing to a name that tells the action.
    crate::fold_words::install(&h.ctx);
    show_tree(&mut h);
    click(&mut h, "Mark src/ui/main.rs as viewed");
    click(&mut h, "src2/main.rs  +1 −1");
    let selected = h.state().stack.at;
    let viewed = h.state().stack.viewed.clone();
    let folded = h.state().stack.folded.clone();
    click(&mut h, "Collapse folder src/ui");
    click(&mut h, "Collapse folder src");
    assert!(h.query_by_label("src/main.rs  +1 −1").is_none());
    h.get_by_label("src.rs  +1 −1");
    h.get_by_label("src2/main.rs  +1 −1");
    h.get_by_label("Mark src/main.rs as viewed");
    click(&mut h, "Hide file tree");
    click(&mut h, "Show file tree");
    click(&mut h, "Expand folder src");
    h.get_by_label("Expand folder src/ui");
    assert_eq!(h.state().stack.at, selected);
    assert_eq!(h.state().stack.viewed, viewed);
    assert_eq!(h.state().stack.folded, folded);
    click(&mut h, "Expand folder src/ui");
    click(&mut h, "✔ src/ui/main.rs  +1 −1");
    h.get_by_label("Collapse src/ui/main.rs");
    assert_eq!(h.state().stack.viewed, viewed);
}

#[test]
fn another_comparison_of_the_checkout_starts_with_its_folders_open() {
    let mut old = Stack::of(MIXED);
    old.tree.closed.insert("src".to_owned());
    let mut new = Stack::of(MIXED);
    new.follow(old);
    assert!(new.tree.closed.is_empty());
}

mod find;
