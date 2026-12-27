//! A branch and its remote that have both moved on, and an operation Git stopped in.
use super::{
    force_push::{open, press},
    *,
};

fn text(h: &mut Window, text: &str) {
    wait(h, text, |h| h.query_by_label_contains(text).is_some());
}

fn identity(path: &Path) {
    for (key, value) in [
        ("user.name", "Test"),
        ("user.email", "test@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(path, &["config", key, value]);
    }
}

fn idle(h: &mut Window) {
    wait(h, "the change", |h| !h.state().review.actions.busy());
    finish_reads(h);
}

#[test]
fn after_a_rebase_from_the_base_the_old_commits_can_be_replaced() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, other) = fixture(root.path())?;
    let remote = root.path().join("remote.git");
    git(
        root.path(),
        &["init", "-q", "--bare", "-b", "main", "remote.git"],
    );
    let url = remote.to_str().unwrap();
    git(&path, &["remote", "add", "origin", url]);
    git(&path, &["checkout", "-q", "file"]);
    identity(&path);
    git(&path, &["push", "-q", "-u", "origin", "main", "topic"]);
    fs::write(other.join("newer"), "newer\n")?;
    git(&other, &["add", "newer"]);
    git(&other, &["commit", "-qm", "newer"]);
    git(&other, &["push", "-q", "origin", "second:main"]);
    let there = || git(&remote, &["rev-parse", "topic"]);
    let pushed = there();
    h.state_mut().review.invalidate();
    finish_reads(&mut h);
    open(&mut h, "More remote actions", "Rebase from Base");
    text(&mut h, "Rebased onto origin/main.");
    label(&mut h, "Force Push…");
    idle(&mut h);
    assert!(h.query_by_label("Sync").is_none());
    // The menu has no way that only fails, and a pull does not undo the rebase.
    press(&mut h, "More remote actions");
    label(&mut h, "Fetch");
    for hidden in ["Push", "Sync"] {
        assert!(h.query_by_label(hidden).is_none(), "{hidden}");
    }
    press(&mut h, "Pull");
    label(&mut h, "The remote has the old commits");
    idle(&mut h);
    assert_eq!(there(), pushed);

    // It is known after a restart, from what Git itself keeps.
    let store = Store::new(root.path().join("state"));
    drop(h);
    let mut h = window(store)?;
    label(&mut h, "Force Push…");
    finish_reads(&mut h);
    press(&mut h, "Force Push…");
    label(&mut h, "It replaces 1 commit on origin/topic:");
    assert_eq!(there(), pushed);
    press(&mut h, "Force Push");
    idle(&mut h);
    assert_eq!(there(), git(&path, &["rev-parse", "HEAD"]));
    assert!(h.query_by_label("Force Push…").is_none());

    // What someone else pushes meanwhile is nothing to push over.
    git(&path, &["commit", "-q", "--amend", "-m", "reworded"]);
    let theirs = ["commit-tree", "topic^{tree}", "-p", "topic", "-m", "theirs"];
    let theirs = git(&remote, &theirs);
    git(&remote, &["update-ref", "refs/heads/topic", &theirs]);
    git(&path, &["fetch", "-q"]);
    h.state_mut().review.invalidate();
    label(&mut h, "Sync");
    idle(&mut h);
    assert!(h.query_by_label("Force Push…").is_none());
    Ok(())
}

/// A window on `main`, which has a commit on the line that `feature` changed too.
fn conflicting(root: &Path) -> io::Result<(Window, PathBuf)> {
    let path = root.join("repo");
    fs::create_dir(&path)?;
    git(&path, &["init", "-q", "-b", "main"]);
    identity(&path);
    let commit = |text: &str| {
        fs::write(path.join("file"), format!("{text}\n")).unwrap();
        git(&path, &["add", "."]);
        git(&path, &["commit", "-qm", text]);
    };
    commit("base");
    git(&path, &["switch", "-qc", "feature"]);
    commit("feature");
    git(&path, &["switch", "-q", "main"]);
    commit("own");
    let store = Store::new(root.join("state"));
    store.add(&path)?;
    Ok((window(store)?, path))
}

fn pick(h: &mut Window, how: &str) {
    press(h, "Branch main");
    label(h, "feature");
    press(h, how);
    press(h, "feature");
}

#[test]
fn a_stopped_operation_names_its_step_and_what_leaving_it_takes_away() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path) = conflicting(root.path())?;
    let file = path.join("file");
    let read = || fs::read_to_string(&file).unwrap();

    pick(&mut h, "Merge");
    label(&mut h, "Merging");
    idle(&mut h);
    for answer in ["Cancel", "Abort"] {
        assert!(read().contains("<<<<<<<"));
        press(&mut h, "Abort merge…");
        label(&mut h, "Abort the merge?");
        text(&mut h, "Uncommitted changes to these files are lost");
        press(&mut h, answer);
    }
    idle(&mut h);
    assert!(h.query_by_label("Merging").is_none());
    assert_eq!(read(), "own\n");

    // The rebase stops the same way, and goes on once the file is settled and staged.
    let settled = |h: &mut Window, text: &str| {
        fs::write(&file, text).unwrap();
        git(&path, &["add", "file"]);
        h.state_mut().review.invalidate();
        finish_reads(h);
    };
    pick(&mut h, "Rebase onto");
    label(&mut h, "Rebasing");
    label(&mut h, "step 1 of 1");
    idle(&mut h);
    assert!(h.query_by_label("Continue").is_none());
    // Nothing goes to or comes from a remote until it is done.
    press(&mut h, "More remote actions");
    text(&mut h, "Finish or abort the rebase");
    assert!(h.query_by_label("Rebase from Base").is_none());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    settled(&mut h, "both\n");
    press(&mut h, "Continue");
    idle(&mut h);
    assert!(h.query_by_label("Rebasing").is_none());
    assert_eq!(git(&path, &["log", "--format=%s"]), "own\nfeature\nbase");
    assert_eq!(read(), "both\n");

    // Settled so that nothing is left of the step, it is skipped, and named before.
    git(&path, &["reset", "-q", "--hard", "feature~1"]);
    fs::write(path.join("first"), "first\n")?;
    git(&path, &["add", "first"]);
    git(&path, &["commit", "-qm", "first"]);
    fs::write(&file, "own\n")?;
    git(&path, &["commit", "-qam", "own"]);
    h.state_mut().review.invalidate();
    finish_reads(&mut h);
    pick(&mut h, "Rebase onto");
    label(&mut h, "Rebasing");
    idle(&mut h);
    settled(&mut h, "feature\n");
    text(&mut h, "This changes nothing here any more.");
    assert!(h.query_by_label("Continue").is_none());
    press(&mut h, "Skip…");
    label(&mut h, "Skip this step of the rebase?");
    label(&mut h, "This is then not in main any more:");
    press(&mut h, "Skip step");
    idle(&mut h);
    assert!(h.query_by_label("Rebasing").is_none());
    assert_eq!(git(&path, &["log", "--format=%s"]), "first\nfeature\nbase");

    // A `git am` that stopped is named, and aborted, as what it is.
    fs::write(&file, "later\n")?;
    git(&path, &["commit", "-qam", "later"]);
    let patches = ["format-patch", "-q", "-1", "-o", "../patches", "feature"];
    git(&path, &patches);
    let am = std::process::Command::new("git")
        .current_dir(&path)
        .args(["am", "-3", "../patches/0001-feature.patch"])
        .output()?;
    assert!(!am.status.success());
    h.state_mut().review.invalidate();
    label(&mut h, "Applying patches");
    finish_reads(&mut h);
    assert!(h.query_by_label("Rebasing").is_none());
    press(&mut h, "Abort git am…");
    label(&mut h, "Abort the git am?");
    text(&mut h, "What it did here so far is taken back.");
    press(&mut h, "Abort");
    idle(&mut h);
    assert!(h.query_by_label("Applying patches").is_none());
    assert_eq!(read(), "later\n");
    assert!(!path.join(".git/rebase-apply").exists());
    Ok(())
}
