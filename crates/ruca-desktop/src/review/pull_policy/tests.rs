use super::*;
use crate::{Desktop, right_sidebar::Activity};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_workspace::Store;
use std::{
    fs, io,
    path::PathBuf,
    time::{Duration, Instant},
};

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
        "Git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn settle(h: &mut Window) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        h.run_steps(2);
        let review = &h.state().review;
        if review.parsed.is_some()
            && !review.status.busy()
            && review.counts_job.is_none()
            && review.commits_job.is_none()
            && review.sequence.is_none()
            && !review.force_push.busy()
            && h.query_by_label("More remote actions")
                .is_some_and(|item| !item.accesskit_node().is_disabled())
        {
            return;
        }
        assert!(Instant::now() < deadline, "source control stayed busy");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn fixture(root: &Path) -> io::Result<(Window, PathBuf, PathBuf)> {
    let repo = root.join("repo");
    let other = root.join("second");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("base"), "base\n")?;
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "base"]);
    git(&repo, &["switch", "-qc", "upstream"]);
    fs::write(repo.join("remote"), "remote\n")?;
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "upstream"]);
    git(&repo, &["switch", "-q", "main"]);
    fs::write(repo.join("local"), "local\n")?;
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "local"]);
    // A local tracking branch exercises the real pull with no network.
    git(&repo, &["branch", "--set-upstream-to=upstream"]);
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "second",
            other.to_str().unwrap(),
        ],
    );
    let store = Store::new(root.join("state"));
    store.add(&repo)?;
    let mut app = Desktop::new(store)?;
    app.activity = Activity::SourceControl;
    app.right_sidebar_open = true;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1440., 1040.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    settle(&mut h);
    h.get_by_label("Sync");
    Ok((
        h,
        ruca_workspace::canonical_path(&repo)?,
        ruca_workspace::canonical_path(&other)?,
    ))
}

#[test]
fn a_refused_sync_shows_the_reason_and_copies_each_command_without_running_it() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, repo, other) = fixture(tmp.path())?;
    let read = || {
        (
            git(&repo, &["rev-parse", "HEAD"]),
            git(&repo, &["rev-parse", "upstream"]),
            git(&repo, &["ls-files", "--stage"]),
            fs::read(repo.join(".git/config")).unwrap(),
        )
    };
    let original = read();
    h.get_by_label("Sync").click();
    settle(&mut h);
    h.get_by_label("Pull needs a policy");
    h.get_by_label("Diverged");
    h.get_by_label_contains("do not say how to bring them together");
    assert!(h.query_by_label("Fix with AI").is_none());
    for (action, command) in [
        (
            "Copy merge pull policy command",
            "git config pull.ff true && git config pull.rebase false",
        ),
        (
            "Copy rebase pull policy command",
            "git config pull.ff true && git config pull.rebase true",
        ),
        (
            "Copy fast-forward only pull policy command",
            "git config pull.ff only",
        ),
    ] {
        h.get_by_label(command);
        let rect = h.get_by_label(action).rect();
        h.get_by_label(action).click();
        h.run_steps(1);
        assert!(
            h.output()
                .platform_output
                .commands
                .contains(&egui::OutputCommand::CopyText(command.to_owned())),
            "{action} at {rect:?} did not copy the expected command. Now at {:?}, output {:?}",
            h.get_by_label(action).rect(),
            h.output().platform_output.commands
        );
        h.run_steps(3);
        assert_eq!(read(), original);
    }
    h.state_mut().select_workspace(other);
    settle(&mut h);
    assert!(h.query_by_label("Pull needs a policy").is_none());
    assert!(h.query_by_label("Copy merge pull policy command").is_none());
    Ok(())
}

#[test]
fn copied_policies_reconcile_after_a_previous_fast_forward_only_choice() -> io::Result<()> {
    for (choice, expected_parents) in [(0, 2), (1, 1)] {
        let tmp = tempfile::tempdir()?;
        let (_window, repo, _) = fixture(tmp.path())?;
        for command in [OPTIONS[2].2, OPTIONS[choice].2] {
            for step in command.split(" && ") {
                let args = step
                    .strip_prefix("git ")
                    .unwrap()
                    .split_ascii_whitespace()
                    .collect::<Vec<_>>();
                git(&repo, &args);
            }
        }
        git(&repo, &["pull", "--no-edit"]);
        let parents = git(&repo, &["log", "-1", "--format=%P"]);
        assert_eq!(parents.split_whitespace().count(), expected_parents);
        assert!(
            parents
                .split_whitespace()
                .any(|id| id == git(&repo, &["rev-parse", "upstream"]))
        );
        assert!(repo.join("local").is_file() && repo.join("remote").is_file());
    }
    Ok(())
}

#[test]
fn pull_from_the_menu_cannot_deliver_a_late_refusal_to_another_workspace() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, _, other) = fixture(tmp.path())?;
    h.get_by_label("More remote actions").click();
    h.run_steps(3);
    h.get_by_label("Pull").click();
    h.run_steps(1);
    h.state_mut().select_workspace(other);
    settle(&mut h);
    h.get_by_label("Branch second");
    assert!(h.query_by_label("Pull needs a policy").is_none());
    assert!(h.query_by_label_contains("divergent branches").is_none());
    Ok(())
}

#[test]
fn a_sync_goes_on_once_the_user_chose_how_and_then_by_the_setting() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, repo, _) = fixture(tmp.path())?;
    let remote = tmp.path().join("remote.git");
    git(tmp.path(), &["init", "-q", "--bare", "remote.git"]);
    git(
        &repo,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    for (key, value) in [
        ("user.name", "Test"),
        ("user.email", "test@example.invalid"),
        ("commit.gpgSign", "false"),
    ] {
        git(&repo, &["config", key, value]);
    }
    let head = || git(&repo, &["rev-parse", "HEAD"]);
    let own = head();
    h.get_by_label("Sync").click();
    settle(&mut h);
    assert_eq!(head(), own);
    // It was asked for this branch, and not while a merge is stopped.
    let mut shows = |offered: bool| {
        h.state_mut().review.invalidate();
        settle(&mut h);
        assert_eq!(h.query_by_label("Merge now").is_some(), offered);
    };
    git(&repo, &["switch", "-qc", "elsewhere"]);
    shows(false);
    git(&repo, &["switch", "-q", "main"]);
    shows(true);
    git(&repo, &["merge", "-q", "--no-commit", "upstream"]);
    shows(false);
    git(&repo, &["merge", "--abort"]);
    shows(true);
    h.get_by_label("Merge now").click();
    settle(&mut h);
    assert!(h.query_by_label("Pull needs a policy").is_none());
    h.get_by_label_contains("Merged ./upstream. Pushed origin/main.");
    assert_eq!(git(&repo, &["rev-parse", "HEAD^1"]), own);
    assert_eq!(git(&remote, &["rev-parse", "main"]), head());

    // With a setting nothing is asked. The branch tracks the local one again.
    git(&repo, &["reset", "-q", "--hard", &own]);
    git(&repo, &["branch", "--set-upstream-to=upstream"]);
    git(&repo, &["update-ref", "-d", "refs/remotes/origin/main"]);
    git(&repo, &["config", "pull.rebase", "true"]);
    h.state_mut().review.invalidate();
    settle(&mut h);
    h.get_by_label("More remote actions").click();
    h.run_steps(3);
    h.get_by_label("Pull").click();
    settle(&mut h);
    h.get_by_label_contains("Pulled ./upstream.");
    assert_eq!(
        git(&repo, &["rev-parse", "HEAD^"]),
        git(&repo, &["rev-parse", "upstream"])
    );
    Ok(())
}
