use super::*;
use egui_kittest::kittest::NodeT;

/// Presses the last button of this name: the one in the dialog, not one behind it.
fn press(h: &mut Window, label: &str) {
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

fn open(h: &mut Window, menu: &str, item: &str) {
    press(h, menu);
    label(h, item);
    press(h, item);
}

#[test]
fn a_force_push_names_what_it_replaces_and_waits_for_its_own_answer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, _) = fixture(root.path())?;
    let remote = root.path().join("remote.git");
    git(
        root.path(),
        &["init", "-q", "--bare", "-b", "main", "remote.git"],
    );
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
    let there = || git(&remote, &["rev-parse", "topic"]);
    let pushed = there();
    // The pushed commit is taken back, and its change made anew.
    git(&path, &["reset", "-q", "--soft", "main"]);
    h.state_mut().review.invalidate();
    label(&mut h, "Staged changes, 1 files");
    h.state_mut().review.actions.message = "again".into();
    finish_reads(&mut h);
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
    finish_reads(&mut h);
    open(&mut h, "More remote actions", "Force Push…");
    label(&mut h, "It replaces 1 commit on origin/topic:");
    assert_eq!(there(), head);
    press(&mut h, "Force Push");
    wait(&mut h, "the push", |h| !h.state().review.actions.busy());
    assert_eq!(there(), git(&path, &["rev-parse", "HEAD"]));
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
    git(&path, &["remote", "set-head", "origin", "topic"]);
    git(&path, &["reset", "-q", "--soft", "main"]);
    h.state_mut().review.invalidate();
    label(&mut h, "Staged changes, 1 files");
    h.state_mut().review.actions.message = "again".into();
    finish_reads(&mut h);
    press(&mut h, "More commit and remote actions");
    label(&mut h, "Commit & Push");
    std::thread::sleep(Duration::from_millis(500));
    h.run_steps(5);
    assert!(h.query_by_label("Commit & Force Push…").is_none());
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
