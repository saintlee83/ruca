use super::*;
use crate::{
    Desktop, Store,
    right_sidebar::Activity,
    tabs::{Tab, Tabs},
};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_workspace::comparison::file::{Source, SubmoduleView, Target};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

const SUB: &str = "deps/lib one";
type Window = Harness<'static, Desktop>;

fn git(path: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(path)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn repo(root: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let parent = root.join("parent");
    let child = parent.join(SUB);
    fs::create_dir_all(&child)?;
    git(&parent, &["init", "-q", "-b", "main"]);
    git(&child, &["init", "-q", "-b", "main"]);
    fs::write(child.join("file.txt"), "base\n")?;
    fs::write(child.join("moved"), "stable\n")?;
    git(&child, &["add", "."]);
    git(&child, &["commit", "-qm", "base"]);
    fs::write(
        parent.join(".gitmodules"),
        format!("[submodule \"one\"]\n\tpath = {SUB}\n\turl = ../local\n"),
    )?;
    git(&parent, &["add", ".gitmodules", SUB]);
    git(&parent, &["commit", "-qm", "parent"]);
    fs::write(child.join("file.txt"), "submodule commit\n")?;
    git(&child, &["mv", "moved", "renamed"]);
    git(&child, &["commit", "-qam", "next"]);
    git(&parent, &["add", SUB]);
    fs::write(child.join("file.txt"), "index content\n")?;
    git(&child, &["add", "file.txt"]);
    fs::write(child.join("file.txt"), "working content\n")?;
    fs::create_dir(child.join("new"))?;
    fs::write(child.join("new/note.txt"), "new file\n")?;
    Ok((parent, child))
}

fn target(status: &submodule::Status, staged: bool, path: &str, kind: &str) -> Target {
    status
        .entries
        .iter()
        .filter(|e| e.path() == path)
        .filter_map(|e| e.comparison(SUB, staged))
        .find(|target| {
            matches!(
                (&target.source, kind),
                (
                    Source::Submodule {
                        view: SubmoduleView::Index,
                        ..
                    },
                    "index"
                ) | (
                    Source::Submodule {
                        view: SubmoduleView::Working,
                        ..
                    },
                    "working"
                ) | (
                    Source::Submodule {
                        view: SubmoduleView::Untracked,
                        ..
                    },
                    "untracked"
                ) | (
                    Source::Submodule {
                        view: SubmoduleView::Commits { .. },
                        ..
                    },
                    "range"
                )
            )
        })
        .unwrap_or_else(|| panic!("no {kind} for {path}"))
}

#[test]
fn a_staged_gitlink_compares_its_real_commits_and_working_children_are_independent()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (parent, child) = repo(temp.path())?;
    let snapshot = || {
        (
            git(&parent, &["ls-files", "--stage"]),
            git(&child, &["ls-files", "--stage"]),
            git(&child, &["status", "--porcelain"]),
        )
    };
    let before = snapshot();
    let tracked = submodule::tracked(
        &parent,
        vec![SUB.into(), ".gitmodules".into(), "deps".into()],
    )?;
    assert_eq!(tracked, HashSet::from([SUB.to_owned()]));
    let staged = submodule::expanded_status(&parent, Path::new(SUB), true)?;
    let committed = target(&staged, true, "file.txt", "range");
    let data = committed.read(&parent)?.text;
    assert!(data.contains("+submodule commit") && !data.contains("index content"));
    let rename = target(&staged, true, "renamed", "range");
    assert_eq!(rename.old_path.as_deref(), Some("deps/lib one/moved"));
    assert!(rename.read(&parent)?.text.contains("rename to renamed"));
    let working = submodule::expanded_status(&parent, Path::new(SUB), false)?;
    for (path, kind, add, absent) in [
        ("file.txt", "index", "+index content", "+working content"),
        (
            "file.txt",
            "working",
            "+working content",
            "+submodule commit",
        ),
        ("new/note.txt", "untracked", "+new file", "+working content"),
    ] {
        let item = target(&working, false, path, kind);
        let restored: Target = serde_json::from_str(&serde_json::to_string(&item)?)?;
        assert_eq!(restored, item);
        let text = restored.read(&parent)?.text;
        assert!(text.contains(add) && !text.contains(absent), "{text}");
    }
    assert_eq!(before, snapshot());
    git(&parent, &["restore", "--staged", "--", SUB]);
    assert!(committed.read(&parent).is_err());
    let moved = submodule::expanded_status(&parent, Path::new(SUB), false)?;
    for (kind, added) in [("index", "+index content"), ("working", "+working content")] {
        assert!(
            target(&moved, false, "file.txt", kind)
                .read(&parent)?
                .text
                .contains(added)
        );
    }
    assert!(
        target(&moved, false, "file.txt", "range")
            .read(&parent)?
            .text
            .contains("+submodule commit")
    );
    Ok(())
}

#[test]
fn a_renamed_child_can_have_a_working_edit_at_its_new_path() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (parent, child) = repo(temp.path())?;
    git(&child, &["mv", "renamed", "current"]);
    fs::write(child.join("current"), "new work\n")?;
    let status = submodule::expanded_status(&parent, Path::new(SUB), false)?;
    let index = target(&status, false, "current", "index");
    let working = target(&status, false, "current", "working");
    assert_eq!(index.old_path.as_deref(), Some("deps/lib one/renamed"));
    assert!(index.read(&parent)?.text.contains("rename to current"));
    assert_eq!(working.old_path, None);
    let patch = working.read(&parent)?.text;
    assert!(patch.contains("+new work") && patch.contains("-stable"));
    Ok(())
}

#[test]
fn a_gitlink_copy_excludes_the_source_modification_in_either_sort_order() -> io::Result<()> {
    for dest in ["a-copy", "z-copy"] {
        let temp = tempfile::tempdir()?;
        let (parent, child) = repo(temp.path())?;
        git(&parent, &["commit", "-qm", "point at child"]);
        fs::copy(child.join("renamed"), child.join(dest))?;
        fs::write(child.join("renamed"), "source changed separately\n")?;
        git(&child, &["add", "renamed", dest]);
        git(&child, &["commit", "-qm", "make a copy"]);
        for staged in [false, true] {
            if staged {
                git(&parent, &["add", SUB]);
            }
            let status = submodule::expanded_status(&parent, Path::new(SUB), staged)?;
            let copy = target(&status, staged, dest, "range");
            assert_eq!(copy.old_path.as_deref(), Some("deps/lib one/renamed"));
            let text = copy.read(&parent)?.text;
            assert_eq!(text.matches("diff --git ").count(), 1, "{text}");
            assert!(
                text.contains("copy from renamed") && text.contains(&format!("copy to {dest}")),
                "{text}"
            );
            assert!(!text.contains("+source changed separately"));
            assert!(
                target(&status, staged, "renamed", "range")
                    .read(&parent)?
                    .text
                    .contains("+source changed separately")
            );
        }
    }
    Ok(())
}

#[test]
fn refreshing_drops_a_late_result_for_a_module_that_no_longer_exists() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (parent, _) = repo(root.path())?;
    let key = Key::new(SUB, true);
    let mut modules = Modules::default();
    let ctx = egui::Context::default();
    let ready = submodule::expanded_status(&parent, Path::new(SUB), true)?;
    modules.expanded.insert(key.clone(), Children::default());
    modules.pending = Some((key, 0, Job::start(&ctx, move || Ok(ready))));
    let start = Instant::now();
    while modules.pending.is_some() {
        modules.poll(&ctx, &parent, 2, &Status::default());
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::yield_now();
    }
    assert!(modules.expanded.is_empty());
    assert!(modules.roots.is_empty());
    Ok(())
}

#[test]
fn stale_and_unavailable_submodules_do_not_open_a_neighbouring_file_or_initialize_a_checkout()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (parent, child) = repo(temp.path())?;
    let working = submodule::expanded_status(&parent, Path::new(SUB), false)?;
    let mut item = target(&working, false, "new/note.txt", "untracked");
    let original = item.clone();
    for bad in [
        "deps/lib one other/new/note.txt",
        "deps/lib one/../other",
        "deps/lib one/.git/config",
        ".gitmodules",
    ] {
        item.path = bad.into();
        assert!(!item.valid());
        assert!(item.read(&parent).is_err());
    }
    let mut staged = original.clone();
    if let Source::Submodule { staged, .. } = &mut staged.source {
        *staged = true;
    }
    assert!(!staged.valid());
    fs::rename(&child, temp.path().join("unused"))?;
    fs::create_dir(&child)?;
    assert!(original.read(&parent).is_err());
    assert!(fs::read_dir(child)?.next().is_none());
    Ok(())
}

fn wait(h: &mut Window, label: &str) {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        h.run_steps(2);
        if h.query_all_by_label_contains(label).next().is_some() {
            return;
        }
        assert!(Instant::now() < until, "Missing {label}");
        std::thread::sleep(Duration::from_millis(12));
    }
}

#[test]
fn opening_and_collapsing_one_parent_row_never_stages_its_children() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (parent, child) = repo(root.path())?;
    let store = Store::new(root.path().join("state"));
    store.add(&parent)?;
    let mut app = Desktop::new(store)?;
    let workspace = app.workspace.clone().unwrap();
    app.benches
        .insert(workspace.clone(), Tabs::new(vec![Tab::Chat], 0));
    app.right_sidebar_open = true;
    app.activity = Activity::SourceControl;
    app.settings.source_control_tree = false;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1440., 1000.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    let before = (
        git(&parent, &["ls-files", "--stage"]),
        git(&child, &["ls-files", "--stage"]),
    );
    wait(&mut h, "Expand unstaged submodule");
    assert!(h.state().review.submodules.pending.is_none());
    assert!(h.state().review.submodules.expanded.is_empty());
    assert!(
        h.query_by_label("Unstaged · deps/lib one/file.txt")
            .is_none()
    );
    h.get_by_label("Expand unstaged submodule deps/lib one")
        .click();
    wait(&mut h, "Unstaged · deps/lib one/file.txt");
    assert!(matches!(h.state().front_tab(), Some(Tab::Chat)));
    h.get_by_label("Expand staged submodule deps/lib one");
    h.get_by_label("Untracked · deps/lib one/new/note.txt");
    h.get_by_label("Unstaged · deps/lib one/file.txt").click();
    wait(&mut h, "+working content");
    assert!(h.state().review.listed.picked.is_empty());
    h.get_by_label("Collapse unstaged submodule deps/lib one")
        .click();
    h.run_steps(3);
    assert!(
        h.query_by_label("Unstaged · deps/lib one/file.txt")
            .is_none()
    );
    h.state_mut().settings.source_control_tree = true;
    h.run_steps(3);
    h.get_by_label("Expand staged submodule deps/lib one")
        .click();
    wait(&mut h, "Commits · deps/lib one/renamed");
    h.get_by_label("Commits · deps/lib one/renamed").click();
    wait(&mut h, "Staged submodule");
    assert!(
        matches!(h.state().front_tab(),Some(Tab::Diff(tab)) if tab.target.path=="deps/lib one/renamed")
    );
    assert_eq!(
        before,
        (
            git(&parent, &["ls-files", "--stage"]),
            git(&child, &["ls-files", "--stage"])
        )
    );
    Ok(())
}

#[test]
fn discard_all_takes_the_files_and_leaves_a_submodule_beside_them() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (parent, child) = repo(root.path())?;
    fs::write(parent.join("scratch"), "text\n")?;
    let store = Store::new(root.path().join("state"));
    store.add(&parent)?;
    let mut app = Desktop::new(store)?;
    app.right_sidebar_open = true;
    app.activity = Activity::SourceControl;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1440., 1000.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    wait(&mut h, "Expand unstaged submodule");
    h.get_by_label("Discard all").click();
    h.run_steps(3);
    crate::review::wait_for_discard(&mut h);
    h.get_by_label("Discard").click();
    let until = Instant::now() + Duration::from_secs(20);
    while parent.join("scratch").exists() {
        h.run_steps(2);
        assert!(Instant::now() < until, "scratch was not discarded");
        std::thread::sleep(Duration::from_millis(12));
    }
    assert_eq!(
        fs::read_to_string(child.join("file.txt"))?,
        "working content\n"
    );
    Ok(())
}

#[test]
fn discard_all_names_the_repositories_it_leaves_and_takes_the_rest() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (parent, _) = repo(root.path())?;
    fs::write(parent.join("scratch"), "text\n")?;
    // Git lists the files of a worktree whose repository is gone, but not those of a clone.
    fs::create_dir(parent.join("stale"))?;
    fs::write(parent.join("stale/.git"), "gitdir: missing\n")?;
    fs::write(parent.join("stale/work"), "only copy\n")?;
    fs::create_dir(parent.join("clone"))?;
    git(&parent.join("clone"), &["init", "-q", "-b", "main"]);
    fs::write(parent.join("clone/work"), "only copy\n")?;
    let store = Store::new(root.path().join("state"));
    store.add(&parent)?;
    let mut app = Desktop::new(store)?;
    app.right_sidebar_open = true;
    app.activity = Activity::SourceControl;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1440., 1000.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    wait(&mut h, "Expand unstaged submodule");
    // A row offers only what the worker would not refuse, and says why.
    for (row, why) in [
        ("deps/lib one", Some("This is a submodule.")),
        ("stale/work", Some("a Git repository of its own")),
        ("scratch", None),
    ] {
        // The submodule has a staged row too, further down.
        h.get_all_by_label(row)
            .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
            .unwrap()
            .hover();
        h.run_steps(3);
        let label = format!("Discard {row}");
        let discard = h.get_by_label(&label);
        assert_eq!(
            discard.accesskit_node().is_disabled(),
            why.is_some(),
            "{row}"
        );
        discard.hover();
        h.run_steps(60);
        let said = why.unwrap_or("Discard scratch");
        assert!(
            h.query_all_by_label_contains(said).next().is_some(),
            "{row}"
        );
    }
    h.get_by_label("Discard all").click();
    h.run_steps(3);
    h.get_by_label_contains("repositories of their own: clone, stale.");
    crate::review::wait_for_discard(&mut h);
    h.get_by_label("Discard").click();
    let until = Instant::now() + Duration::from_secs(20);
    while parent.join("scratch").exists() {
        h.run_steps(2);
        assert!(Instant::now() < until, "scratch was not discarded");
        std::thread::sleep(Duration::from_millis(12));
    }
    for name in ["stale/work", "clone/work"] {
        assert_eq!(fs::read_to_string(parent.join(name))?, "only copy\n");
    }
    // They are known without a gap while a newer status is looked into.
    let status = " M deps/lib one\0?? scratch\0?? stale/work\0";
    let status = crate::review::parse_status(status);
    let mut modules = Modules {
        roots: ["deps/lib one".to_owned()].into(),
        nested: ["stale".to_owned()].into(),
        ..Default::default()
    };
    modules.poll(&h.ctx, &parent, 2, &status);
    let discard = modules.discard(status.unstaged.iter());
    assert_eq!(discard.paths, [PathBuf::from("scratch")]);
    Ok(())
}

#[test]
fn a_repository_that_was_not_known_as_one_yet_is_left_out_of_the_question() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (parent, child) = repo(root.path())?;
    fs::write(parent.join("scratch"), "text\n")?;
    let store = Store::new(root.path().join("state"));
    store.add(&parent)?;
    let mut app = Desktop::new(store)?;
    app.right_sidebar_open = true;
    app.activity = Activity::SourceControl;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1440., 1000.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    wait(&mut h, "Expand unstaged submodule");
    // As asked in the moment before that was found out.
    let asked = |paths: &[&str]| Discard {
        paths: paths.iter().map(PathBuf::from).collect(),
        modified: vec![SUB.into()],
        ..Default::default()
    };
    let (go, wait_for) = std::sync::mpsc::channel::<()>();
    let review = &mut h.state_mut().review;
    let (roots, nested) = (review.submodules.roots.clone(), BTreeSet::new());
    review.submodules.identified = None;
    let generation = review.status.generation;
    let found = Job::start(&h.ctx, move || {
        let _ = wait_for.recv();
        Ok((roots, nested))
    });
    let review = &mut h.state_mut().review;
    review.submodules.identifying = Some((generation, found));
    review.discarding = Some(asked(&[SUB, "scratch"]));
    h.run_steps(3);
    assert!(h.get_by_label("Discard").accesskit_node().is_disabled());
    go.send(()).unwrap();
    crate::review::wait_for_discard(&mut h);
    h.get_by_label_contains("repositories of their own: deps/lib one.");
    h.get_by_label("Discard").click();
    let until = Instant::now() + Duration::from_secs(60);
    while parent.join("scratch").exists() {
        h.run_steps(2);
        assert!(Instant::now() < until, "scratch was not discarded");
        std::thread::sleep(Duration::from_millis(12));
    }
    let kept = fs::read_to_string(child.join("file.txt"))?;
    assert_eq!(kept, "working content\n");
    // Alone it is no question at all.
    crate::job::calm::settle(&mut h);
    h.state_mut().review.discarding = Some(asked(&[SUB]));
    h.run_steps(2);
    assert!(h.state().review.discarding.is_none());
    h.get_by_label_contains("Discard its changes there");
    Ok(())
}

#[test]
fn a_file_in_the_place_of_a_submodule_can_be_discarded() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (parent, child) = repo(root.path())?;
    fs::rename(&child, root.path().join("away"))?;
    fs::write(&child, "in its place\n")?;
    let store = Store::new(root.path().join("state"));
    store.add(&parent)?;
    let mut app = Desktop::new(store)?;
    app.right_sidebar_open = true;
    app.activity = Activity::SourceControl;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1440., 1000.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    // The staged commit of the submodule is still one, the file beside it is not.
    wait(&mut h, "Expand staged submodule");
    assert!(
        h.query_by_label_contains("Expand unstaged submodule")
            .is_none()
    );
    h.get_all_by_label(SUB)
        .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .unwrap()
        .hover();
    h.run_steps(3);
    h.get_by_label(&format!("Discard {SUB}")).click();
    h.run_steps(3);
    crate::review::wait_for_discard(&mut h);
    h.get_by_label("Discard").click();
    let until = Instant::now() + Duration::from_secs(20);
    while !child.is_dir() {
        assert!(Instant::now() < until, "the file was not discarded");
        std::thread::sleep(Duration::from_millis(12));
        h.run_steps(2);
    }
    // Git makes the empty folder of a submodule that is not checked out.
    assert_eq!(fs::read_dir(&child)?.count(), 0);
    Ok(())
}
