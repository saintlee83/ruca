use crate::{Desktop, tabs::Tab};
use eframe::egui;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

type Window = Harness<'static, Desktop>;

fn git(repo: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(repo)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A chat in a repository on `main`, with `feature`, and `other` checked out elsewhere.
fn chat(root: &Path) -> io::Result<(Window, PathBuf)> {
    let repo = root.join("repo");
    fs::create_dir(&repo)?;
    fs::write(repo.join("file"), "one\n")?;
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    git(&repo, &["branch", "feature"]);
    git(&repo, &["worktree", "add", "-q", "-b", "other", "../other"]);
    let store = ruca_workspace::Store::new(root.join("state"));
    store.add(&repo)?;
    let app = Desktop::new(store)?;
    app.composer_row.borrow_mut().machine = Some("Test machine".into());
    let mut h = Harness::builder()
        .with_size(egui::vec2(1500., 850.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    h.run_steps(2);
    let workspace = h.state().workspace.clone().unwrap();
    let tabs = h.state_mut().benches.entry(workspace).or_default();
    tabs.reveal(Tab::Chat);
    h.run_steps(3);
    Ok((h, repo))
}

#[track_caller]
fn wait(h: &mut Window, label: &str) {
    let until = Instant::now() + Duration::from_secs(30);
    while h.query_by_label(label).is_none() {
        let error = &h.state().error;
        assert!(Instant::now() < until, "missing {label}, error {error:?}");
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}

fn click(h: &mut Window, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

#[test]
fn the_row_names_the_machine_and_its_branch_picker_switches_the_checkout() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, repo) = chat(root.path())?;
    h.get_by_label("Test machine");
    // On one line, in Orca's order.
    let [machine, folder, branch] = ["Test machine", "Copy main", "Switch branch: main"]
        .map(|label| h.get_by_label(label).rect());
    assert!(machine.right() < folder.left() && folder.right() < branch.left());
    for part in [folder, branch] {
        assert!(
            (part.center().y - machine.center().y).abs() < 1.5,
            "{machine} {part}"
        );
    }
    let others = h.query_all_by_label("other").count();
    click(&mut h, "Switch branch: main");
    wait(&mut h, "feature");
    // Git refuses a second checkout of a branch, so the picker leaves it out.
    assert_eq!(h.query_all_by_label("other").count(), others);
    click(&mut h, "feature");
    wait(&mut h, "Switch branch: feature");
    assert_eq!(git(&repo, &["branch", "--show-current"]), "feature");
    assert!(h.state().error.is_none());
    Ok(())
}

#[test]
fn uncommitted_changes_hold_a_switch_back_but_not_a_new_branch() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, repo) = chat(root.path())?;
    // Changed after the menu read the checkout: the switch looks again.
    click(&mut h, "Switch branch: main");
    wait(&mut h, "feature");
    fs::write(repo.join("file"), "two\n")?;
    click(&mut h, "feature");
    let until = Instant::now() + Duration::from_secs(30);
    while h.state().error.is_none() {
        assert!(Instant::now() < until, "the switch was not refused");
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(5));
    }
    let why = "Commit or discard 1 changed file before switching branches.";
    assert!(h.state().error.as_ref().unwrap().ends_with(why));
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main");
    h.state_mut().error = None;
    // Opened again, the menu says so itself.
    click(&mut h, "Switch branch: main");
    wait(&mut h, why);
    assert!(h.get_by_label("feature").accesskit_node().is_disabled());
    h.state().composer_row.borrow_mut().query = "next".into();
    h.run_steps(2);
    click(&mut h, "Create branch next from main");
    wait(&mut h, "Switch branch: next");
    assert_eq!(git(&repo, &["branch", "--show-current"]), "next");
    assert_eq!(fs::read_to_string(repo.join("file"))?, "two\n");
    Ok(())
}

#[test]
fn a_working_agent_holds_every_switch_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (h, _) = chat(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let mut details = h.state().composer_details(&path).unwrap();
    assert!(!details.working);
    details.working = true;
    let mut row = Harness::builder()
        .with_size(egui::vec2(900., 500.))
        .build_ui(move |ui| details.show(ui, &path, false));
    row.get_by_label("Switch branch: main").click();
    let until = Instant::now() + Duration::from_secs(30);
    while row.query_by_label("feature").is_none() {
        assert!(Instant::now() < until, "the branches were not read");
        row.run_steps(2);
        std::thread::sleep(Duration::from_millis(5));
    }
    row.get_by_label("Wait for the agent to finish.");
    assert!(row.get_by_label("feature").accesskit_node().is_disabled());
    Ok(())
}
