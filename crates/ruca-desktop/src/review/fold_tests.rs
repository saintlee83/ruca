use super::*;
use crate::{
    Desktop, configure_style,
    tabs::{Tab as Tool, Tabs},
};
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    fs,
    time::{Duration, Instant},
};

type Window = Harness<'static, Desktop>;

fn git(path: &Path, args: &[&str]) -> String {
    let result = std::process::Command::new("git")
        .current_dir(path)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn ready(h: &mut Window) {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        h.run_steps(3);
        let loaded = &h.state().review.diff;
        if !loaded.busy() && loaded.result.is_some() {
            if let Some(Err(err)) = &loaded.result {
                panic!("diff error: {err}");
            }
            h.run_steps(3);
            return;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(12));
    }
}

fn fixture(root: &Path) -> io::Result<(Window, PathBuf, PathBuf)> {
    let path = root.join("repo");
    fs::create_dir(&path)?;
    git(&path, &["init", "-q", "-b", "main"]);
    for name in ["a.txt", "b.txt", "guide.md"] {
        fs::write(path.join(name), "base\n")?;
    }
    git(&path, &["add", "."]);
    git(&path, &["commit", "-qm", "base"]);
    git(&path, &["branch", "release"]);
    git(&path, &["switch", "-qc", "topic"]);
    git(&path, &["branch", "--set-upstream-to=release"]);
    let other = root.join("other");
    git(
        &path,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "another",
            other.to_str().unwrap(),
        ],
    );
    for repo in [&path, &other] {
        fs::write(repo.join("a.txt"), "alpha\n")?;
        fs::write(repo.join("b.txt"), "bravo\n")?;
        fs::write(repo.join("guide.md"), "draft\n")?;
    }
    let store = Store::new(root.join("profile"));
    store.add(&path)?;
    let path = ruca_workspace::canonical_path(&path)?;
    let other = ruca_workspace::canonical_path(&other)?;
    let mut app = Desktop::new(store)?;
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    app.settings.split_diff = true;
    for repo in [&path, &other] {
        app.benches
            .insert(repo.to_owned(), Tabs::new(vec![Tool::Changes], 0));
    }
    let mut h = Harness::builder()
        .with_size(egui::vec2(1410., 900.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    ready(&mut h);
    Ok((h, path, other))
}

fn click(h: &mut Window, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

fn refresh(h: &mut Window) {
    let generation = h.state().review.diff.generation;
    click(h, "Refresh");
    ready(h);
    assert!(h.state().review.diff.generation > generation);
}

#[test]
fn refresh_keeps_unchanged_checks_and_folds_even_if_an_earlier_file_moves_rows() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = fixture(root.path())?;
    click(&mut h, "Mark a.txt as viewed");
    click(&mut h, "Mark b.txt as viewed");
    click(&mut h, "Expand b.txt");
    click(&mut h, "Collapse guide.md");
    refresh(&mut h);
    h.get_by_label("Unmark a.txt as viewed");
    h.get_by_label("Unmark b.txt as viewed");
    h.get_by_label("Collapse b.txt");
    h.get_by_label("Expand guide.md");
    assert!(h.query_by_label_contains("+alpha").is_none());
    h.get_by_label_contains("+bravo");
    fs::write(path.join("a.txt"), "different\nnew row\nthird line\n")?;
    refresh(&mut h);
    h.get_by_label("Mark a.txt as viewed");
    h.get_by_label_contains("+different");
    h.get_by_label("Unmark b.txt as viewed");
    h.get_by_label("Collapse b.txt");
    h.get_by_label("Expand guide.md");
    click(&mut h, "One column");
    h.get_by_label("Unmark b.txt as viewed");
    h.get_by_label("Expand guide.md");
    click(&mut h, "Side by side");
    h.get_by_label("Open Markdown Preview to the Side");
    h.get_by_label("Unmark b.txt as viewed");
    Ok(())
}

#[test]
fn equal_patch_text_does_not_transfer_a_review_to_other_scopes_or_worktrees() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, other) = fixture(root.path())?;
    click(&mut h, "Mark b.txt as viewed");
    git(&path, &["add", "b.txt"]);
    click(&mut h, "Staged");
    ready(&mut h);
    h.get_by_label("Mark b.txt as viewed");
    click(&mut h, "Mark b.txt as viewed");
    click(&mut h, "All changes");
    ready(&mut h);
    h.get_by_label("Mark b.txt as viewed");
    click(&mut h, "Mark b.txt as viewed");
    h.state_mut().settings.compare_upstream = true;
    ready(&mut h);
    h.get_by_label("Compare to release");
    h.get_by_label("Mark b.txt as viewed");
    click(&mut h, "Mark b.txt as viewed");
    git(&path, &["commit", "-qm", "index"]);
    refresh(&mut h);
    h.get_by_label("Mark b.txt as viewed");
    click(&mut h, "Unstaged");
    ready(&mut h);
    click(&mut h, "Mark a.txt as viewed");
    h.state_mut().select_workspace(other);
    ready(&mut h);
    h.get_by_label("Mark a.txt as viewed");
    h.get_by_label_contains("+alpha");
    Ok(())
}

#[test]
fn diff_preferences_do_not_restage_the_patch_or_change_other_files_review_state() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let (mut h, path, _) = fixture(temp.path())?;
    h.state_mut().follows_disk = false;
    fs::write(path.join("a.txt"), "  base  \n")?;
    git(&path, &["add", "b.txt"]);
    refresh(&mut h);
    let snapshot = || {
        (
            fs::read(path.join(".git/index")).unwrap(),
            git(&path, &["diff", "--cached", "--binary"]),
            ["a.txt", "b.txt", "guide.md"].map(|name| fs::read(path.join(name)).unwrap()),
        )
    };
    let initial = snapshot();
    let original = h
        .state()
        .review
        .diff
        .result
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .text
        .clone();
    assert!(original.contains("+  base  "));
    assert!(h.query_by_label_contains("+  base  ").is_none());
    click(&mut h, "Mark guide.md as viewed");
    click(&mut h, "Show file tree");
    click(&mut h, "a.txt  +1 −1");
    click(&mut h, "Whitespace Off");
    h.get_by_label_contains("+  base  ");
    h.get_by_label("Unmark guide.md as viewed");
    h.get_by_label("Expand guide.md");
    assert!(h.state().settings.diff_show_whitespace);
    click(&mut h, "One column");
    click(&mut h, "Hide file tree");
    click(&mut h, "Whitespace On");
    assert!(!h.state().settings.diff_show_whitespace);
    h.get_by_label("Unmark guide.md as viewed");
    h.get_by_label("Expand guide.md");
    assert!(h.query_by_label_contains("+  base  ").is_none());
    assert!(
        h.state()
            .review
            .patch
            .as_ref()
            .unwrap()
            .view
            .matches_patch(&original)
    );
    click(&mut h, "Staged");
    ready(&mut h);
    h.get_by_label_contains("+bravo");
    assert!(h.query_by_label("Mark a.txt as viewed").is_none());
    assert_eq!(snapshot(), initial);
    Ok(())
}
