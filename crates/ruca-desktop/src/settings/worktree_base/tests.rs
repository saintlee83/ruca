use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use std::{fs, path::Path, process::Command, time::Instant};

fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(repo)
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
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn repo(root: &Path, store: &Store, name: &str, branch: &str) -> io::Result<Project> {
    let dir = root.join(name);
    fs::create_dir(&dir)?;
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["commit", "-qm", "base", "--allow-empty"]);
    git(&dir, &["branch", branch]);
    store.add(&dir)
}

type Window = Harness<'static, crate::Desktop>;

fn setup(root: &Path) -> io::Result<(Window, Project, Project)> {
    let store = Store::new(root.join("state"));
    let first = repo(root, &store, "one", "feature/first")?;
    let other = repo(root, &store, "two", "feature/second")?;
    git(&first.path, &["tag", "feature/first"]);
    git(
        &first.path,
        &["update-ref", "refs/remotes/origin/topic", "HEAD"],
    );
    let mut app = crate::Desktop::new(store)?;
    app.settings_project = Some(app.project_page(first.clone()));
    let mut h = Harness::builder()
        .with_size(egui::vec2(910., 1040.))
        .build_state(
            |ctx, app: &mut crate::Desktop| {
                egui::CentralPanel::default().show(ctx, |ui| app.project_settings(ui));
            },
            app,
        );
    crate::configure_style(&h.ctx);
    h.run_steps(3);
    Ok((h, first, other))
}

fn query(h: &mut Window, text: &str) {
    h.state_mut()
        .settings_project
        .as_mut()
        .unwrap()
        .base_picker
        .query = text.into();
    h.run_steps(2);
}
fn wait(h: &mut Window, name: &str) {
    let deadline = Instant::now() + Duration::from_secs(12);
    while h.query_by_label(name).is_none() {
        assert!(Instant::now() < deadline, "missing {name}");
        h.run_steps(4);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn selecting_a_ref_pins_its_exact_name_and_use_primary_clears_only_that_project() -> io::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let (mut h, first, other) = setup(tmp.path())?;
    let store = h.state().store.clone();
    h.get_by_label("Following the primary branch");
    h.state_mut().settings_project.as_mut().unwrap().name = "Draft name".into();
    query(&mut h, "feature");
    wait(&mut h, "refs/heads/feature/first");
    h.get_by_label("refs/tags/feature/first").click();
    h.run_steps(4);
    h.get_by_label("Pinned for this repo");
    assert_eq!(
        store.repo_settings(&first.path)?.base_ref.as_deref(),
        Some("refs/tags/feature/first")
    );
    assert_eq!(store.get(&first.path)?.name, "one");
    assert_eq!(
        h.state().settings_project.as_ref().unwrap().name,
        "Draft name"
    );
    assert!(
        h.state()
            .settings_project
            .as_ref()
            .unwrap()
            .base_picker
            .query
            .is_empty()
    );
    query(&mut h, "topic");
    wait(&mut h, "origin/topic");
    h.get_by_label("origin/topic").click();
    h.run_steps(3);
    assert_eq!(
        store.repo_settings(&first.path)?.base_ref.as_deref(),
        Some("refs/remotes/origin/topic")
    );
    assert!(store.repo_settings(&other.path)?.base_ref.is_none());
    h.get_by_label("Use Primary").click();
    h.run_steps(3);
    assert!(store.repo_settings(&first.path)?.base_ref.is_none());
    h.get_by_label("Following the primary branch");
    Ok(())
}

#[test]
fn late_results_and_a_deleted_choice_never_change_the_wrong_base() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, first, other) = setup(tmp.path())?;
    query(&mut h, "feature");
    wait(&mut h, "refs/heads/feature/first");
    git(&first.path, &["branch", "-D", "feature/first"]);
    h.get_by_label("refs/heads/feature/first").click();
    h.run_steps(3);
    assert!(
        h.state()
            .settings_project
            .as_ref()
            .unwrap()
            .base_picker
            .error
            .is_some()
    );
    assert!(
        h.state()
            .store
            .repo_settings(&first.path)?
            .base_ref
            .is_none()
    );
    query(&mut h, "topic");
    let next = h.state().project_page(other.clone());
    h.state_mut().settings_project = Some(next);
    query(&mut h, "feature");
    wait(&mut h, "feature/second");
    assert!(h.query_by_label("origin/topic").is_none());
    assert!(h.query_by_label("refs/heads/feature/first").is_none());
    let commit = git(&other.path, &["rev-parse", "HEAD"]);
    query(&mut h, &commit);
    h.get_by_label("Use exact ref or commit").click();
    h.run_steps(3);
    assert_eq!(
        h.state().store.repo_settings(&other.path)?.base_ref,
        Some(commit)
    );
    Ok(())
}

#[test]
fn composing_and_out_of_bounds_queries_do_not_start_git_readers() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::new(temp.path().join("state"));
    let project = repo(temp.path(), &store, "one", "feature")?;
    let ctx = egui::Context::default();
    let mut picker = Picker::default();
    for (query, composing) in [
        ("한".to_owned(), false),
        ("a".repeat(QUERY_BYTES + 1), false),
        ("한글".to_owned(), true),
    ] {
        picker.query = query;
        picker.composing = composing;
        picker.update(&ctx, &store, &project, 0.);
        picker.update(&ctx, &store, &project, 1.);
        assert!(picker.pending.is_none() && picker.shown.is_none());
    }
    Ok(())
}
