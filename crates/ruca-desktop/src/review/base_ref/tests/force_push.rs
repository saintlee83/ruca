use super::*;
use egui_kittest::kittest::NodeT;

/// Presses the last button of this name: the one in the dialog, not one behind it.
pub(super) fn press(h: &mut Window, label: &str) {
    // A dialog that grew is centred again in the next frame.
    h.run_steps(2);
    let at = h
        .query_all_by_label(label)
        .last()
        .unwrap_or_else(|| panic!("no {label}"))
        .rect()
        .center();
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.run_steps(1);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    h.run_steps(3);
}

pub(super) fn open(h: &mut Window, menu: &str, item: &str) {
    press(h, menu);
    label(h, item);
    press(h, item);
}

/// The window on `topic`, whose pushed commit was taken back and is staged to be made anew, and
/// the remote.
fn taken_back(root: &Path) -> io::Result<(Window, PathBuf, PathBuf)> {
    let (mut h, path, _) = fixture(root)?;
    let remote = root.join("remote.git");
    git(root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
    let url = remote.to_str().unwrap();
    git(&path, &["remote", "add", "origin", url]);
    git(&path, &["push", "-q", "-u", "origin", "main", "topic"]);
    for (key, value) in [
        ("user.name", "Test"),
        ("user.email", "test@example.invalid"),
        ("commit.gpgSign", "false"),
    ] {
        git(&path, &["config", key, value]);
    }
    git(&path, &["reset", "-q", "--soft", "main"]);
    h.state_mut().review.invalidate();
    label(&mut h, "Staged changes, 1 files");
    h.state_mut().review.actions.message = "again".into();
    finish_reads(&mut h);
    Ok((h, path, remote))
}

#[test]
fn a_force_push_names_what_it_replaces_and_waits_for_its_own_answer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, remote) = taken_back(root.path())?;
    let there = || git(&remote, &["rev-parse", "topic"]);
    let pushed = there();
    let more = "More commit and remote actions";
    for answer in ["Cancel", "Commit & Force Push"] {
        open(&mut h, more, "Commit & Force Push…");
        label(&mut h, "It replaces 1 commit on origin/topic:");
        h.get_by_label(
            "What is staged is committed first. Then the branch topic is pushed to origin/topic.",
        );
        h.get_by_label_contains(" Test: feature");
        assert_eq!(there(), pushed);
        press(&mut h, answer);
        finish_reads(&mut h);
    }
    wait(&mut h, "the push", |h| !h.state().review.actions.busy());
    let head = git(&path, &["rev-parse", "HEAD"]);
    assert_eq!(there(), head);
    assert_eq!(git(&path, &["log", "-1", "--format=%s"]), "again");
    assert_eq!(
        git(&path, &["rev-parse", "HEAD~1"]),
        git(&path, &["rev-parse", "main"])
    );
    assert!(h.state().review.actions.message.is_empty());

    // The plain force push asks in the same way.
    git(&path, &["commit", "-q", "--amend", "-m", "reworded"]);
    h.state_mut().review.invalidate();
    label(&mut h, "Force Push…");
    finish_reads(&mut h);
    press(&mut h, "Force Push…");
    label(&mut h, "It replaces 1 commit on origin/topic:");
    crate::controls::dialog_tests::fits_small(&mut h, "Cancel");
    assert_eq!(there(), head);
    press(&mut h, "Force Push");
    wait(&mut h, "the push", |h| !h.state().review.actions.busy());
    assert_eq!(there(), git(&path, &["rev-parse", "HEAD"]));
    finish_reads(&mut h);

    // With many commits to name, the answers stay in a small window.
    for _ in 0..9 {
        git(&path, &["commit", "-q", "--allow-empty", "-m", "part"]);
    }
    git(&path, &["push", "-q", "origin", "topic"]);
    git(&path, &["reset", "-q", "--hard", "HEAD~9"]);
    git(&path, &["commit", "-q", "--amend", "-m", "again"]);
    h.state_mut().review.invalidate();
    label(&mut h, "Force Push…");
    finish_reads(&mut h);
    press(&mut h, "Force Push…");
    label(&mut h, "It replaces 10 commits on origin/topic:");
    crate::controls::dialog_tests::fits_small(&mut h, "Cancel");
    press(&mut h, "Cancel");
    Ok(())
}

// A shell plays the server that never answers.
#[cfg(unix)]
#[test]
fn a_force_push_and_the_question_before_it_can_be_left() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, remote) = taken_back(root.path())?;
    let there = || git(&remote, &["rev-parse", "topic"]);
    let pushed = there();
    let asked = root.path().join("asked");
    let stall = format!("echo $$ >'{}'; exec sleep 300;", asked.display());
    git(&path, &["config", "remote.origin.uploadpack", &stall]);
    open(&mut h, "More remote actions", "Force Push…");
    label(&mut h, "Asking the remote where the branch is…");
    let server = || fs::read_to_string(&asked).ok()?.trim().parse::<i32>().ok();
    wait(&mut h, "the question", |_| server().is_some());
    let server = server().unwrap();
    press(&mut h, "Cancel");
    // SAFETY: signal 0 only asks whether the process is there.
    wait(&mut h, "its end", |_| unsafe { libc::kill(server, 0) } != 0);

    git(&path, &["config", "--unset", "remote.origin.uploadpack"]);
    let stall = ["config", "remote.origin.receivepack", "exec sleep 300;"];
    git(&path, &stall);
    open(&mut h, "More remote actions", "Force Push…");
    label(&mut h, "It replaces 1 commit on origin/topic:");
    press(&mut h, "Force Push");
    label(&mut h, "Stop");
    press(&mut h, "Stop");
    let told = "The push was stopped. topic on origin is as it was";
    wait(&mut h, told, |h| h.query_by_label_contains(told).is_some());
    assert!(h.query_by_label("Push blocked").is_none());
    assert_eq!(there(), pushed);
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn a_message_or_a_file_that_comes_while_it_asks_is_not_taken_along() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, remote) = taken_back(root.path())?;
    let ids = |path: &Path| git(path, &["rev-parse", "topic"]);
    let (own, pushed) = (ids(&path), ids(&remote));
    open(
        &mut h,
        "More commit and remote actions",
        "Commit & Force Push…",
    );
    label(&mut h, "It replaces 1 commit on origin/topic:");
    let written = Job::start(&h.ctx, || Ok("written meanwhile".to_owned()));
    h.state_mut().review.actions.drafting = Some(("again".into(), written));
    std::thread::sleep(Duration::from_millis(200));
    h.run_steps(5);
    assert_eq!(h.state().review.actions.message, "again");
    fs::write(path.join("private"), "of an agent")?;
    git(&path, &["add", "private"]);
    press(&mut h, "Commit & Force Push");
    label(&mut h, "Commit blocked");
    h.get_by_label_contains("What is staged changed since it was shown");
    assert_eq!((ids(&path), ids(&remote)), (own, pushed));
    assert_eq!(h.state().review.actions.message, "again");
    finish_reads(&mut h);
    Ok(())
}

#[test]
fn a_default_branch_is_not_offered_to_be_replaced() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = fixture(root.path())?;
    git(
        root.path(),
        &["init", "-q", "--bare", "-b", "topic", "remote.git"],
    );
    let remote = root.path().join("remote.git");
    git(
        &path,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git(&path, &["push", "-q", "-u", "origin", "topic"]);
    git(&path, &["config", "user.name", "Test"]);
    git(&path, &["config", "user.email", "test@example.invalid"]);
    git(&path, &["remote", "set-head", "origin", "topic"]);
    git(&path, &["reset", "-q", "--soft", "main"]);
    h.state_mut().review.invalidate();
    label(&mut h, "Staged changes, 1 files");
    h.state_mut().review.actions.message = "again".into();
    finish_reads(&mut h);
    press(&mut h, "More commit and remote actions");
    label(
        &mut h,
        "You rewrote commits that the remote's default branch has",
    );
    assert!(h.query_by_label("Commit & Force Push…").is_none());
    assert!(h.query_by_label("Commit & Push").is_none());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    // Fetched before the default changed, it is offered. The remote's own word still holds.
    git(&path, &["remote", "set-head", "origin", "--delete"]);
    h.state_mut().review.invalidate();
    finish_reads(&mut h);
    open(
        &mut h,
        "More commit and remote actions",
        "Commit & Force Push…",
    );
    label(
        &mut h,
        "topic is the default branch of origin. Commit & Force Push does not replace its commits.",
    );
    let confirm = h.get_by_label("Commit & Force Push");
    assert!(confirm.accesskit_node().is_disabled());
    press(&mut h, "Cancel");
    assert!(
        h.query_by_label_contains("is the default branch of")
            .is_none()
    );
    finish_reads(&mut h);
    Ok(())
}
