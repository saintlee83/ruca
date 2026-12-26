use super::*;
use crate::{Store, configure_style, right_sidebar::Activity};
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    fs,
    time::{Duration, Instant},
};

fn git(path: &Path, args: &[&str]) -> io::Result<Vec<u8>> {
    let result = Command::new("git")
        .current_dir(path)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=local@example.invalid",
        ])
        .args(args)
        .output()?;
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(result.stdout)
}

/// Makes `root` a repository that names programs for Git to start, with `a` changed in it. The
/// file that each of them writes.
#[cfg(unix)]
pub(crate) fn spied(root: &Path) -> io::Result<PathBuf> {
    git(root, &["init", "-q", "-b", "main"])?;
    fs::write(root.join(".gitattributes"), "a filter=spy\n")?;
    fs::write(root.join("a"), "one\n")?;
    git(root, &["add", "."])?;
    git(root, &["commit", "-qm", "Example"])?;
    // As long as before: Git has to compare what is in it.
    fs::write(root.join("a"), "two\n")?;
    let ran = root.join(".git/ran");
    let filter = format!("echo >'{}'; cat", ran.display());
    let monitor = format!("echo >'{}'; printf 'token\\0'", ran.display());
    for (setting, program, asked) in [
        ("filter.spy.clean", filter, "status"),
        ("core.fsmonitor", monitor, "ls-files"),
    ] {
        git(root, &["config", setting, &program])?;
        git(root, &[asked])?;
        fs::remove_file(&ran)?;
    }
    Ok(ran)
}

fn repository(root: &Path, dirs: &[&str]) -> io::Result<PathBuf> {
    let repo = root.join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    for path in [
        "README.md",
        "apps/all.md",
        "apps/one/first.md",
        "apps/one/sub/second.md",
        "docs/two words/guide.md",
        "scripts/other.md",
    ] {
        fs::create_dir_all(repo.join(path).parent().unwrap())?;
        fs::write(repo.join(path), path)?;
    }
    git(&repo, &["add", "."])?;
    git(&repo, &["commit", "-q", "-m", "Example"])?;
    let mut args = vec!["sparse-checkout", "set", "--cone", "--"];
    args.extend_from_slice(dirs);
    git(&repo, &args)?;
    ruca_workspace::canonical_path(&repo)
}

fn settle(tree: &mut Explorer, ctx: &egui::Context) -> io::Result<()> {
    let until = Instant::now() + Duration::from_secs(90);
    loop {
        tree.poll_scope(ctx, true)?;
        tree.poll(ctx)?;
        let scoped = tree.scope.pending.is_none() && tree.scope.checked;
        if scoped && tree.settled() && tree.marking.is_none() {
            return Ok(());
        }
        assert!(Instant::now() < until, "sparse folder read timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn sole_folder_rebases_only_view_depth_and_keeps_dirty_edits_and_git_unchanged() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let repo = repository(temp.path(), &["apps/one"])?;
    fs::write(repo.join("apps/one/first.md"), "changed on disk")?;
    fs::write(repo.join("apps/one/extra.txt"), "untracked")?;
    let mut tree = Explorer::open(&repo)?;
    let ctx = egui::Context::default();
    let before = git(&repo, &["status", "--porcelain", "-z"])?;
    let index = fs::read(repo.join(".git/index"))?;
    settle(&mut tree, &ctx)?;
    assert_eq!(tree.display_root(), Path::new("apps/one"));
    let rows = tree.rows();
    assert!(
        rows.iter()
            .all(|row| row.depth == 0 && row.path.starts_with("apps/one"))
    );
    assert!(
        rows.iter()
            .any(|row| row.path == Path::new("apps/one/first.md"))
    );
    let first = PathBuf::from("apps/one/first.md");
    assert_eq!(tree.mark(&first, false), Some('M'));
    tree.preview(first.clone())?;
    tree.documents[0].text.push_str(" (unsaved)");
    tree.toggle(Path::new("apps/one/sub"));
    tree.settle()?;
    assert!(
        tree.rows()
            .iter()
            .any(|row| row.depth == 1 && row.path.ends_with("second.md"))
    );
    tree.collapse_all();
    assert!(!tree.rows().is_empty());
    assert!(tree.rows().iter().all(|row| row.depth == 0));
    tree.reveal(Path::new("README.md"));
    assert_eq!(tree.display_root(), Path::new(""));
    assert_eq!(tree.scope.back.as_deref(), Some(Path::new("apps/one")));
    tree.set_root(Path::new("apps/one"))?;
    assert!(tree.scope.back.is_none());
    tree.refresh();
    settle(&mut tree, &ctx)?;
    assert_eq!(tree.documents[0].text, "changed on disk (unsaved)");
    assert!(tree.documents[0].dirty());
    assert_eq!(fs::read_to_string(repo.join(&first))?, "changed on disk");
    assert_eq!(
        fs::read_to_string(repo.join("apps/one/extra.txt"))?,
        "untracked"
    );
    assert!(!repo.join("scripts").exists());
    assert_eq!(fs::read(repo.join(".git/index"))?, index);
    assert_eq!(git(&repo, &["status", "--porcelain", "-z"])?, before);
    Ok(())
}

#[test]
fn only_valid_existing_directories_from_the_active_cone_can_be_selected() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let repo = repository(temp.path(), &["apps/one", "not-present"])?;
    let mut tree = Explorer::open(&repo)?;
    let ctx = egui::Context::default();
    settle(&mut tree, &ctx)?;
    let choices = tree.scope.choices.as_ref().unwrap();
    assert_eq!(choices.directories, [PathBuf::from("apps/one")]);
    assert!(choices.note.is_some());
    assert_eq!(tree.display_root(), Path::new(""));
    for invalid in [
        "..",
        "/etc",
        "..\\outside",
        "apps/./one",
        "apps/../docs",
        ".git",
        "C:/temp",
        "apps//one",
        "a\nfile",
        "apps/one/.git",
    ] {
        assert!(safe_folder(invalid.as_bytes()).is_none(), "{invalid}");
    }
    assert!(tree.set_root(Path::new("apps")).is_err());
    assert!(tree.set_root(Path::new("not-present")).is_err());
    assert!(tree.set_root(Path::new("../repo")).is_err());
    assert_eq!(
        safe_folder("프로젝트/자료".as_bytes()),
        Some(Path::new("프로젝트/자료"))
    );
    tree.set_root(Path::new("apps/one"))?;
    git(
        &repo,
        &["sparse-checkout", "set", "--no-cone", "--", "apps/one"],
    )?;
    tree.refresh();
    settle(&mut tree, &ctx)?;
    assert_eq!(tree.display_root(), Path::new(""));
    assert!(tree.scope.choices.as_ref().unwrap().directories.is_empty());
    git(&repo, &["sparse-checkout", "disable"])?;
    tree.refresh();
    settle(&mut tree, &ctx)?;
    assert!(tree.scope.choices.is_none());
    Ok(())
}

#[test]
fn a_chosen_root_takes_the_place_of_the_old_one_once_it_is_read() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let repo = repository(temp.path(), &["apps/one", "docs/two words"])?;
    let mut tree = Explorer::open(&repo)?;
    let ctx = egui::Context::default();
    settle(&mut tree, &ctx)?;
    let before = tree.rows().len();
    tree.set_root(Path::new("apps/one"))?;
    // Never an empty tree in between.
    assert_eq!(tree.display_root(), Path::new(""));
    assert_eq!(tree.rows().len(), before);
    // The last choice wins over one still on its way.
    tree.set_root(Path::new("docs/two words"))?;
    settle(&mut tree, &ctx)?;
    assert_eq!(tree.display_root(), Path::new("docs/two words"));
    assert_eq!(tree.rows().len(), 1);
    // One that cannot be read any more leaves the tree where it is, and says so.
    tree.set_root(Path::new("apps/one"))?;
    fs::remove_dir_all(repo.join("apps/one"))?;
    assert!(tree.settle().is_err());
    assert_eq!(tree.display_root(), Path::new("docs/two words"));
    // What is shown for a tab outside the folder comes before a folder on its way.
    fs::create_dir(repo.join("apps/one"))?;
    tree.set_root(Path::new("apps/one"))?;
    tree.reveal(Path::new("README.md"));
    tree.settle()?;
    assert_eq!(tree.display_root(), Path::new(""));
    Ok(())
}

fn window(root: &Path, repo: &Path) -> io::Result<Harness<'static, Desktop>> {
    let store = Store::new(root.join("state"));
    store.add(repo)?;
    let mut app = Desktop::new(store)?;
    app.activity = Activity::Explorer;
    app.right_sidebar_open = true;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1280., 850.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    for _ in 0..150 {
        h.run_steps(2);
        if h.query_by_label("Explorer root").is_some() {
            crate::tests::tree_read(&mut h);
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    Ok(h)
}

#[test]
fn rendered_picker_switches_root_and_remembers_an_explicit_choice_for_this_workspace()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let repo = repository(temp.path(), &["apps/one", "docs/two words"])?;
    let mut h = window(temp.path(), &repo)?;
    h.get_by_label("Explorer root").click();
    h.run_steps(3);
    h.get_by_label("docs/two words").click();
    h.run_steps(2);
    crate::tests::tree_read(&mut h);
    let scoped = Path::new("docs/two words");
    assert_eq!(h.state().explorer.as_ref().unwrap().display_root(), scoped);
    h.get_by_label("guide.md");
    assert!(h.query_by_label("README.md").is_none());
    let mut again = Explorer::open(&repo)?;
    settle(&mut again, &h.ctx)?;
    assert_eq!(again.display_root(), scoped);
    h.state_mut()
        .explorer
        .as_mut()
        .unwrap()
        .reveal(Path::new("README.md"));
    h.run_steps(3);
    h.get_by_label("README.md");
    h.get_by_label("Back to docs/two words").click();
    h.run_steps(3);
    h.get_by_label("guide.md");
    h.get_by_label("Repository root").click();
    h.run_steps(3);
    h.get_by_label("README.md");
    assert_eq!(h.state().workspace.as_ref(), Some(&repo));
    assert!(!repo.join("scripts").exists());
    Ok(())
}

#[test]
fn a_folder_that_a_link_leads_to_is_selected_outside_the_chosen_root() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let repo = repository(temp.path(), &["apps/one", "docs/two words"])?;
    let mut h = window(temp.path(), &repo)?;
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.set_root(Path::new("docs/two words"))?;
    h.run_steps(2);
    crate::tests::tree_read(&mut h);
    assert!(h.query_by_label("apps").is_none());
    let place = crate::terminal::LinkedPlace {
        workspace: h.state().workspace.clone().unwrap(),
        source: crate::terminal::Source {
            path: "apps/one/sub".into(),
            position: None,
        },
        folder: true,
    };
    let ctx = h.ctx.clone();
    h.state_mut().visit_place(&ctx, place);
    h.run_steps(2);
    crate::tests::tree_read(&mut h);
    h.get_by_label("sub");
    assert_eq!(h.state().tree_selection, [Path::new("apps/one/sub")]);
    Ok(())
}

#[cfg(unix)]
#[test]
fn links_replacing_a_checked_folder_or_its_ancestor_are_never_followed() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let repo = repository(temp.path(), &["apps/one", "docs/two words"])?;
    let mut tree = Explorer::open(&repo)?;
    let ctx = egui::Context::default();
    settle(&mut tree, &ctx)?;
    let chosen = Path::new("apps/one");
    tree.set_root(chosen)?;
    tree.settle()?;
    assert_eq!(tree.display_root(), chosen);
    fs::rename(repo.join("apps"), repo.join("renamed-apps"))?;
    std::os::unix::fs::symlink(repo.join("renamed-apps"), repo.join("apps"))?;
    tree.set_options(false, true, false);
    tree.settle()?;
    assert_eq!(tree.display_root(), Path::new(""));
    assert!(tree.set_root(chosen).is_err());
    settle(&mut tree, &ctx)?;
    assert_eq!(tree.display_root(), Path::new(""));
    assert_eq!(
        tree.scope.choices.as_ref().unwrap().directories,
        [PathBuf::from("docs/two words")]
    );
    assert!(tree.set_root(chosen).is_err());
    assert_eq!(
        fs::read_to_string(repo.join("renamed-apps/one/first.md"))?,
        "apps/one/first.md"
    );
    Ok(())
}

#[test]
fn linked_worktree_choices_follow_its_own_git_checkout_and_refresh_when_it_changes()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let original = repository(temp.path(), &["apps/one"])?;
    git(
        &original,
        &["worktree", "add", "-q", "-b", "review", "../other"],
    )?;
    let other = ruca_workspace::canonical_path(&temp.path().join("other"))?;
    git(
        &other,
        &["sparse-checkout", "set", "--cone", "--", "docs/two words"],
    )?;
    let ctx = egui::Context::default();
    let mut main = Explorer::open(&original)?;
    let mut linked = Explorer::open(&other)?;
    settle(&mut main, &ctx)?;
    settle(&mut linked, &ctx)?;
    assert_eq!(main.display_root(), Path::new("apps/one"));
    assert_eq!(linked.display_root(), Path::new("docs/two words"));
    git(
        &other,
        &["sparse-checkout", "set", "--cone", "--", "scripts"],
    )?;
    linked.refresh();
    settle(&mut linked, &ctx)?;
    assert!(linked.display_root().as_os_str().is_empty());
    assert!(linked.set_root(Path::new("docs/two words")).is_err());
    linked.set_root(Path::new("scripts"))?;
    linked.settle()?;
    assert!(
        linked
            .rows()
            .iter()
            .any(|r| r.path == Path::new("scripts/other.md"))
    );
    assert_eq!(main.display_root(), Path::new("apps/one"));
    Ok(())
}

#[test]
fn background_actions_and_unanchored_clipboard_pastes_target_the_displayed_directory()
-> io::Result<()> {
    use egui::{Event, Modifiers, PointerButton};
    let temp = tempfile::tempdir()?;
    let repo = repository(temp.path(), &["apps/one", "docs/two words"])?;
    let mut h = window(temp.path(), &repo)?;
    let pos = h.get_by_label("README.md").rect().center();
    for pressed in [true, false] {
        let input = h.input_mut();
        input.modifiers = Modifiers::COMMAND;
        input.events.extend([
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::COMMAND,
            },
        ]);
        h.step();
    }
    h.input_mut().modifiers = Modifiers::NONE;
    h.run_steps(3);
    h.input_mut().events.push(Event::Copy);
    h.run_steps(3);
    assert!(h.state().file_copy.can_paste());
    h.get_by_label("Explorer root").click();
    h.run_steps(3);
    h.get_by_label("apps/one").click();
    h.run_steps(2);
    crate::tests::tree_read(&mut h);
    assert!(h.state().tree_selection.is_empty());
    assert!(h.state().tree_anchor.is_none());
    h.get_by_label("Explorer background").click();
    h.run_steps(3);
    assert!(h.state().search.tree_focused(&h.ctx));
    let paste = egui_winit::clipboard::paste_event(&h.ctx, None, false).expect("focused tree");
    h.input_mut().events.push(paste);
    let target = repo.join("apps/one/README.md");
    for _ in 0..200 {
        h.run_steps(3);
        if !h.state().file_copy.pasting() && target.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(fs::read_to_string(&target)?, "README.md");
    assert!(!repo.join("README copy.md").exists());
    h.get_by_label("Explorer background").click_secondary();
    h.run_steps(3);
    h.get_by_label("New File").click();
    h.run_steps(3);
    assert!(
        matches!(&h.state().prompt,Some(crate::sidebar::Prompt::Create{directory,..}) if directory==Path::new("apps/one"))
    );
    Ok(())
}
