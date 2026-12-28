//! Over a real temporary repository. Nothing is fetched and no agent is started.
use super::*;
use eframe::egui;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use std::{fs, process::Command, time::Instant};

struct Window {
    conflicts: Conflicts,
    root: PathBuf,
    local: String,
    pull: Pull,
    revision: Revision,
    latest: Option<String>,
    request: Option<Request>,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .env("HOME", dir)
        .env("GIT_CONFIG_GLOBAL", dir.join("none"))
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {error}");
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

fn commit(dir: &Path, files: &[&str], text: &str) -> String {
    for name in files {
        fs::write(dir.join(name), text).unwrap();
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "x"]);
    git(dir, &["rev-parse", "HEAD"])
}

/// A branch that conflicts with main in both files, of which `origin/main` only has the first.
/// Returns main's last commit too.
fn window(root: &Path) -> (Harness<'static, Window>, String) {
    git(root, &["init", "-q", "-b", "main"]);
    commit(root, &["a.txt", "b.txt"], "one\n");
    git(root, &["checkout", "-q", "-b", "topic"]);
    let head = commit(root, &["a.txt", "b.txt"], "branch\n");
    git(root, &["checkout", "-q", "main"]);
    let old = commit(root, &["a.txt"], "main\n");
    git(root, &["update-ref", "refs/remotes/origin/main", &old]);
    let new = commit(root, &["b.txt"], "main\n");
    git(root, &["checkout", "-q", "topic"]);
    let item = json!({"id": 1, "number": 23, "title": "Work", "state": "open",
        "html_url": "https://github.com/example/demo/pull/23",
        "head": {"ref": "topic", "sha": head},
        "base": {"ref": "main", "sha": old, "repo": {"full_name": "example/demo"}}});
    let state = Window {
        conflicts: Conflicts::default(),
        root: root.to_owned(),
        local: head,
        pull: super::super::parse(&item).unwrap(),
        revision: Revision::from_item("example/demo", 23, &item).unwrap(),
        latest: Some("d".repeat(40)),
        request: None,
    };
    let mut h = Harness::builder()
        .with_size(egui::vec2(320.0, 700.0))
        .build_state(
            |ctx, w: &mut Window| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let conflict = Conflict {
                        revision: &w.revision,
                        base: "main",
                        latest: w.latest.as_deref(),
                        read: Instant::now(),
                    };
                    let local = Some(&*w.local);
                    let shown = &mut w.conflicts;
                    let (request, _) = shown.show(ui, &w.root, local, &w.pull, &conflict);
                    w.request = request.or(w.request.take());
                });
            },
            state,
        );
    crate::configure_style(&h.ctx);
    h.run_steps(2);
    (h, new)
}

fn wait(h: &mut Harness<'_, Window>, text: &str) {
    let deadline = Instant::now() + Duration::from_secs(90);
    while h.query_by_label_contains(text).is_none() {
        assert!(Instant::now() < deadline, "{text:?} never came");
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
    h.run_steps(2);
}

#[test]
fn the_files_come_with_the_age_of_the_base_and_a_way_to_renew_it() {
    let root = tempfile::tempdir().unwrap();
    let (mut h, new) = window(root.path());
    wait(&mut h, "1 conflicting file");
    h.get_by_label_contains("1 commit behind main");
    h.get_by_label_contains("The copy of main here is out of date.");
    h.get_by_label("a.txt");
    assert!(h.query_by_label("b.txt").is_none());
    h.get_by_label("Fetch main").click();
    h.run_steps(2);
    let wanted = h.state_mut().conflicts.wanted.take();
    assert!(wanted.is_some_and(|(_, base)| base == "main"));

    // What GitHub has is here now.
    h.state_mut().latest = Some(new);
    wait(&mut h, "2 conflicting files");
    h.get_by_label_contains("2 commits behind main");
    h.get_by_label("This is main as GitHub had it just now.");
    h.get_by_label("b.txt");
    assert!(h.query_by_label("Fetch main").is_none());

    // Nor is it known where GitHub has it, which is not said as if it were.
    h.state_mut().latest = None;
    wait(&mut h, "The copy of main here may be out of date.");
}

#[test]
fn only_the_commit_of_the_pull_request_goes_to_an_agent() {
    let root = tempfile::tempdir().unwrap();
    let (mut h, _) = window(root.path());
    wait(&mut h, "1 conflicting file");
    h.get_by_label("Resolve with AI").click();
    h.run_steps(2);
    assert!(h.state_mut().request.take().is_some());
    h.state_mut().local = "e".repeat(40);
    h.run_steps(2);
    h.get_by_label_contains("Push or pull first");
    let button = h.get_by_label("Resolve with AI");
    assert!(button.accesskit_node().is_disabled());
}

#[test]
fn conflicts_that_git_does_not_find_and_a_base_never_fetched_are_said() {
    let root = tempfile::tempdir().unwrap();
    let (mut h, _) = window(root.path());
    wait(&mut h, "1 conflicting file");
    // The branch is its own base here.
    h.state_mut().latest = Some(h.state().local.clone());
    wait(&mut h, "Git finds none here");
    git(
        root.path(),
        &["update-ref", "-d", "refs/remotes/origin/main"],
    );
    h.state_mut().latest = None;
    wait(&mut h, "main was never fetched here");
    h.get_by_label("Fetch main");
}

#[test]
fn a_merge_that_took_too_long_is_tried_again_only_with_another_base() {
    let root = tempfile::tempdir().unwrap();
    let (mut h, new) = window(root.path());
    wait(&mut h, "1 conflicting file");
    let conflicts = &mut h.state_mut().conflicts;
    conflicts.found = Some(Err(io::Error::new(io::ErrorKind::TimedOut, "Too slow.")));
    conflicts.again();
    h.run_steps(2);
    assert!(h.state().conflicts.reading.is_none());
    h.get_by_label("Too slow.");
    h.state_mut().latest = Some(new);
    wait(&mut h, "2 conflicting files");
}

#[test]
fn a_pull_request_of_upstream_is_merged_with_upstreams_branch_and_not_the_forks() {
    let root = tempfile::tempdir().unwrap();
    let (mut h, new) = window(root.path());
    wait(&mut h, "1 conflicting file");
    h.state_mut().pull.remote = "upstream";
    wait(&mut h, "upstream/main was never fetched here");
    h.get_by_label("Fetch upstream/main").click();
    h.run_steps(2);
    let wanted = h.state_mut().conflicts.wanted.take();
    assert!(wanted.is_some_and(|(_, base)| base == "main"));
    git(
        root.path(),
        &["update-ref", "refs/remotes/upstream/main", &new],
    );
    h.state_mut().conflicts.found = None;
    h.state_mut().conflicts.again();
    wait(&mut h, "2 conflicting files");
    h.get_by_label_contains("2 commits behind upstream/main");
}
