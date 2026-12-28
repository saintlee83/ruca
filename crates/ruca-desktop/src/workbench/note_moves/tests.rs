use super::*;
use crate::{configure_style, sidebar::Prompt};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use std::fs;

type Window = Harness<'static, Desktop>;

/// The explorer of a project with these files.
fn window(root: &Path, files: &[(&str, &[u8])]) -> io::Result<(Window, PathBuf)> {
    let dir = root.join("project");
    fs::create_dir(&dir)?;
    for (name, bytes) in files {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, bytes)?;
    }
    let store = crate::Store::new(root.join("profile"));
    store.add(&dir)?;
    let mut app = Desktop::new(store)?;
    app.right_sidebar_open = true;
    app.activity = crate::right_sidebar::Activity::Explorer;
    app.settings.autosave = false;
    let mut h = Harness::builder()
        .with_size(vec2(1280., 800.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    h.run_steps(3);
    crate::tests::tree_read(&mut h);
    // As a click on a row does. A dialog must leave it so.
    h.state_mut().tree_keys = true;
    let dir = h.state().workspace.clone().unwrap();
    Ok((h, dir))
}

/// Goes on until nothing is looked for or written any more, or a question is there.
fn settle(h: &mut Window) {
    let until = Instant::now() + Duration::from_secs(90);
    loop {
        h.run_steps(1);
        let own = &h.state().note_moves;
        match &own.state {
            State::Idle if own.steps.is_empty() => break,
            State::Asking(.., View::Dialog | View::Notice) => break,
            _ => assert!(Instant::now() < until, "the links were never settled"),
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    h.run_steps(2);
}

fn moves(h: &mut Window, prompt: impl FnOnce(PathBuf) -> Prompt) -> io::Result<()> {
    let workspace = h.state().workspace.clone().unwrap();
    h.state_mut().change_entry(prompt(workspace))
}

fn rename(h: &mut Window, path: &str, name: &str) -> io::Result<()> {
    moves(h, |workspace| Prompt::Rename {
        workspace,
        path: path.into(),
        name: name.into(),
    })?;
    settle(h);
    Ok(())
}

fn click(h: &mut Window, label: &str) {
    let at = h.get_by_label(label).rect().center();
    h.input_mut().events.push(Event::PointerMoved(at));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.step();
    }
}

fn answer(h: &mut Window, label: &str) {
    click(h, label);
    settle(h);
}

/// Command-Z as it is, and with Shift for Redo.
fn step(h: &mut Window, held: Modifiers) {
    h.key_press_modifiers(Modifiers::COMMAND | held, Key::Z);
    settle(h);
    assert_eq!(h.state().error, None);
}

fn asked(h: &Window) -> bool {
    matches!(h.state().note_moves.state, State::Asking(..))
}

/// A line about a file as the dialog has it, with the separators of the system.
fn line(path: &str, said: &str) -> String {
    format!(
        "{}: {said}",
        path.replace('/', std::path::MAIN_SEPARATOR_STR)
    )
}

fn text(dir: &Path, name: &str) -> String {
    String::from_utf8(fs::read(dir.join(name)).unwrap()).unwrap()
}

fn utf16(text: &str) -> Vec<u8> {
    let text = format!("\u{feff}{text}");
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

#[test]
fn no_file_changes_without_a_yes_to_its_name() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let files: [(&str, &[u8]); 5] = [
        ("Old.md", b"# Old\n"),
        ("start.md", b"[[Old]] [[Old#A|x]]\n"),
        ("docs/other.md", b"[[old]]\n"),
        ("none.md", b"`[[Old]]`\n"),
        ("plain.txt", b"[[Old]]\n"),
    ];
    let (mut h, dir) = window(temp.path(), &files)?;
    let same = |h: &Window| {
        for (name, bytes) in &files[1..] {
            assert_eq!(fs::read(dir.join(name)).unwrap(), *bytes, "{name}");
        }
        assert!(!asked(h));
        assert!(h.query_by_label("Leave them").is_none());
    };
    rename(&mut h, "Old.md", "New.md")?;
    for said in [
        "Update 3 links in 2 files?",
        "Old.md is New.md now.",
        "start.md: 2 links",
        &line("docs/other.md", "1 link"),
    ] {
        h.get_by_label(said);
    }
    assert!(h.query_by_label_contains("none.md:").is_none());
    answer(&mut h, "Leave them");
    same(&h);
    // They lead nowhere already, and then to the note again.
    rename(&mut h, "New.md", "Newer.md")?;
    same(&h);
    rename(&mut h, "Newer.md", "Old.md")?;
    same(&h);
    for key in [Key::Enter, Key::Escape] {
        rename(&mut h, "Old.md", "New.md")?;
        assert!(asked(&h));
        h.key_press(key);
        settle(&mut h);
        same(&h);
        step(&mut h, Modifiers::NONE);
        same(&h);
        assert!(dir.join("Old.md").exists());
    }
    // Not Ruca's: Git or an agent can have changed the links as well.
    fs::rename(dir.join("Old.md"), dir.join("New.md"))?;
    let ctx = h.ctx.clone();
    h.state_mut().read_again(&ctx);
    h.run_steps(5);
    same(&h);
    // A file that is no note is not looked for.
    rename(&mut h, "plain.txt", "plainer.txt")?;
    assert!(!asked(&h));
    Ok(())
}

#[test]
fn undo_in_the_explorer_takes_the_links_back_with_the_note() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let text = "# 시작\r\n[[Old]] [[old#A|x]]\r\n";
    let [marked, wide] = [format!("\u{feff}{text}").into_bytes(), utf16(text)];
    let files: [(&str, &[u8]); 4] = [
        ("Old.md", b"[[Old]] links to itself"),
        ("marked.md", &marked),
        ("wide.md", &wide),
        ("table.md", b"|a|\n|-|\n|[[Old\\|x]]|"),
    ];
    let (mut h, dir) = window(temp.path(), &files)?;
    let bytes = |name: &str| fs::read(dir.join(name)).unwrap();
    rename(&mut h, "Old.md", "New.md")?;
    h.get_by_label("Update 6 links in 4 files?");
    answer(&mut h, "Update links");
    let after = "# 시작\r\n[[New]] [[New#A|x]]\r\n";
    let new = |h: &Window| {
        assert_eq!(bytes("New.md"), b"[[New]] links to itself");
        assert_eq!(bytes("marked.md"), format!("\u{feff}{after}").into_bytes());
        assert_eq!(bytes("wide.md"), utf16(after));
        assert_eq!(bytes("table.md"), b"|a|\n|-|\n|[[New\\|x]]|");
        assert!(!asked(h));
    };
    let old = |h: &Window| {
        for (name, was) in &files {
            assert_eq!(bytes(name), *was, "{name}");
        }
        assert!(!dir.join("New.md").exists());
        assert!(!asked(h), "it was agreed to with the move");
    };
    new(&h);
    h.get_by_label("Updated 6 links in 4 files");
    for _ in 0..2 {
        step(&mut h, Modifiers::NONE);
        old(&h);
        assert!(
            h.query_by_label("Undo").is_none(),
            "nothing is left to undo"
        );
        step(&mut h, Modifiers::SHIFT);
        new(&h);
    }

    // A link written since was not agreed to, also in a file with others.
    fs::write(dir.join("since.md"), "[[New]]")?;
    fs::write(dir.join("table.md"), "|a|\n|-|\n|[[New\\|x]]|\n\n[[New]]")?;
    step(&mut h, Modifiers::NONE);
    h.get_by_label("Update 2 links in 2 files?");
    h.get_by_label("since.md: 1 link");
    h.get_by_label("table.md: 1 link");
    answer(&mut h, "Leave them");
    assert_eq!(bytes("since.md"), b"[[New]]");
    assert_eq!(bytes("marked.md"), marked);
    assert_eq!(bytes("table.md"), b"|a|\n|-|\n|[[Old\\|x]]|\n\n[[New]]");
    Ok(())
}

#[test]
fn the_notice_takes_back_the_links_alone() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let files: [(&str, &[u8]); 3] = [
        ("Old.md", b""),
        ("a.md", b"[[Old]]\n[[old.md]]\n"),
        ("b.md", b"[[Old]]\n"),
    ];
    let (mut h, dir) = window(temp.path(), &files)?;
    rename(&mut h, "Old.md", "New.md")?;
    answer(&mut h, "Update links");
    assert_eq!(text(&dir, "a.md"), "[[New]]\n[[New.md]]\n");
    // What was written since stays, also when a folder moved.
    fs::write(dir.join("a.md"), "Since. [[New]]\n[[New.md]] [[New#x]]\n")?;
    // The notice moves once it was measured.
    h.run_steps(2);
    answer(&mut h, "Undo");
    let said = toast::said(&h.ctx);
    let back = "Since. [[Old]]\n[[old.md]] [[New#x]]\n";
    assert_eq!(text(&dir, "a.md"), back, "{said:?}");
    assert_eq!(text(&dir, "b.md"), "[[Old]]\n");
    assert!(dir.join("New.md").exists());
    // They lead to the note again when that goes back, all but the one written since.
    step(&mut h, Modifiers::NONE);
    h.get_by_label("a.md: 1 link");
    answer(&mut h, "Leave them");
    assert_eq!(text(&dir, "b.md"), "[[Old]]\n");
    Ok(())
}

#[test]
fn what_cannot_be_changed_is_named_and_left() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let files: [(&str, &[u8]); 6] = [
        ("Old.md", b""),
        ("start.md", b"[[Old]]"),
        ("changes.md", b"[[Old]]"),
        ("goes.md", b"[[Old]]"),
        ("locked.md", b"[[Old]]"),
        ("broken.md", b"[[Old]] \xff\xfe\xff"),
    ];
    let (mut h, dir) = window(temp.path(), &files)?;
    let lock = |locked: bool| {
        let path = dir.join("locked.md");
        let mut allowed = fs::metadata(&path).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        allowed.set_readonly(locked);
        fs::set_permissions(path, allowed).unwrap();
    };
    lock(true);
    let outside = temp.path().join("outside.md");
    fs::write(&outside, "[[Old]]")?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, dir.join("linked.md"))?;
    rename(&mut h, "Old.md", "New.md")?;
    h.get_by_label("Update 3 links in 3 files?");
    h.get_by_label("These files stay as they are:");
    h.get_by_label("locked.md: It is read-only.");
    h.get_by_label_contains("broken.md: ");
    assert!(h.query_by_label_contains("linked.md: ").is_none());
    // Another program was at them while the question stood there.
    fs::write(dir.join("changes.md"), "[[Old]] and more")?;
    fs::remove_file(dir.join("goes.md"))?;
    answer(&mut h, "Update links");
    lock(false);
    assert_eq!(text(&dir, "start.md"), "[[New]]");
    assert_eq!(text(&dir, "changes.md"), "[[Old]] and more");
    assert_eq!(text(&dir, "locked.md"), "[[Old]]");
    assert!(!dir.join("goes.md").exists());
    assert_eq!(fs::read_to_string(&outside)?, "[[Old]]");
    let said = toast::said(&h.ctx);
    assert!(
        said.contains(&"Updated 1 link in 1 file".to_owned()),
        "{said:?}"
    );
    let left = said.iter().find(|said| said.contains("stay as they are"));
    let left = left.unwrap_or_else(|| panic!("{said:?}"));
    assert!(left.contains("changes.md: It changed meanwhile."), "{left}");
    assert!(left.contains("goes.md: "), "{left}");
    Ok(())
}

#[test]
fn a_repository_of_its_own_keeps_its_links() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let files: [(&str, &[u8]); 6] = [
        ("Old.md", b""),
        ("start.md", b"[[Old]]"),
        ("sub/.git", b"gitdir: ../.git/modules/sub"),
        // Opened by itself, this one leads to the note beside it.
        ("sub/in/start.md", b"[[Old]]"),
        ("sub/Old.md", b""),
        ("sub/more.md", b"[[sub/Old]]"),
    ];
    let (mut h, dir) = window(temp.path(), &files)?;
    rename(&mut h, "Old.md", "New.md")?;
    h.get_by_label("Update 1 link in 1 file?");
    let said = "It is in a Git repository of its own.";
    h.get_by_label(&line("sub/in/start.md", said));
    answer(&mut h, "Update links");
    assert_eq!(text(&dir, "start.md"), "[[New]]");
    assert_eq!(text(&dir, "sub/in/start.md"), "[[Old]]");
    // What moves in it, or with it, is its own.
    rename(&mut h, "sub/Old.md", "Older.md")?;
    h.get_by_label("Update 2 links in 2 files?");
    answer(&mut h, "Update links");
    assert_eq!(text(&dir, "sub/in/start.md"), "[[Older]]");
    rename(&mut h, "sub", "part")?;
    h.get_by_label("Update 1 link in 1 file?");
    answer(&mut h, "Update links");
    assert_eq!(text(&dir, "part/more.md"), "[[part/Older]]");
    Ok(())
}

#[test]
fn unsaved_edits_get_the_links_and_stay_unsaved() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let files: [(&str, &[u8]); 3] = [
        ("Old.md", b""),
        ("draft.md", b"on disk [[Old]]"),
        ("open.md", b"[[Old]]"),
    ];
    let (mut h, dir) = window(temp.path(), &files)?;
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.preview("open.md".into())?;
    explorer.preview("draft.md".into())?;
    let draft = |h: &mut Window| {
        let documents = &mut h.state_mut().explorer.as_mut().unwrap().documents;
        let at = documents
            .iter()
            .position(|doc| doc.path.ends_with("draft.md"));
        at.unwrap()
    };
    let at = draft(&mut h);
    let set = |h: &mut Window, text: &str| {
        h.state_mut().explorer.as_mut().unwrap().documents[at].text = text.into();
    };
    set(&mut h, "mine [[Old]] [[Old|x]]");
    assert!(h.state().edited_at.is_none());
    rename(&mut h, "Old.md", "New.md")?;
    h.get_by_label("Update 3 links in 2 files?");
    h.get_by_label("draft.md: 2 links, in your unsaved edits");
    h.get_by_label("Unsaved edits change in the editor. Save them to keep the links.");
    answer(&mut h, "Update links");
    crate::tests::tree_read(&mut h);
    let documents = &h.state().explorer.as_ref().unwrap().documents;
    assert_eq!(documents[at].text, "mine [[New]] [[New|x]]");
    assert!(documents[at].dirty());
    assert!(h.state().edited_at.is_some(), "for the autosave");
    let open = documents.iter().find(|doc| doc.path.ends_with("open.md"));
    let open = open.unwrap();
    assert_eq!((open.text.as_str(), open.dirty()), ("[[New]]", false));
    assert_eq!(text(&dir, "draft.md"), "on disk [[Old]]");
    assert_eq!(text(&dir, "open.md"), "[[New]]");

    step(&mut h, Modifiers::NONE);
    let documents = &h.state().explorer.as_ref().unwrap().documents;
    assert_eq!(documents[at].text, "mine [[Old]] [[Old|x]]");

    // Typed on while the question stood there.
    rename(&mut h, "Old.md", "New.md")?;
    set(&mut h, "newer [[Old]]");
    answer(&mut h, "Update links");
    let documents = &h.state().explorer.as_ref().unwrap().documents;
    assert_eq!(documents[at].text, "newer [[Old]]");
    let said = toast::said(&h.ctx);
    let left = said
        .iter()
        .any(|said| said.contains("draft.md: It was edited meanwhile."));
    assert!(left, "{said:?}");
    Ok(())
}

#[test]
fn what_moves_together_is_asked_about_once() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let files: [(&str, &[u8]); 5] = [
        ("docs/A.md", b"[[docs/B]]"),
        ("docs/B.md", b""),
        ("One.md", b""),
        ("in/none", b""),
        ("start.md", b"[[docs/A#x|a]] [[A]] [[One]]"),
    ];
    let (mut h, dir) = window(temp.path(), &files)?;
    for (path, folder) in [("docs", "in"), ("One.md", "in")] {
        let folder = Path::new(folder);
        h.state_mut()
            .move_dragged(dir.clone(), path.into(), folder)?;
    }
    moves(&mut h, |workspace| Prompt::Rename {
        workspace,
        path: "in/One.md".into(),
        name: "Two.md".into(),
    })?;
    settle(&mut h);
    h.get_by_label("Update 3 links in 2 files?");
    h.get_by_label_contains("\nOne.md is ");
    h.get_by_label(&line("in/docs/A.md", "1 link"));
    answer(&mut h, "Update links");
    let moved = "[[in/docs/A#x|a]] [[A]] [[Two]]";
    assert_eq!(text(&dir, "start.md"), moved);
    assert_eq!(text(&dir, "in/docs/A.md"), "[[in/docs/B]]");
    // Undo goes back one by one.
    step(&mut h, Modifiers::NONE);
    assert_eq!(text(&dir, "start.md"), "[[in/docs/A#x|a]] [[A]] [[One]]");
    step(&mut h, Modifiers::NONE);
    step(&mut h, Modifiers::NONE);
    for (name, was) in files {
        assert_eq!(fs::read(dir.join(name))?, was, "{name}");
    }
    assert!(!asked(&h));
    Ok(())
}

#[test]
fn a_long_search_can_be_stopped_and_does_not_interrupt() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let files: [(&str, &[u8]); 2] = [("Old.md", b""), ("start.md", b"[[Old]]")];
    let (mut h, dir) = window(temp.path(), &files)?;
    let ctx = h.ctx.clone();
    // The search is under way for some time, until something is sent.
    let slow = |h: &mut Window, name: &str, to: &str| -> io::Result<_> {
        moves(h, |workspace| Prompt::Rename {
            workspace,
            path: name.into(),
            name: to.into(),
        })?;
        h.step();
        let (go_on, wait) = std::sync::mpsc::channel::<()>();
        let State::Looking(looking) = &mut h.state_mut().note_moves.state else {
            panic!("nothing is looked for");
        };
        let job = std::mem::replace(&mut looking.job, Job::start(&ctx, || Ok(Found::default())));
        looking.job = Job::start(&ctx, move || {
            let _ = wait.recv();
            job.settle(Duration::from_secs(60)).unwrap()
        });
        looking.since = Instant::now() - SOON;
        let stop = looking.stop.clone();
        h.run_steps(3);
        h.get_by_label("Looking for links to what you moved");
        Ok((go_on, stop))
    };
    let (_running, stopped) = slow(&mut h, "Old.md", "New.md")?;
    answer(&mut h, "Stop");
    assert!(stopped.load(Ordering::Relaxed));
    assert_eq!(search::notes(&dir, &stopped).next(), None);
    assert!(!asked(&h) && toast::said(&h.ctx).is_empty());
    rename(&mut h, "New.md", "Old.md")?;

    let (go_on, _) = slow(&mut h, "Old.md", "New.md")?;
    go_on.send(()).unwrap();
    settle(&mut h);
    assert!(
        h.query_by_label("Leave them").is_none(),
        "no dialog by itself"
    );
    h.get_by_label("Update 1 link in 1 file?");
    answer(&mut h, "Review…");
    assert_eq!(text(&dir, "start.md"), "[[Old]]");
    answer(&mut h, "Update links");
    assert_eq!(text(&dir, "start.md"), "[[New]]");

    // Another move ends the search, and both are looked for at once.
    let (_running, stopped) = slow(&mut h, "New.md", "Newer.md")?;
    rename(&mut h, "Newer.md", "Newest.md")?;
    assert!(stopped.load(Ordering::Relaxed));
    assert!(h.query_by_label("Stop").is_none());
    answer(&mut h, "Update links");
    assert_eq!(text(&dir, "start.md"), "[[Newest]]");
    Ok(())
}

#[test]
fn a_question_waits_for_its_workspace_and_an_answer_outlives_ruca() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let files: [(&str, &[u8]); 2] = [("Old.md", b""), ("start.md", b"[[Old]]")];
    let (mut h, dir) = window(temp.path(), &files)?;
    let other = temp.path().join("other");
    fs::create_dir(&other)?;
    fs::write(other.join("start.md"), "[[Old]]")?;
    rename(&mut h, "Old.md", "New.md")?;
    h.state_mut().select_workspace(other.clone());
    crate::tests::tree_read(&mut h);
    h.run_steps(3);
    assert!(h.query_by_label("Update links").is_none());
    // What is renamed there does not take its place.
    rename(&mut h, "start.md", "begin.md")?;
    fs::rename(other.join("begin.md"), other.join("start.md"))?;
    h.state_mut().select_workspace(dir.clone());
    crate::tests::tree_read(&mut h);
    settle(&mut h);
    answer(&mut h, "Review…");
    click(&mut h, "Update links");
    // Command-Q can come before the next frame.
    assert!(matches!(h.state().note_moves.state, State::Writing(_)));
    h.state().note_moves.finish();
    assert_eq!(text(&dir, "start.md"), "[[New]]");
    assert_eq!(fs::read_to_string(other.join("start.md"))?, "[[Old]]");
    Ok(())
}

#[test]
fn a_long_question_fits_a_small_window() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let folder = "회의록과 자료를 모아 둔 아주 긴 이름의 폴더/그 안에 있는 또 하나의 긴 폴더";
    let names: Vec<_> = (100..160)
        .rev()
        .map(|n| format!("{folder}/{n}번째 회의에서 나온 이야기를 적은 문서.md"))
        .collect();
    let mut files: Vec<(&str, &[u8])> = names
        .iter()
        .map(|name| (&**name, &b"[[Old]]"[..]))
        .collect();
    let broken: Vec<_> = (0..9).map(|n| format!("broken {n}.md")).collect();
    files.extend(broken.iter().map(|name| (&**name, &b"[[Old]] \xff"[..])));
    files.push(("Old.md", b""));
    let (mut h, dir) = window(temp.path(), &files)?;
    h.set_size(vec2(640., 400.));
    for n in 0..6 {
        moves(&mut h, |workspace| Prompt::Rename {
            workspace,
            path: if n == 0 {
                "Old.md".into()
            } else {
                format!("New {n}.md").into()
            },
            name: format!("New {}.md", n + 1),
        })?;
    }
    settle(&mut h);
    let State::Asking(question, ..) = &h.state().note_moves.state else {
        panic!("nothing is asked");
    };
    assert_eq!(question.files.len(), 60);
    assert!(question.files.is_sorted() && question.left.is_sorted());
    let button = h.get_by_label("Update links").rect();
    assert!(
        button.height() > 20. && button.bottom() < 400.,
        "{button:?}"
    );
    answer(&mut h, "Update links");
    assert_eq!(text(&dir, &names[0]), "[[New 6]]");
    Ok(())
}

#[test]
fn a_file_that_moves_while_links_are_written_is_followed() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let files: [(&str, &[u8]); 3] = [("Old.md", b""), ("in/none", b""), ("start.md", b"[[Old]]")];
    let (mut h, dir) = window(temp.path(), &files)?;
    rename(&mut h, "Old.md", "New.md")?;
    click(&mut h, "Update links");
    // It was written, but Ruca hears of it later.
    let ctx = h.ctx.clone();
    let (go_on, wait) = std::sync::mpsc::channel::<()>();
    let State::Writing(writing) = &mut h.state_mut().note_moves.state else {
        panic!("nothing is written");
    };
    let done = writing.job.settle(Duration::from_secs(60)).unwrap();
    writing.job = Job::start(&ctx, move || {
        let _ = wait.recv();
        done
    });
    h.run_steps(2);
    h.get_by_label("Updating…");
    h.state_mut()
        .move_dragged(dir.clone(), "start.md".into(), Path::new("in"))?;
    go_on.send(()).unwrap();
    settle(&mut h);
    assert_eq!(text(&dir, "in/start.md"), "[[New]]");
    step(&mut h, Modifiers::NONE);
    step(&mut h, Modifiers::NONE);
    assert!(!asked(&h));
    for (name, was) in files {
        assert_eq!(fs::read(dir.join(name))?, was, "{name}");
    }
    Ok(())
}
