use super::*;
use crate::review::file_rows;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use std::{
    process::Command,
    time::{Duration, Instant},
};

/// The rows as text, two blanks for each folder above.
fn drawn(folds: &Folds, paths: &[&str]) -> Vec<String> {
    let rows = folds.rows("Changes", paths, true);
    let line = |row: &Row| match row {
        Row::Folder(f) => format!("{}{} {}", "  ".repeat(f.depth), f.name, f.files.len()),
        Row::File { path, depth, .. } => format!("{}{path}", "  ".repeat(*depth)),
    };
    rows.iter().map(line).collect()
}

fn fold(folds: &mut Folds, paths: &[&str], folder: &str) {
    let rows = folds.rows("Changes", paths, true);
    let found = rows.iter().find_map(|row| match row {
        Row::Folder(f) if f.path == folder => Some(f),
        _ => None,
    });
    folds.toggle("Changes", found.unwrap());
}

#[test]
fn folders_come_first_and_one_with_nothing_beside_it_shares_its_row() {
    let folds = Folds::default();
    let paths = [
        "README.md",
        "src/ui/deep/two.rs",
        "a-b/x",
        "src/lib.rs",
        "src/ui/deep/one.rs",
        "a/x",
        "docs/guide/start/한글.md",
    ];
    let tree = [
        "a 1",
        "  a/x",
        "a-b 1",
        "  a-b/x",
        "docs/guide/start 1",
        "  docs/guide/start/한글.md",
        "src 3",
        "  ui/deep 2",
        "    src/ui/deep/one.rs",
        "    src/ui/deep/two.rs",
        "  src/lib.rs",
        "README.md",
    ];
    assert_eq!(drawn(&folds, &paths), tree);
    // As a list they stay in the order they came in.
    let list = folds.rows("Changes", &paths, false);
    let list = list.iter().map(|row| match row {
        Row::File { at, path, depth: 0 } if paths[*at] == path => *at,
        _ => panic!("not a list"),
    });
    assert!(list.eq(0..paths.len()));
    assert!(drawn(&folds, &[]).is_empty());
}

#[test]
fn a_repository_inside_and_a_file_that_became_a_folder_have_rows_of_their_own() {
    let folds = Folds::default();
    let paths = ["vendor/lib/", "old", "old/new", "top/"];
    let tree = [
        "old 1",
        "  old/new",
        "vendor 1",
        "  vendor/lib/",
        "old",
        "top/",
    ];
    assert_eq!(drawn(&folds, &paths), tree);
    let rows = folds.rows("Changes", &paths, true);
    let keys: HashSet<_> = rows.iter().map(Row::key).collect();
    assert_eq!(keys.len(), rows.len());
}

#[test]
fn a_folded_folder_stays_folded_while_the_files_around_it_change() {
    let mut folds = Folds::default();
    let mut paths = vec!["src/app/a.rs", "src/app/b.rs"];
    fold(&mut folds, &paths, "src/app");
    assert_eq!(drawn(&folds, &paths), ["src/app 2"]);
    // A file beside it splits the row.
    paths.push("src/lib.rs");
    assert_eq!(drawn(&folds, &paths), ["src 3", "  app 2", "  src/lib.rs"]);
    fold(&mut folds, &paths, "src");
    assert_eq!(drawn(&folds, &paths), ["src 3"]);
    // Together again, one click opens all that the row stands for.
    paths.pop();
    assert_eq!(drawn(&folds, &paths), ["src/app 2"]);
    fold(&mut folds, &paths, "src/app");
    assert_eq!(
        drawn(&folds, &paths),
        ["src/app 2", "  src/app/a.rs", "  src/app/b.rs"]
    );
    // Another section has folds of its own.
    fold(&mut folds, &paths, "src/app");
    assert_eq!(folds.rows("Staged Changes", &paths, true).len(), 3);
}

pub(in crate::review) type Panel = Harness<'static, (Review, bool)>;

pub(in crate::review) fn run(repo: &Path, args: &[&str]) -> std::process::Output {
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    let mut git = Command::new("git");
    git.env("GIT_CONFIG_GLOBAL", repo.join("no-config"))
        .env("GIT_CONFIG_NOSYSTEM", "1");
    git.current_dir(repo).args(who).args(args).output().unwrap()
}

pub(in crate::review) fn git(repo: &Path, args: &[&str]) -> String {
    let out = run(repo, args);
    assert!(out.status.success(), "{args:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// Source Control as a tree, for a repository with these new files.
pub(in crate::review) fn panel(root: &Path, files: &[&str]) -> io::Result<(Panel, PathBuf)> {
    let repo = root.join("repo");
    std::fs::create_dir(&repo)?;
    let repo = ruca_workspace::canonical_path(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-qm", "base", "--allow-empty"]);
    for file in files {
        std::fs::create_dir_all(repo.join(file).parent().unwrap())?;
        std::fs::write(repo.join(file), "text\n")?;
    }
    let (store, at) = (Store::new(root.join("profile")), repo.clone());
    let mut h = Harness::builder()
        .with_size(vec2(420.0, 900.0))
        .build_ui_state(
            move |ui, (review, tree): &mut (Review, bool)| {
                review.panel(ui, PanelTarget::Direct(&at), &store, tree, None);
            },
            (Review::default(), true),
        );
    crate::configure_style(&h.ctx);
    settled(&mut h, |_| true);
    Ok((h, repo))
}

#[track_caller]
pub(in crate::review) fn settled(h: &mut Panel, done: impl Fn(&Panel) -> bool) {
    let until = Instant::now() + Duration::from_secs(90);
    loop {
        h.run_steps(2);
        let review = &h.state().0;
        // What each of them brings can move the rows.
        let reads = review.actions.busy()
            || review.status.busy()
            || review.sequence.is_some()
            || review.counts_job.is_some();
        if !reads && review.counts_for.is_some() && done(h) {
            return;
        }
        assert!(Instant::now() < until, "Source Control never got there");
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub(in crate::review) fn hover(h: &mut Panel, label: &str) {
    let at = h.get_by_label(label).rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.run_steps(2);
}

pub(in crate::review) fn click(h: &mut Panel, label: &str) {
    hover(h, label);
    h.get_by_label(label).click();
    h.run_steps(2);
}

fn open(h: &Panel, folder: &str) -> Option<bool> {
    h.get_by_label(folder).accesskit_node().data().is_expanded()
}

fn press(h: &mut Panel, key: Key) {
    h.key_press(key);
    h.run_steps(3);
}

#[test]
fn a_click_and_the_arrow_keys_fold_a_folder_as_in_the_explorer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let files = ["src/app/a.rs", "src/app/b.rs", "src/lib.rs", "notes"];
    let (mut h, _) = panel(root.path(), &files)?;
    assert_eq!(open(&h, "src/app"), Some(true));
    let node = h.get_by_label("src/app").accesskit_node();
    assert_eq!(node.data().description(), Some("2 files"));
    click(&mut h, "src/app");
    assert_eq!(open(&h, "src/app"), Some(false));
    assert!(h.query_by_label("src/app/a.rs").is_none());
    h.get_by_label("src/lib.rs");
    // The focus is on the folder, and stays on the rows.
    let focused = |h: &Panel, label: &str| h.get_by_label(label).is_focused();
    h.get_by_label("src/app").focus();
    h.run_steps(2);
    press(&mut h, Key::ArrowRight);
    assert!(open(&h, "src/app") == Some(true) && focused(&h, "src/app"));
    press(&mut h, Key::ArrowRight);
    assert!(focused(&h, "src/app/a.rs"));
    press(&mut h, Key::ArrowRight);
    assert!(focused(&h, "src/app/a.rs"));
    press(&mut h, Key::ArrowLeft);
    assert!(focused(&h, "src/app"));
    press(&mut h, Key::ArrowLeft);
    assert!(open(&h, "src/app") == Some(false) && focused(&h, "src/app"));
    press(&mut h, Key::ArrowLeft);
    assert!(focused(&h, "src"));
    press(&mut h, Key::ArrowLeft);
    assert!(open(&h, "src") == Some(false) && focused(&h, "src"));
    assert!(h.query_by_label("src/app").is_none());
    Ok(())
}

#[test]
fn the_buttons_of_a_folded_folder_say_how_many_files_they_mean() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let files = ["src/app/a.rs", "src/app/b.rs", "notes"];
    let (mut h, repo) = panel(root.path(), &files)?;
    click(&mut h, "src/app");
    assert_eq!(open(&h, "src/app"), Some(false));
    hover(&mut h, "src/app");
    // Discard names each, also those that are folded away.
    click(&mut h, "Discard 2 files in src/app");
    crate::review::wait_for_discard(&mut h);
    for file in ["src/app/a.rs", "src/app/b.rs"] {
        assert_eq!(h.query_all_by_label(file).count(), 1, "{file}");
    }
    assert!(h.query_all_by_label("notes").count() < 2);
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(repo.join("src/app/a.rs").exists());

    hover(&mut h, "src/app");
    click(&mut h, "Stage 2 files in src/app");
    settled(&mut h, |h| {
        h.query_by_label("src/app").is_some() && h.query_by_label("src/app/a.rs").is_some()
    });
    let names = git(&repo, &["diff", "--cached", "--name-only"]);
    assert_eq!(names, "src/app/a.rs\nsrc/app/b.rs\n");
    hover(&mut h, "src/app");
    h.get_by_label("Unstage 2 files in src/app");
    Ok(())
}

#[test]
fn more_files_than_one_discard_takes_are_refused_instead_of_asked_about() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let most = ruca_workspace::index::local_files::MAX_DISCARD;
    let files: Vec<_> = (0..=most).map(|n| format!("many/{n}")).collect();
    let files: Vec<_> = files.iter().map(String::as_str).collect();
    let (mut h, repo) = panel(root.path(), &files)?;
    click(&mut h, "Discard all");
    assert!(h.query_by_label("Discard changes?").is_none());
    let said = crate::toast::said(&h.ctx).concat();
    assert!(said.contains("up to 1,000 files"), "{said}");
    std::fs::remove_file(repo.join("many/0"))?;
    h.state_mut().0.outdate();
    settled(&mut h, |h| {
        h.query_all_by_label_contains("1000 files").next().is_some()
    });
    click(&mut h, "Discard all");
    h.get_by_label("Discard changes?");
    Ok(())
}

#[test]
fn a_file_that_is_folded_away_is_not_selected_any_more() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = panel(root.path(), &["src/a", "src/b", "src/c", "x"])?;
    for (file, held) in [
        ("src/a", egui::Modifiers::COMMAND),
        ("src/c", egui::Modifiers::SHIFT),
        ("x", egui::Modifiers::COMMAND),
    ] {
        h.get_by_label(file).click_modifiers(held);
        h.run_steps(3);
    }
    h.get_by_label("4 selected");
    h.get_by_label("Stage (4)");
    click(&mut h, "src");
    h.get_by_label("1 selected");
    h.get_by_label("Stage (1)");
    // It does not come back with them.
    click(&mut h, "src");
    h.get_by_label("1 selected");
    Ok(())
}

#[test]
fn files_stay_selected_until_they_are_staged() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, repo) = panel(root.path(), &["a", "b", "c"])?;
    for file in ["a", "b"] {
        h.get_by_label(file)
            .click_modifiers(egui::Modifiers::COMMAND);
        h.run_steps(3);
    }
    let lock = repo.join(".git/index.lock");
    std::fs::write(&lock, "")?;
    click(&mut h, "Stage (2)");
    settled(&mut h, |h| {
        let mut why = h.query_all_by_label_contains("index.lock");
        why.next().is_some()
    });
    assert_eq!(git(&repo, &["diff", "--cached", "--name-only"]), "");
    h.get_by_label("2 selected");
    std::fs::remove_file(lock)?;
    click(&mut h, "Stage (2)");
    settled(&mut h, |h| h.query_by_label("2 selected").is_none());
    assert_eq!(git(&repo, &["diff", "--cached", "--name-only"]), "a\nb\n");
    assert!(h.query_by_label_contains(" selected").is_none());
    Ok(())
}

#[test]
fn the_bulk_bar_leaves_a_conflict_to_its_own_row() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, repo) = panel(root.path(), &["both", "other"])?;
    git(&repo, &["add", "both"]);
    git(&repo, &["commit", "-qm", "one"]);
    git(&repo, &["branch", "side"]);
    for branch in ["side", "main"] {
        git(&repo, &["switch", "-q", branch]);
        std::fs::write(repo.join("both"), branch)?;
        git(&repo, &["commit", "-qam", branch]);
    }
    assert!(!run(&repo, &["merge", "-q", "side"]).status.success());
    h.state_mut().0.invalidate();
    settled(&mut h, |h| h.query_by_label("Conflicts, 1 files").is_some());
    for file in ["both", "other"] {
        let held = egui::Modifiers::COMMAND;
        h.get_by_label(file).click_modifiers(held);
        h.run_steps(3);
    }
    h.get_by_label("2 selected");
    click(&mut h, "Stage (1)");
    settled(&mut h, |h| {
        h.query_by_label("Staged changes, 1 files").is_some()
    });
    let status = git(&repo, &["status", "--short"]);
    assert_eq!(status, "UU both\nA  other\n");
    Ok(())
}

#[test]
fn left_goes_to_a_folder_that_is_far_out_of_view() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let files: Vec<_> = (0..500).map(|n| format!("big/{n:03}")).collect();
    let files: Vec<_> = files.iter().map(String::as_str).chain(["top"]).collect();
    let (mut h, _) = panel(root.path(), &files)?;
    let folder = |h: &Panel| h.query_by_label("big").map(|node| node.is_focused());
    assert_eq!(folder(&h), Some(false));
    assert!(h.query_by_label("big/499").is_none());
    let middle = egui::pos2(200.0, 600.0);
    h.input_mut().events.push(egui::Event::PointerMoved(middle));
    h.input_mut().events.push(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -20_000.0),
        modifiers: Modifiers::NONE,
    });
    h.run_steps(30);
    assert_eq!(folder(&h), None);
    h.get_by_label("big/499").focus();
    h.run_steps(2);
    press(&mut h, Key::ArrowLeft);
    h.run_steps(30);
    assert_eq!(folder(&h), Some(true));
    let screen = h.ctx.screen_rect();
    assert!(screen.contains(h.get_by_label("big").rect().center()));
    Ok(())
}

#[test]
fn the_files_of_a_commit_fold_too() {
    let mut h = Harness::builder().build_ui_state(
        |ui, (list, folds): &mut (file_rows::Listed, Folds)| {
            let files = "1\t0\tdocs/a.md\0-\t-\tdocs/b.md\x001\t1\tz\0";
            let source = file::Source::Commit("1234".into());
            list.refresh(&source, files, "", (folds, true));
            file_rows::show(
                ui,
                Path::new("/none"),
                &source,
                list,
                (folds, true),
                None,
                &[],
            );
        },
        Default::default(),
    );
    h.run_steps(2);
    h.get_by_label("Committed docs/a.md");
    h.get_by_label("docs").click();
    h.run_steps(2);
    assert!(h.query_by_label("Committed docs/a.md").is_none());
    h.get_by_label("Committed z");
    let node = h.get_by_label("docs");
    assert_eq!(node.accesskit_node().data().is_expanded(), Some(false));
    // Another commit has folds of its own.
    assert_eq!(h.state().1.rows("5678", &["docs/a.md"], true).len(), 2);
}

#[test]
fn the_files_of_a_commit_are_listed_anew_when_their_lines_are_counted_differently() {
    let mut list = file_rows::Listed::default();
    let (source, folds) = (file::Source::Commit("1234".into()), Folds::default());
    let mut count = |text| list.refresh(&source, text, "", (&folds, true));
    assert_eq!(count("1\t1\ta\0"), 1);
    // As an attribute or a setting for renames makes of the same commits.
    assert_eq!(count("-\t-\ta\x001\t0\tb\0"), 2);
    // A name is found however its syllables are written.
    let text = "1\t0\t\u{1112}\u{1161}\u{11ab}.md\x001\t0\tb\0";
    assert_eq!(list.refresh(&source, text, "한", (&folds, true)), 1);
}
