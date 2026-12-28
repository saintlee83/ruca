use super::*;
use crate::{Desktop, configure_style, right_sidebar::Activity};
use egui_kittest::{Harness, kittest::Queryable};
use std::fs;

type Window = Harness<'static, Desktop>;

fn git(path: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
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
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn wait(h: &mut Window, description: &str, ready: impl Fn(&Window) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        h.run_steps(2);
        if ready(h) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {description}"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn label(h: &mut Window, name: &str) {
    wait(h, name, |h| h.query_by_label(name).is_some());
}

// A newly selected workspace starts several independent reads. Keep its
// temporary checkout alive until the panel has consumed all their results.
fn finish_reads(h: &mut Window) {
    wait(h, "the panel's Git reads", |h| {
        let review = &h.state().review;
        !matches!(h.state().front_tab(), Some(crate::tabs::Tab::Diff(file)) if file.busy())
            && !review.status.busy()
            && !review.diff.busy()
            && !(review.patch.as_ref()).is_some_and(|patch| patch.stack.reading())
            && !review.branch_scope.busy()
            && !review.totals.busy()
            && !review.commit_scope.busy()
            && review.counts_job.is_none()
            && review.commits_job.is_none()
            && review.sequence.is_none()
            && !review.force_push.busy()
    });
}

fn window(store: Store) -> io::Result<Window> {
    let mut app = Desktop::new(store)?;
    app.activity = Activity::SourceControl;
    app.right_sidebar_open = true;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1500., 1040.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    label(&mut h, "Uncommitted");
    finish_reads(&mut h);
    Ok(h)
}

fn fixture(root: &Path) -> io::Result<(Window, PathBuf, PathBuf)> {
    let path = root.join("project");
    let other = root.join("second");
    fs::create_dir(&path)?;
    git(&path, &["init", "-q", "-b", "main"]);
    fs::write(path.join("file"), "base\n")?;
    git(&path, &["add", "file"]);
    git(&path, &["commit", "-qm", "base"]);
    git(&path, &["switch", "-qc", "topic"]);
    fs::write(path.join("file"), "committed\n")?;
    git(&path, &["commit", "-qam", "feature"]);
    git(&path, &["branch", "release"]);
    git(
        &path,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "second",
            other.to_str().unwrap(),
            "main",
        ],
    );
    fs::write(path.join("file"), "working\n")?;
    fs::write(path.join("untracked.txt"), "new file\n")?;
    let store = Store::new(root.join("state"));
    store.add(&path)?;
    let h = window(store)?;
    let path = ruca_workspace::canonical_path(&path)?;
    assert_eq!(h.state().workspace.as_ref(), Some(&path));
    Ok((h, path, ruca_workspace::canonical_path(&other)?))
}

fn open_menu(h: &mut Window) {
    h.get_by_label("More source control actions").click();
    h.run_steps(3);
    h.get_by_label("Change Base Ref…").click();
    h.run_steps(4);
    assert!(
        h.state()
            .review
            .base_picker
            .as_ref()
            .is_some_and(|p| p.query.is_empty())
    );
}

fn query(h: &mut Window, text: &str) {
    h.input_mut()
        .events
        .push(egui::Event::Text(text.to_owned()));
    h.run_steps(2);
    assert_eq!(h.state().review.base_picker.as_ref().unwrap().query, text);
    wait(h, "search results", |h| {
        h.state()
            .review
            .base_picker
            .as_ref()
            .is_some_and(|p| p.results.is_some())
    });
}

fn pick(h: &mut Window, branch: &str) {
    open_menu(h);
    query(h, branch);
    h.get_by_label(branch).click();
    wait(h, "accepted selection", |h| {
        h.state().review.base_picker.is_none()
    });
}

#[test]
fn choosing_a_base_persists_only_in_its_worktree_and_keeps_local_changes() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, other) = fixture(root.path())?;
    let before = || {
        (
            git(&path, &["branch", "--show-current"]),
            git(&path, &["rev-parse", "HEAD"]),
            git(&path, &["ls-files", "--stage"]),
            git(&path, &["status", "--porcelain"]),
        )
    };
    let checkout = before();
    assert!(h.query_by_label("Committed file").is_none());
    h.get_by_label("All changes").click();
    label(&mut h, "Committed file");
    h.get_by_label("untracked.txt");
    pick(&mut h, "release");
    label(&mut h, "No committed changes since the base.");
    h.get_by_label("Compare to release");
    h.get_by_label("untracked.txt");
    assert_eq!(checkout, before());
    assert!(h.state().store.repo_settings(&path)?.base_ref.is_none());

    h.state_mut().select_workspace(other.clone());
    label(&mut h, "Branch second");
    assert!(!h.state().review.comparisons.contains_key(&other));
    h.get_by_label("Compare to repository default");
    assert!(h.query_by_label("Compare to release").is_none());
    h.state_mut().select_workspace(path.clone());
    label(&mut h, "Compare to release");
    let ctx = h.ctx.clone();
    finish_reads(&mut h);
    h.state_mut().save_state(&ctx);
    drop(h);

    let mut h = window(Store::new(root.path().join("state")))?;
    label(&mut h, "No committed changes since the base.");
    h.get_by_label("Compare to release").click();
    h.run_steps(4);
    h.get_by_label("Use Primary").click();
    label(&mut h, "Committed file");
    assert!(h.state().review.comparisons[&path].reference.is_none());
    assert_eq!(checkout, before());
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn view_all_committed_ignores_working_edits_and_the_changes_tab_follows_new_pins() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = fixture(root.path())?;
    h.get_by_label("All changes").click();
    label(&mut h, "Committed file");
    h.get_by_label("View all committed changes").click();
    let patch = |h: &Window, needle: &str| {
        let patch = h.state().review.patch.as_ref();
        patch.is_some_and(|patch| patch.stack.text().contains(needle))
    };
    wait(&mut h, "HEAD comparison", |h| patch(h, "+committed"));
    assert!(!patch(&h, "working"));
    h.get_by_label("Include uncommitted changes").click();
    wait(&mut h, "working tree comparison", |h| patch(h, "+working"));
    assert!(!patch(&h, "committed"));
    pick(&mut h, "release");
    wait(&mut h, "recomputed patch", |h| {
        patch(h, "-committed") && patch(h, "+working")
    });
    assert_eq!(
        h.state()
            .review
            .diff
            .revision
            .as_ref()
            .map(|rev| rev.reference.as_str()),
        Some("refs/heads/release")
    );
    assert_eq!(git(&path, &["branch", "--show-current"]), "topic");
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn invalid_deleted_cancelled_and_stale_dialog_choices_never_replace_a_pin() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, other) = fixture(root.path())?;
    pick(&mut h, "release");
    open_menu(&mut h);
    query(&mut h, "--output=unsafe");
    h.get_by_label("No matching branches found.");
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert!(h.state().review.base_picker.is_some());
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().review.base_picker.is_none());
    assert!(!path.join("unsafe").exists());

    open_menu(&mut h);
    query(&mut h, "main");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().review.base_picker.is_none());
    git(&path, &["branch", "disappearing", "main"]);
    open_menu(&mut h);
    query(&mut h, "disappearing");
    git(&path, &["branch", "-D", "disappearing"]);
    h.get_by_label("disappearing").click();
    wait(&mut h, "deleted branch error", |h| {
        h.state()
            .review
            .base_picker
            .as_ref()
            .is_some_and(|p| p.error.is_some())
    });
    let picker = h.state_mut().review.base_picker.as_mut().unwrap();
    picker.error = Some("This branch is gone. ".repeat(8));
    h.run_steps(4);
    crate::controls::dialog_tests::gets_low_again(&mut h);
    assert_eq!(
        h.state().review.comparisons[&path].reference.as_deref(),
        Some("refs/heads/release")
    );

    let ctx = h.ctx.clone();
    h.state_mut()
        .review
        .base_picker
        .as_mut()
        .unwrap()
        .validation = Some(Job::start(&ctx, || Ok("refs/heads/main".into())));
    h.state_mut().select_workspace(other.clone());
    label(&mut h, "Branch second");
    assert!(h.state().review.base_picker.is_none());
    assert!(!h.state().review.comparisons.contains_key(&other));
    assert_eq!(
        h.state().review.comparisons[&path].reference.as_deref(),
        Some("refs/heads/release")
    );
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn notes_action_expands_only_the_active_worktrees_notes() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, other) = fixture(root.path())?;
    h.state_mut().review.notes.insert(
        path.clone(),
        vec![Note {
            selected_text: None,
            start_line: None,
            source: None,
            path: "file".into(),
            line: 1,
            text: "Check this line".into(),
            sent: true,
        }],
    );
    h.run_steps(3);
    h.get_by_label("Collapse notes").click();
    h.run_steps(3);
    assert!(h.query_by_label("Check this line").is_none());
    h.get_by_label("More source control actions").click();
    h.run_steps(3);
    h.get_by_label("Notes 1").click();
    h.run_steps(4);
    h.get_by_label("Check this line");
    h.state_mut().select_workspace(other);
    label(&mut h, "Branch second");
    h.get_by_label("More source control actions").click();
    h.run_steps(3);
    assert!(h.query_by_label_contains("Notes").is_none());
    assert_eq!(h.state().review.notes[&path][0].text, "Check this line");
    finish_reads(&mut h);
    Ok(())
}

fn refresh_comparison(h: &mut Window) {
    h.get_by_label("More source control actions").click();
    h.run_steps(3);
    h.get_by_label("Refresh branch compare").click();
    h.run_steps(3);
}

#[test]
fn refresh_follows_the_pinned_branch_and_reports_its_removal_until_reset() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = fixture(root.path())?;
    pick(&mut h, "release");
    h.get_by_label("All changes").click();
    label(&mut h, "No committed changes since the base.");
    git(&path, &["branch", "-f", "release", "main"]);
    refresh_comparison(&mut h);
    label(&mut h, "Committed file");
    h.get_by_label("Uncommitted").click();
    h.run_steps(3);
    assert!(h.query_by_label("Committed file").is_none());
    h.get_by_label("untracked.txt");
    h.get_by_label("Compare to release");
    h.get_by_label("All changes").click();
    label(&mut h, "Committed file");

    git(&path, &["branch", "-D", "release"]);
    refresh_comparison(&mut h);
    label(&mut h, "Branch compare unavailable");
    h.get_by_label("Compare to release");
    h.get_by_label("untracked.txt");
    assert!(h.query_by_label("Committed file").is_none());
    h.get_by_label("Change Base Ref").click();
    h.run_steps(4);
    h.get_by_label("Use Primary").click();
    label(&mut h, "Committed file");
    label(&mut h, "Compare to main");
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn ime_commit_and_escape_do_not_accept_or_dismiss_the_picker() -> io::Result<()> {
    use egui::{Event, ImeEvent, Key};
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = fixture(root.path())?;
    git(&path, &["branch", "한글"]);
    open_menu(&mut h);
    h.input_mut().events.extend([
        Event::Ime(ImeEvent::Enabled),
        Event::Ime(ImeEvent::Preedit("한글".into())),
    ]);
    h.run_steps(2);
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert_eq!(h.state().review.base_picker.as_ref().unwrap().query, "한글");
    label(&mut h, "한글");
    h.input_mut()
        .events
        .push(Event::Ime(ImeEvent::Commit("한글".into())));
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert!(h.state().review.base_picker.is_some());
    assert!(!h.state().review.comparisons.contains_key(&path));
    label(&mut h, "한글");
    h.key_press(Key::Enter);
    label(&mut h, "Compare to 한글");
    assert_eq!(
        h.state().review.comparisons[&path].reference.as_deref(),
        Some("refs/heads/한글")
    );
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn ambiguous_short_names_require_an_explicit_choice_and_changed_queries_drop_old_rows()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = fixture(root.path())?;
    git(&path, &["branch", "origin/release", "main"]);
    git(
        &path,
        &["update-ref", "refs/remotes/origin/release", "HEAD"],
    );
    open_menu(&mut h);
    let top = h.get_by_label("Use Primary").rect().top();
    query(&mut h, "origin/release");
    h.run_steps(2);
    // Search results should grow below the field without moving a target
    // under the pointer just before the user picks a row.
    assert_eq!(h.get_by_label("Use Primary").rect().top(), top);
    h.get_by_label("refs/heads/origin/release");
    h.get_by_label("refs/remotes/origin/release");
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    h.get_by_label("Choose a matching branch from the list.");
    assert!(!h.state().review.comparisons.contains_key(&path));
    h.input_mut()
        .events
        .push(egui::Event::Text("-missing".into()));
    h.run_steps(2);
    assert!(h.query_by_label("refs/remotes/origin/release").is_none());
    label(&mut h, "No matching branches found.");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    open_menu(&mut h);
    query(&mut h, "origin/release");
    h.get_by_label("refs/remotes/origin/release").click();
    label(&mut h, "Compare to origin/release");
    assert_eq!(
        h.state().review.comparisons[&path].reference.as_deref(),
        Some("refs/remotes/origin/release")
    );
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn upstream_setting_is_followed_only_when_the_workspace_has_no_override() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = fixture(root.path())?;
    git(&path, &["branch", "--set-upstream-to=release"]);
    h.state_mut().settings.compare_upstream = true;
    h.get_by_label("All changes").click();
    label(&mut h, "No committed changes since the base.");
    label(&mut h, "Compare to release");
    pick(&mut h, "main");
    label(&mut h, "Committed file");
    h.get_by_label("Compare to main").click();
    h.run_steps(4);
    h.get_by_label("Use Primary").click();
    label(&mut h, "No committed changes since the base.");
    label(&mut h, "Compare to release");
    h.state_mut().settings.compare_upstream = false;
    label(&mut h, "Committed file");
    label(&mut h, "Compare to main");
    assert_eq!(
        git(&path, &["rev-parse", "--symbolic-full-name", "@{upstream}"]),
        "refs/heads/release"
    );
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn all_changes_applies_the_filter_and_tree_mode_to_both_sections() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = fixture(root.path())?;
    fs::create_dir(path.join("docs"))?;
    fs::write(path.join("docs/guide"), "guide\n")?;
    git(&path, &["add", "docs/guide"]);
    git(&path, &["commit", "-qm", "guide"]);
    h.state_mut().settings.source_control_tree = true;
    h.state_mut().review.filter = "GUIDE".into();
    h.get_by_label("All changes").click();
    label(&mut h, "Committed docs/guide");
    h.get_by_label("docs");
    assert!(h.query_by_label("untracked.txt").is_none());
    assert!(
        h.query_by_label_contains("No changed files match")
            .is_none()
    );
    h.state_mut().review.filter = "untracked".into();
    h.run_steps(3);
    h.get_by_label("untracked.txt");
    assert!(h.query_by_label("Committed docs/guide").is_none());
    assert!(
        h.query_by_label_contains("No changed files match")
            .is_none()
    );
    h.state_mut().review.filter = "absent".into();
    h.run_steps(3);
    h.get_by_label("No changed files match \"absent\"");
    finish_reads(&mut h);
    Ok(())
}

mod file_tabs;

mod commit_scope;
mod diverged;
mod force_push;
mod range_tests;
mod totals;

#[test]
fn stage_all_and_a_rebase_act_on_the_files_and_the_base_the_panel_shows() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = fixture(root.path())?;
    // The filter hides `file`, so Stage all leaves it as it is.
    h.state_mut().review.filter = "untracked".into();
    h.run_steps(2);
    h.get_by_label("Stage all").click();
    label(&mut h, "Staged changes, 1 files");
    assert_eq!(
        git(&path, &["diff", "--cached", "--name-only"]),
        "untracked.txt"
    );
    h.state_mut().review.filter.clear();
    git(&path, &["reset", "-q", "--hard"]);

    // The pinned branch moved on its remote and was not fetched since.
    let (origin, writer) = (root.path().join("origin"), root.path().join("writer"));
    let (origin_name, writer_name) = (origin.to_str().unwrap(), writer.to_str().unwrap());
    git(&path, &["clone", "-q", "--bare", ".", origin_name]);
    git(&path, &["remote", "add", "origin", origin_name]);
    git(&path, &["fetch", "-q", "origin"]);
    git(
        &path,
        &["clone", "-q", "-b", "release", origin_name, writer_name],
    );
    git(
        &writer,
        &["commit", "-q", "--allow-empty", "-m", "released"],
    );
    git(&writer, &["push", "-q", "origin", "release"]);
    for (key, value) in [
        ("user.name", "Test"),
        ("user.email", "test@example.invalid"),
    ] {
        git(&path, &["config", key, value]);
    }
    let pinned = Selection {
        reference: Some("refs/remotes/origin/release".into()),
        all_changes: false,
    };
    h.state_mut()
        .review
        .comparisons
        .insert(path.clone(), pinned);
    // What the panel reads again after staging and after the changes above moves its buttons.
    crate::job::calm::settle(&mut h);
    h.get_by_label("More remote actions").click();
    h.run_steps(3);
    h.get_by_label("Rebase from Base").click();
    wait(&mut h, "the rebase", |h| {
        h.query_by_label_contains("Rebased onto origin/release")
            .is_some()
    });
    assert_eq!(git(&path, &["log", "-1", "--format=%s"]), "released");
    finish_reads(&mut h);

    // The remote's default branch was renamed. The first fetch after that drops it here and leaves
    // `origin/HEAD` pointing at nothing, as the second one finds it.
    git(&path, &["remote", "set-head", "origin", "release"]);
    git(&writer, &["push", "-q", "origin", ":release"]);
    for _ in 0..2 {
        assert_eq!(
            base_commit(&path, None, &Online::default())?.0,
            "origin/main"
        );
    }
    let pinned = Some("refs/remotes/origin/release".into());
    let gone = base_commit(&path, pinned, &Online::default()).unwrap_err();
    assert!(gone.to_string().contains("Change Base Ref"), "{gone}");
    Ok(())
}

#[test]
fn a_section_of_hundreds_of_files_lists_every_one_and_draws_those_in_view() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = fixture(root.path())?;
    let name = |n: usize| format!("new{n:03}.txt");
    for n in 0..900 {
        fs::write(path.join(name(n)), "")?;
    }
    h.state_mut().review.invalidate();
    wait(&mut h, "the new files", |h| {
        h.query_by_label_contains(&name(0)).is_some()
    });
    let drawn = |h: &Window| h.query_all_by_label_contains("new").count();
    assert!((10..200).contains(&drawn(&h)), "{} rows", drawn(&h));
    let pos = h.get_by_label_contains(&name(0)).rect().center();
    h.input_mut().events.extend([
        egui::Event::PointerMoved(pos),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -1e6),
            modifiers: Default::default(),
        },
    ]);
    h.run_steps(4);
    assert!(h.query_by_label_contains(&name(0)).is_none());
    let label = name(899);
    let last = h.get_by_label_contains(&label);
    assert!(h.ctx.screen_rect().contains_rect(last.rect()));
    last.click();
    h.run_steps(3);
    assert!(
        matches!(h.state().front_tab(), Some(crate::tabs::Tab::Diff(file)) if file.target.path == label)
    );
    finish_reads(&mut h);
    Ok(())
}
