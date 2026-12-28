use super::*;
use crate::{
    Desktop, Store, Tab, configure_style,
    explorer::Explorer,
    job::Job,
    right_sidebar::{Activity, RowAsk},
    sidebar::Prompt,
};
use eframe::egui;
use egui_kittest::{Harness, kittest::Queryable};
use std::{fs, process::Command, sync::mpsc};

type Window = Harness<'static, Desktop>;

/// Reads what is due now, but as a slow disk would: the answer comes once the sender is dropped.
fn hold(tree: &mut Explorer) -> mpsc::Sender<()> {
    assert!(tree.reading.is_none());
    tree.outdated = false;
    let due = std::mem::take(&mut tree.due);
    let listed = tree.reader().list(due);
    let (go, wait) = mpsc::channel();
    let ctx = egui::Context::default();
    let job = Job::start(&ctx, move || {
        let _ = wait.recv();
        Ok(listed)
    });
    tree.reading = Some((job, Instant::now()));
    go
}

fn names(tree: &Explorer) -> Vec<String> {
    let rows = tree.rows();
    let names = rows.iter().map(|row| row.path.display().to_string());
    names.map(|name| name.replace('\\', "/")).collect()
}

fn git(root: &Path, args: &[&str]) {
    let done = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output();
    assert!(done.is_ok_and(|out| out.status.success()), "git {args:?}");
}

/// A workspace with `docs/guide`, `src/main` and `notes`, and its tree.
fn tree(root: &Path) -> io::Result<Explorer> {
    for (folder, file) in [("docs", "guide"), ("src", "main")] {
        fs::create_dir(root.join(folder))?;
        fs::write(root.join(folder).join(file), "")?;
    }
    fs::write(root.join("notes"), "")?;
    let mut tree = Explorer::open(root)?;
    assert!(!tree.listed());
    tree.settle()?;
    assert_eq!(names(&tree), ["docs", "src", "notes"]);
    Ok(tree)
}

#[test]
fn a_late_answer_never_brings_back_what_ruca_changed_since() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let mut tree = tree(root)?;
    tree.toggle(Path::new("docs"));
    tree.settle()?;
    tree.refresh();
    let go = hold(&mut tree);
    // Each shows at once, though the folders were not read again.
    fs::remove_file(root.join("notes"))?;
    tree.removed([Path::new("notes")]);
    tree.rename(Path::new("src"), "lib")?;
    tree.move_into(Path::new("docs/guide"), Path::new(""))?;
    let now = ["docs", "lib", "guide"];
    assert_eq!(names(&tree), now);
    drop(go);
    let until = Instant::now() + Duration::from_secs(90);
    while !tree.settled() {
        assert!(Instant::now() < until, "the tree was never read");
        tree.poll(&egui::Context::default())?;
        assert_eq!(names(&tree), now);
    }
    assert_eq!(names(&tree), now);
    Ok(())
}

#[test]
fn one_read_at_a_time_and_the_last_wish_is_never_lost() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let mut tree = tree(root)?;
    let ctx = egui::Context::default();
    tree.toggle(Path::new("docs"));
    tree.toggle(Path::new("src"));
    let go = hold(&mut tree);
    let began = tree.reading.as_ref().unwrap().1;
    // A folder on its way shows as open, so that a second press closes it.
    assert!(tree.rows()[0].expanded && tree.rows()[0].opening);
    tree.toggle(Path::new("docs"));
    assert!(!tree.rows()[0].expanded);
    fs::write(root.join("src/late"), "")?;
    fs::write(root.join("new"), "")?;
    for _ in 0..3 {
        tree.refresh();
        tree.poll(&ctx)?;
    }
    assert_eq!(tree.reading.as_ref().unwrap().1, began);
    assert_eq!(names(&tree), ["docs", "src", "notes"]);
    drop(go);
    tree.settle()?;
    let now = ["docs", "src", "src/late", "src/main", "new", "notes"];
    assert_eq!(names(&tree), now);
    // One that had to end before a folder can move is done again.

    tree.toggle(Path::new("docs"));
    drop(hold(&mut tree));
    tree.end_read();
    assert!(tree.reading.is_none() && !tree.settled());
    assert_eq!(names(&tree), now);
    tree.settle()?;
    assert_eq!(names(&tree)[..2], ["docs", "docs/guide"]);
    tree.toggle(Path::new("docs"));
    // Closed and opened again before the first answer, it opens with what is there by then.
    tree.toggle(Path::new("docs"));
    let go = hold(&mut tree);
    tree.toggle(Path::new("docs"));
    fs::rename(root.join("docs/guide"), root.join("docs/renamed"))?;
    tree.toggle(Path::new("docs"));
    drop(go);
    tree.settle()?;
    assert_eq!(names(&tree)[..2], ["docs", "docs/renamed"]);
    Ok(())
}

#[test]
fn a_folder_that_is_gone_closes_and_one_that_cannot_be_read_says_so() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let mut tree = tree(root)?;
    tree.toggle(Path::new("docs"));
    tree.toggle(Path::new("src"));
    tree.settle()?;
    fs::remove_dir_all(root.join("docs"))?;
    fs::write(root.join("docs"), "a file now")?;
    tree.refresh();
    tree.settle()?;
    assert_eq!(names(&tree), ["src", "src/main", "docs", "notes"]);
    assert!(tree.failed.is_empty());
    // What only leads to a file stays closed without a word, and what was clicked says why.
    tree.reveal(Path::new("gone/file"));
    tree.settle()?;
    assert!(tree.failed.is_empty());
    tree.toggle(Path::new("gone"));
    assert!(tree.settle().is_err());
    assert!(tree.failed.contains_key(Path::new("gone")));
    // With the folder its message goes, also when that was in one that is gone.
    tree.refresh();
    tree.settle()?;
    assert!(tree.failed.is_empty());
    fs::create_dir_all(root.join("lib/deep/lost"))?;
    tree.toggle(Path::new("lib"));
    tree.toggle(Path::new("lib/deep"));
    tree.settle()?;
    fs::remove_dir(root.join("lib/deep/lost"))?;
    tree.toggle(Path::new("lib/deep/lost"));
    assert!(tree.settle().is_err() && !tree.failed.is_empty());
    fs::remove_dir_all(root.join("lib"))?;
    tree.refresh();
    tree.settle()?;
    assert!(tree.failed.is_empty(), "{:?}", tree.failed);
    // A worker that died does not leave a folder waiting forever.
    tree.toggle(Path::new("src"));
    tree.toggle(Path::new("src"));
    tree.reading = Some((
        Job::start(&egui::Context::default(), || panic!("died")),
        Instant::now(),
    ));
    tree.due.clear();
    assert!(tree.settle().is_err());
    assert!(tree.failed.contains_key(Path::new("src")) && !tree.rows()[0].expanded);
    tree.retry(Path::new("src"));
    tree.settle()?;
    assert!(tree.failed.is_empty() && names(&tree).contains(&"src/main".into()));
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_workspace_that_cannot_be_read_says_so_until_it_can() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir()?;
    let root = root.path();
    fs::write(root.join("notes"), "")?;
    let mut tree = Explorer::open(root)?;
    let locked = |mode| fs::set_permissions(root, fs::Permissions::from_mode(mode));
    locked(0o000)?;
    if fs::read_dir(root).is_ok() {
        return locked(0o700);
    }
    let first = tree.settle();
    let told = tree.failed.contains_key(Path::new("")) && !tree.listed();
    locked(0o700)?;
    assert!(first.is_err() && told);
    // A change on disk is enough to look again.
    tree.refresh();
    tree.settle()?;
    assert!(tree.failed.is_empty());
    assert_eq!(names(&tree), ["notes"]);
    // Later it keeps what it had, and tells only the user who asked.
    tree.refresh();
    let go = hold(&mut tree);
    locked(0o000)?;
    tree.refresh();
    drop(go);
    let quiet = tree.settle();
    locked(0o700)?;
    tree.refresh();
    let go = hold(&mut tree);
    locked(0o000)?;
    // An answer from before the click does not count as the one asked for.
    tree.refresh_by_hand();
    drop(go);
    let asked = tree.settle();
    locked(0o700)?;
    assert!(quiet.is_ok() && asked.is_err());
    assert_eq!(names(&tree), ["notes"]);
    Ok(())
}

#[test]
fn git_is_asked_for_all_folders_and_one_it_cannot_tell_of_spoils_no_other() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    git(root, &["init", "-q"]);
    fs::write(root.join(".gitignore"), "*.log\n!kept.log\n")?;
    for folder in ["module/deep", "src", "z"] {
        fs::create_dir_all(root.join(folder))?;
        fs::write(root.join(folder).join("run.log"), "")?;
        fs::write(root.join(folder).join("kept.log"), "")?;
    }
    fs::write(root.join("module/run.log"), "")?;
    fs::write(root.join("run.log"), "")?;
    // Git tells nothing of what is in a submodule, nor of what is behind a link.
    git(&root.join("module"), &["init", "-q"]);
    git(
        &root.join("module"),
        &["commit", "-q", "--allow-empty", "-m", "init"],
    );
    git(root, &["add", "module"]);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("src", root.join("linked"))?;
        // Git would take the start of this name for a pattern's options.
        fs::write(root.join(":(odd)a"), "")?;
        let odd = [
            "-n.log",
            " a b .log",
            "\"q\".log",
            "two\nlines.log",
            "*.log",
        ];
        for name in odd {
            fs::write(root.join(name), "")?;
        }
        // macOS has no such names.
        use std::os::unix::ffi::OsStrExt;
        let _ = fs::write(root.join(OsStr::from_bytes(b"\xff.log")), "");
    }
    let mut tree = Explorer::open(root)?;
    tree.set_options(true, true, false);
    #[cfg(unix)]
    tree.toggle(Path::new("linked"));
    for folder in ["module", "module/deep", "src", "z"] {
        tree.toggle(Path::new(folder));
    }
    tree.settle()?;
    let shown = names(&tree);
    for (path, listed) in [
        ("src/run.log", false),
        ("z/run.log", false),
        ("src/kept.log", true),
        ("z/kept.log", true),
        ("module/run.log", true),
        ("module/deep/run.log", true),
        ("linked/run.log", cfg!(unix)),
        (":(odd)a", cfg!(unix)),
        ("run.log", false),
    ] {
        assert_eq!(
            shown.contains(&path.to_owned()),
            listed,
            "{path}: {shown:?}"
        );
    }
    assert!(
        !shown
            .iter()
            .any(|name| !name.contains('/') && name.ends_with(".log"))
    );
    // Outside a repository nothing is left out.
    let plain = tempfile::tempdir()?;
    fs::write(plain.path().join(".gitignore"), "*.log\n")?;
    fs::write(plain.path().join("run.log"), "")?;
    let mut tree = Explorer::open(plain.path())?;
    tree.set_options(true, true, false);
    tree.settle()?;
    assert_eq!(names(&tree), [".gitignore", "run.log"]);
    Ok(())
}

#[cfg(unix)]
#[test]
fn git_starts_no_program_of_the_repository_and_is_not_waited_for_without_end() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let ran = sparse::tests::spied(root)?;
    fs::write(root.join(".gitignore"), "*.log\n")?;
    let ask = |path: &str, limit| {
        let until = Instant::now() + limit;
        git_ignored(root, [path.into(), "notes".into()].into_iter(), until)
    };
    let long = Duration::from_secs(90);
    assert_eq!(ask("run.log", long), Some(vec![true, false]));
    let marks = |limit| crate::explorer::git_marks(root, limit);
    assert_eq!(marks(long)?.get(Path::new("a")), Some(&'M'));
    assert!(!ran.exists());
    // Git waits for whoever writes into this one.
    fs::create_dir(root.join("stuck"))?;
    let pipe = root.join("stuck/.gitignore");
    assert!(Command::new("mkfifo").arg(&pipe).status()?.success());
    assert_eq!(ask("stuck/run", Duration::from_millis(500)), None);
    let late = marks(Duration::from_millis(500));
    assert_eq!(late.unwrap_err().kind(), io::ErrorKind::TimedOut);
    // The marks from before stay then.
    let mut tree = Explorer::open(root)?;
    let ctx = egui::Context::default();
    tree.marks = [("a".into(), 'M')].into();
    tree.marks_due = false;
    tree.marking = Some(Job::start(&ctx, || Err(io::ErrorKind::TimedOut.into())));
    let deadline = Instant::now() + long;
    while tree.marking.is_some() {
        assert!(Instant::now() < deadline);
        tree.read_marks(&ctx);
    }
    assert_eq!(tree.mark(Path::new("a"), false), Some('M'));
    Ok(())
}

#[test]
fn a_large_folder_grows_by_the_page() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let many = root.path().join("many");
    fs::create_dir(&many)?;
    for n in 0..MAX_ENTRIES + 3 {
        fs::write(many.join(format!("{n:04}")), "")?;
    }
    let mut tree = Explorer::open(root.path())?;
    tree.toggle(Path::new("many"));
    tree.settle()?;
    assert_eq!(tree.rows().len(), 1 + MAX_ENTRIES);
    assert_eq!(tree.truncated_folders(), [Path::new("many")]);
    tree.show_more(Path::new("many"));
    assert_eq!(tree.rows().len(), 1 + MAX_ENTRIES);
    tree.settle()?;
    assert_eq!(tree.rows().len(), 4 + MAX_ENTRIES);
    assert!(tree.truncated_folders().is_empty());
    Ok(())
}

/// A window over a folder with `docs`, which holds 80 files, `src` and `notes`.
fn window(root: &Path) -> io::Result<Window> {
    let dir = root.join("project");
    fs::create_dir_all(dir.join("docs"))?;
    fs::create_dir(dir.join("src"))?;
    for n in 0..80 {
        fs::write(dir.join(format!("docs/{n:02}")), "")?;
    }
    fs::write(dir.join("notes"), "")?;
    let store = Store::new(root.join("state"));
    store.add(&dir)?;
    let mut app = Desktop::new(store)?;
    app.right_sidebar_open = true;
    app.activity = Activity::Explorer;
    app.follows_disk = false;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280., 800.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    h.run_steps(1);
    Ok(h)
}

fn explorer(h: &mut Window) -> &mut Explorer {
    h.state_mut().explorer.as_mut().unwrap()
}

/// The place of a row of the tree, not of a tab with the same name.
fn row(h: &Window, name: &str) -> Option<egui::Rect> {
    let mut found = h.query_all_by_label(name).map(|node| node.rect());
    found.find(|rect| rect.left() > 900.)
}

fn shown_in_view(h: &Window, name: &str) -> bool {
    row(h, name).is_some_and(|rect| rect.top() > 100. && rect.bottom() < 780.)
}

#[test]
fn the_first_look_shows_nothing_untrue_and_says_when_it_takes_long() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    explorer(&mut h).settle()?;
    // As it is before the first answer, on a disk that takes its time.
    let tree = explorer(&mut h);
    tree.folders.clear();
    tree.refresh_by_hand();
    let go = hold(tree);
    // Frames can take long here too: the read has only just begun until the test says otherwise.
    let began = |h: &mut Window, at| explorer(h).reading.as_mut().unwrap().1 = at;
    began(&mut h, Instant::now() + Duration::from_secs(3600));
    h.run_steps(2);
    let empty = "No files in this workspace";
    assert!(h.query_by_label(empty).is_none() && h.query_by_label("Loading…").is_none());
    began(&mut h, Instant::now() - Duration::from_secs(1));
    h.run_steps(2);
    h.get_by_label("Loading…");
    assert!(h.query_by_label(empty).is_none());
    drop(go);
    crate::tests::tree_read(&mut h);
    assert!(row(&h, "notes").is_some() && h.query_by_label("Loading…").is_none());
    // A folder that takes long to open says so in its row, and the rest stays usable.
    explorer(&mut h).toggle(Path::new("src"));
    let go = hold(explorer(&mut h));
    began(&mut h, Instant::now() - Duration::from_secs(1));
    h.run_steps(2);
    assert!(row(&h, "notes").is_some());
    drop(go);
    crate::tests::tree_read(&mut h);
    // An empty workspace says so.
    for path in ["docs", "src"] {
        fs::remove_dir_all(root.path().join("project").join(path))?;
    }
    fs::remove_file(root.path().join("project/notes"))?;
    explorer(&mut h).refresh();
    crate::tests::tree_read(&mut h);
    h.get_by_label(empty);
    Ok(())
}

#[test]
fn a_refresh_keeps_the_scroll_the_selection_and_the_open_folders() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    explorer(&mut h).toggle(Path::new("docs"));
    explorer(&mut h).toggle(Path::new("src"));
    crate::tests::tree_read(&mut h);
    let app = h.state_mut();
    app.tree_selection = vec!["docs/70".into()];
    app.tree_anchor = Some("docs/70".into());
    app.tree_scroll = Some("docs/70".into());
    h.run_steps(30);
    assert!(shown_in_view(&h, "70"));
    let at = row(&h, "70").unwrap();
    // Off the end of the view, so that nothing in it moves.
    fs::write(root.path().join("project/src/new"), "")?;
    explorer(&mut h).refresh();
    let go = hold(explorer(&mut h));
    for _ in 0..10 {
        h.run_steps(1);
        assert_eq!(row(&h, "70"), Some(at));
    }
    drop(go);
    let until = Instant::now() + Duration::from_secs(90);
    while !explorer(&mut h).settled() {
        assert!(Instant::now() < until, "the tree was never read");
        h.run_steps(1);
        assert_eq!(row(&h, "70"), Some(at));
    }
    h.run_steps(2);
    assert_eq!(row(&h, "70"), Some(at));
    assert!(names(explorer(&mut h)).contains(&"src/new".into()));
    assert_eq!(h.state().tree_selection, [Path::new("docs/70")]);
    // The arrows go on from there.
    h.state_mut().tree_keys = true;
    h.key_press(egui::Key::ArrowDown);
    h.run_steps(2);
    assert_eq!(h.state().tree_selection, [Path::new("docs/71")]);
    Ok(())
}

#[test]
fn the_tree_goes_on_when_its_workspace_is_opened_again() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    explorer(&mut h).toggle(Path::new("docs"));
    crate::tests::tree_read(&mut h);
    h.state_mut().tree_scroll = Some("docs/40".into());
    h.run_steps(30);
    let at = row(&h, "40").unwrap();
    assert!(shown_in_view(&h, "40"));
    let workspace = h.state().workspace.clone().unwrap();
    let project = h.state().project.clone();
    // As a click on its card does, and as a catalog that was read again.
    for again in 0..2 {
        fs::write(root.path().join(format!("project/new-{again}")), "")?;
        if again == 0 {
            h.state_mut().select_workspace(workspace.clone());
        } else {
            let app = h.state_mut();
            app.select_project(project.clone(), Some(workspace.clone()));
        }
        assert!(!explorer(&mut h).settled());
        let until = Instant::now() + Duration::from_secs(90);
        while !explorer(&mut h).settled() {
            assert!(Instant::now() < until, "the tree was never read");
            h.run_steps(1);
            assert_eq!(row(&h, "40"), Some(at));
        }
        let listed = names(explorer(&mut h));
        assert!(listed.contains(&format!("new-{again}")), "{listed:?}");
    }
    // Another folder at the same path starts anew. Windows moves none that is in use.
    #[cfg(unix)]
    {
        let dir = root.path().join("project");
        fs::rename(&dir, root.path().join("before"))?;
        fs::create_dir(&dir)?;
        h.state_mut().select_workspace(workspace);
        assert!(!explorer(&mut h).listed());
    }
    Ok(())
}

#[test]
fn a_new_file_in_a_closed_folder_scrolls_into_view_once_it_is_listed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    crate::tests::tree_read(&mut h);
    let app = h.state_mut();
    let workspace = app.workspace.clone().unwrap();
    app.change_entry(Prompt::Create {
        workspace: workspace.clone(),
        second: None,
        directory: "docs".into(),
        folder: false,
        name: "75-new".into(),
    })?;
    // A slow disk: the file is in front long before its row is there.
    let go = hold(explorer(&mut h));
    h.run_steps(5);
    let front = h.state().benches[&workspace].front();
    assert!(matches!(front, Some(Tab::File(path)) if path == Path::new("docs/75-new")));
    assert!(row(&h, "75-new").is_none());
    drop(go);
    crate::tests::tree_read(&mut h);
    h.run_steps(30);
    assert!(shown_in_view(&h, "75-new"));
    assert!(h.state().tree_scroll.is_none());
    // The same row is not scrolled to again by a later read.
    explorer(&mut h).refresh();
    crate::tests::tree_read(&mut h);
    assert!(h.state().tree_scroll.is_none());
    Ok(())
}

#[test]
fn a_list_that_comes_in_leaves_an_open_menu_and_a_rename_alone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let dir = root.path().join("project");
    crate::tests::tree_read(&mut h);
    h.get_by_label("Explorer background").click_secondary();
    h.run_steps(3);
    let menu = |h: &Window| {
        let mut found = h.query_all_by_label("New Folder").map(|node| node.rect());
        found.any(|rect| rect.left() > 700.)
    };
    assert!(menu(&h));
    for name in ["above", "above that"] {
        fs::write(dir.join(name), "")?;
        explorer(&mut h).refresh();
        crate::tests::tree_read(&mut h);
        assert!(row(&h, name).is_some() && menu(&h), "{name}");
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert!(!menu(&h));
        // Then the menu of a row further down.
        let at = row(&h, "notes").unwrap().center();
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerMoved(at));
            h.input_mut().events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            });
            h.run_steps(1);
        }
        h.run_steps(3);
        assert!(menu(&h), "{name}");
    }
    h.key_press(egui::Key::Escape);
    h.run_steps(3);

    h.state_mut().renaming_entry = Some(("notes".into(), "notes".into()));
    h.run_steps(3);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    fs::write(dir.join("above too"), "")?;
    explorer(&mut h).refresh();
    crate::tests::tree_read(&mut h);
    assert!(row(&h, "above too").is_some());
    // The whole name is still selected, so typing takes its place.
    h.input_mut().events.push(egui::Event::Text("plan".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(dir.join("plan").is_file() && !dir.join("notes").exists());
    Ok(())
}

#[test]
fn a_rename_waits_for_its_row_and_asks_in_a_dialog_when_there_is_none() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let dir = root.path().join("project");
    fs::write(dir.join("docs/.hidden"), "")?;
    h.state_mut().settings.show_dotfiles = false;
    crate::tests::tree_read(&mut h);
    let workspace = h.state().workspace.clone().unwrap();
    // As from a result of the search, whose folder is closed in the tree.
    let ctx = h.ctx.clone();
    let ask = |h: &mut Window, path: &str| {
        explorer(h).reveal(Path::new(path));
        let go = hold(explorer(h));
        let name = path.strip_prefix("docs/").unwrap().to_owned();
        let app = h.state_mut();
        app.tree_scroll = Some(path.into());
        app.explorer_action(&ctx, &workspace, RowAsk::Rename(path.into(), name));
        h.run_steps(3);
        assert!(h.query_by_label("File name").is_none() && h.state().prompt.is_none());
        drop(go);
        crate::tests::tree_read(h);
        h.run_steps(3);
    };
    ask(&mut h, "docs/75");
    let field = h.get_by_label("File name").rect();
    let next = row(&h, "76").unwrap();
    assert!(
        (next.top() - field.top() - 25.).abs() < 6.,
        "{field} {next}"
    );
    h.state_mut().renaming_entry.as_mut().unwrap().1 = "75-renamed".into();
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(dir.join("docs/75-renamed").is_file());
    crate::tests::tree_read(&mut h);
    // The hidden one has no row.
    explorer(&mut h).collapse_all();
    ask(&mut h, "docs/.hidden");
    assert!(h.query_by_label("File name").is_none() && h.state().renaming_entry.is_none());
    assert!(
        matches!(&h.state().prompt, Some(Prompt::Rename { path, name, .. }) if path == Path::new("docs/.hidden") && name == ".hidden")
    );
    h.state_mut().prompt = None;
    // One that is gone by then is not asked for.
    explorer(&mut h).collapse_all();
    fs::remove_file(dir.join("docs/70"))?;
    ask(&mut h, "docs/70");
    assert!(h.state().renaming_entry.is_none() && h.state().prompt.is_none());
    Ok(())
}

/// The tree has the names of the disk, and Git its own: composed, or in the letter case that was
/// committed.
#[cfg(target_os = "macos")]
#[test]
fn a_row_has_the_mark_of_its_file_however_git_spells_it() -> io::Result<()> {
    use unicode_normalization::UnicodeNormalization;
    let apart = |name: &str| -> String { name.nfd().collect() };
    let tmp = tempfile::tempdir()?;
    let root = &tmp.path().canonicalize()?;
    let git = |args: &[&str]| {
        let mut git = Command::new("git");
        git.arg("-C").arg(root).args(args);
        assert!(git.status().unwrap().success());
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "t@example.invalid"]);
    git(&["config", "core.precomposeunicode", "true"]);
    fs::write(root.join(".gitignore"), "무시/\n")?;
    fs::create_dir(root.join("문서"))?;
    for name in ["README.md", "문서/글.md"] {
        fs::write(root.join(name), "old")?;
    }
    git(&["add", "."]);
    // One was committed with its name in parts, and Git lists it a second time.
    fs::write(root.join(apart("파일")), "old")?;
    fs::create_dir(root.join(apart("자료")))?;
    fs::write(root.join(apart("자료/글")), "old")?;
    git(&["-c", "core.precomposeunicode=false", "add", "."]);
    git(&["commit", "-qm", "base"]);
    fs::rename(root.join("README.md"), root.join("readme.md"))?;
    fs::rename(root.join("문서/글.md"), root.join(apart("문서/글.md")))?;
    fs::rename(root.join("문서"), root.join(apart("문서")))?;
    for name in ["readme.md", "문서/글.md", "새 글", "자료/새 글"] {
        fs::write(root.join(apart(name)), "new")?;
    }
    fs::create_dir(root.join(apart("무시")))?;
    fs::write(root.join(apart("무시/a")), "")?;

    let mut tree = Explorer::open(root)?;
    tree.marks = crate::explorer::git_marks(root, Duration::from_secs(90))?;
    let mark = |name: &str, folder| tree.mark(Path::new(&apart(name)), folder);
    assert_eq!(mark("readme.md", false), Some('M'));
    assert_eq!(mark("문서", true), Some('M'));
    assert_eq!(mark("문서/글.md", false), Some('M'));
    assert_eq!(mark("새 글", false), Some('U'));
    assert_eq!(mark("무시", true), Some('I'));
    assert_eq!(mark("파일", false), None);
    assert_eq!(mark("자료/글", false), None);
    assert_eq!(mark("자료/새 글", false), Some('U'));
    let until = Instant::now() + Duration::from_secs(90);
    let rows = ["무시", "문서"].map(|name| apart(name).into());
    let ignored = || git_ignored(root, rows.clone().into_iter(), until);
    assert_eq!(ignored(), Some(vec![true, false]));
    // A repository that was not made on a Mac can be without the setting. Git takes the names as
    // they are then, and ignores nothing by the composed one.
    git(&["config", "--unset", "core.precomposeunicode"]);
    assert_eq!(ignored(), Some(vec![false, false]));
    git(&["config", "core.precomposeunicode", "true"]);

    // `ruca file open --diff` takes the name as it is typed.
    for name in ["readme.md".into(), apart("문서/글.md"), apart("새 글")] {
        let change = crate::review::file::changed(root, &name, false)?;
        assert_eq!(fs::read_to_string(root.join(change.path))?, "new");
    }
    Ok(())
}

/// Where the disk keeps two such names apart, they stay two files.
#[cfg(target_os = "linux")]
#[test]
fn names_that_are_two_files_on_the_disk_open_twice_and_have_their_own_marks() -> io::Result<()> {
    use unicode_normalization::UnicodeNormalization;
    let apart: String = "한글.md".nfd().collect();
    let tmp = tempfile::tempdir()?;
    let git = Command::new("git")
        .arg("-C")
        .arg(tmp.path())
        .args(["init", "-q"])
        .status()?;
    assert!(git.success());
    let mut tree = Explorer::open(tmp.path())?;
    for [one, other] in [["README.md", "readme.md"], ["한글.md", &apart]] {
        fs::write(tmp.path().join(one), one)?;
        tree.marks = crate::explorer::git_marks(tmp.path(), Duration::from_secs(90))?;
        assert_eq!(tree.mark(Path::new(one), false), Some('U'));
        assert_eq!(tree.mark(Path::new(other), false), None);
        fs::write(tmp.path().join(other), other)?;
        for name in [one, other] {
            let name = tree.spelled(Path::new(name));
            tree.preview(name)?;
        }
    }
    assert_eq!(tree.documents.len(), 4);
    assert!(
        tree.documents
            .iter()
            .all(|doc| Path::new(&*doc.text) == doc.path)
    );
    Ok(())
}
