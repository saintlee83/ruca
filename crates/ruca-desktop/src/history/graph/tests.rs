use super::*;
use crate::{
    Desktop, configure_style,
    tabs::{Tab, Tabs},
};
use egui::{Event, Key, Modifiers, PointerButton, accesskit::Role};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_workspace::Store;
use std::{
    fs,
    process::Command,
    time::{Duration, Instant},
};

type Window = Harness<'static, Desktop>;

fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(path)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "-c",
            "user.name=Jay Lee",
            "-c",
            "user.email=author@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn repo(root: &Path) -> io::Result<PathBuf> {
    let path = root.join("project");
    fs::create_dir(&path)?;
    git(&path, &["init", "-q", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Jay Lee"),
        ("user.email", "author@example.invalid"),
        ("commit.gpgSign", "false"),
    ] {
        git(&path, &["config", key, value]);
    }
    ruca_workspace::canonical_path(&path)
}

fn graph(h: &Window) -> &Graph {
    &h.state().graphs[h.state().workspace.as_ref().unwrap()]
}

fn wait(h: &mut Window, label: &str, ready: impl Fn(&Window) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        h.run_steps(3);
        if ready(h) {
            h.run_steps(2);
            return;
        }
        assert!(Instant::now() < deadline, "waiting for {label}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn settled(h: &mut Window) {
    wait(h, "the graph", |h| {
        let graph = graph(h);
        let looking = graph.listing.is_some() || graph.following.is_some() || graph.stale;
        // What Git did can be seen before the notice about it, which moves the rows.
        !looking && graph.reading.is_none() && graph.mutation.is_none()
    });
}

fn window(root: &Path, path: &Path) -> io::Result<Window> {
    let store = Store::new(root.join("state"));
    store.add(path)?;
    let mut app = Desktop::new(store)?;
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    app.benches
        .insert(path.to_owned(), Tabs::new(vec![Tab::Chat, Tab::Graph], 1));
    let mut h = Harness::builder()
        .with_size(egui::vec2(1400., 960.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    settled(&mut h);
    Ok(h)
}

fn fixture(root: &Path) -> io::Result<(Window, PathBuf)> {
    let path = repo(root)?;
    fs::write(path.join("initial"), "first\n")?;
    git(&path, &["add", "."]);
    git(
        &path,
        &[
            "commit",
            "-qm",
            "Root commit",
            "-m",
            "The full root message",
        ],
    );
    git(&path, &["tag", "initial-tag"]);
    git(&path, &["switch", "-qc", "side"]);
    fs::write(path.join("side"), "side work\n")?;
    git(&path, &["add", "."]);
    git(&path, &["commit", "-qm", "Add side"]);
    git(&path, &["switch", "-q", "main"]);
    git(&path, &["mv", "initial", "new name"]);
    git(&path, &["commit", "-qm", "Rename"]);
    git(
        &path,
        &[
            "merge",
            "--no-ff",
            "-q",
            "-m",
            "Merge subject",
            "-m",
            "Body with 한글\n\nLast line",
            "side",
        ],
    );
    fs::write(path.join("side"), "editor version\n")?;
    Ok((window(root, &path)?, path))
}

fn click(h: &mut Window, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

fn double(h: &mut Window, label: &str) {
    let pos = h.get_by_label(label).rect().center();
    h.input_mut().events.push(Event::PointerMoved(pos));
    for pressed in [true, false, true, false] {
        h.input_mut().events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    h.run_steps(3);
}

fn copy(h: &mut Window, label: &str, expected: &str) {
    h.get_by_label(label).click();
    h.run_steps(1);
    assert!(
        h.output()
            .platform_output
            .commands
            .contains(&egui::OutputCommand::CopyText(expected.to_owned())),
        "copy {label}"
    );
    h.run_steps(3);
}

fn label(id: &str, subject: &str) -> String {
    format!("{} Jay Lee {subject}", &id[..8])
}

#[test]
fn one_click_shows_metadata_and_parent_controls_without_modifying_the_checkout() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, path) = fixture(tmp.path())?;
    let snapshot = || {
        (
            git(&path, &["rev-parse", "HEAD"]),
            git(&path, &["status", "--porcelain"]),
            fs::read(path.join(".git/index")).unwrap(),
            fs::read(path.join("side")).unwrap(),
        )
    };
    let before = snapshot();
    let head = before.0.clone();
    let left = git(&path, &["rev-parse", "HEAD^1"]);
    let right = git(&path, &["rev-parse", "HEAD^2"]);
    click(&mut h, &label(&head, "Merge subject"));
    settled(&mut h);
    assert!(matches!(h.state().front_tab(), Some(Tab::Graph)));
    h.get_by_label("Merge subject");
    h.get_by_label("Body with 한글\n\nLast line");
    h.get_by_label("Jay Lee <author@example.invalid>");
    h.get_by_label(&git(&path, &["show", "-s", "--format=%aI", "HEAD"]).replace('T', " "));
    h.get_by_label_contains("HEAD -> main");
    h.get_by_label("Parents");
    h.get_by_label(&right[..7]);
    h.get_by_label(&head);
    copy(&mut h, "Copy commit hash", &head);
    copy(&mut h, "Copy summary", "Merge subject");
    copy(
        &mut h,
        "Copy commit message",
        "Merge subject\n\nBody with 한글\n\nLast line",
    );
    click(&mut h, &left[..7]);
    settled(&mut h);
    assert_eq!(graph(&h).selected.as_ref(), Some(&left));
    h.get_by_label("Rename");
    h.get_by_label_contains("initial → new name");
    assert!(h.query_by_label("Body with 한글\n\nLast line").is_none());
    let root = git(&path, &["rev-parse", "initial-tag"]);
    click(&mut h, &root[..7]);
    settled(&mut h);
    h.get_by_label("The full root message");
    assert!(h.query_by_label("Parents").is_none());
    assert_eq!(snapshot(), before);
    Ok(())
}

#[test]
fn a_commit_opens_on_the_remote_that_has_it_and_else_says_so() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, path) = fixture(tmp.path())?;
    let side = git(&path, &["rev-parse", "side"]);
    git(
        &path,
        &["remote", "add", "origin", "https://gitlab.com/me/app"],
    );
    git(&path, &["update-ref", "refs/remotes/origin/side", "side"]);
    let ask = |h: &mut Window, commit: &str, subject: &str| {
        h.get_by_label(&label(commit, subject)).click_secondary();
        h.run_steps(3);
        h.get_by_label("Open commit in browser").click();
    };
    ask(&mut h, &side, "Add side");
    let page = format!("https://gitlab.com/me/app/-/commit/{side}");
    crate::history::page::tests::opens(&mut h, &page);
    let head = git(&path, &["rev-parse", "HEAD"]);
    ask(&mut h, &head, "Merge subject");
    wait(&mut h, "why it has no page", |h| {
        let said = crate::toast::said(&h.ctx);
        said.iter().any(|text| text.contains("Push it, or fetch"))
    });
    // The commit's own panel has the same menu.
    settled(&mut h);
    click(&mut h, "Commit actions");
    h.get_by_label("Open commit in browser");
    Ok(())
}

#[test]
fn double_click_and_file_diff_reuse_their_tabs_and_return_to_the_graph() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, path) = fixture(tmp.path())?;
    let head = git(&path, &["rev-parse", "HEAD"]);
    let row = label(&head, "Merge subject");
    double(&mut h, &row);
    wait(&mut h, "commit diff", |h| {
        h.query_by_label_contains("+side work").is_some()
    });
    assert!(matches!(h.state().front_tab(),Some(Tab::CommitDiff(view)) if view.id==head));
    assert!(h.query_by_label_contains("editor version").is_none());
    click(&mut h, "Git Graph");
    click(&mut h, "Open diff");
    assert_eq!(h.state().benches[&path].list.len(), 3);
    click(&mut h, &format!("Close Commit {}", &head[..8]));
    settled(&mut h);
    assert!(matches!(h.state().front_tab(), Some(Tab::Graph)));
    assert_eq!(graph(&h).selected.as_ref(), Some(&head));
    click(&mut h, "side A");
    wait(&mut h, "commit file", |h| {
        h.query_by_label_contains("+side work").is_some()
    });
    let Some(Tab::Diff(view)) = h.state().front_tab() else {
        panic!("no file tab")
    };
    assert_eq!(view.target.path, "side");
    assert_eq!(view.target.source, file::Source::Commit(head.clone()));
    assert!(h.query_by_label_contains("editor version").is_none());
    click(&mut h, &format!("Close side ({})", &head[..8]));
    settled(&mut h);
    assert_eq!(graph(&h).selected.as_ref(), Some(&head));
    assert!(h.get_by_label(&row).is_focused());
    Ok(())
}

#[test]
fn later_selections_supersede_delayed_reads_and_missing_commits_clear_old_details() -> io::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let (mut h, path) = fixture(tmp.path())?;
    let current = git(&path, &["rev-parse", "HEAD"]);
    let root = git(&path, &["rev-parse", "initial-tag"]);
    let ctx = h.ctx.clone();
    let (send, receive) = std::sync::mpsc::channel();
    let old = history::details(&path, &current)?;
    {
        let g = h.state_mut().graphs.get_mut(&path).unwrap();
        g.details = None;
        g.reading = Some(Job::start(&ctx, move || {
            receive.recv_timeout(Duration::from_secs(10)).unwrap();
            Ok(old)
        }));
    }
    click(&mut h, &label(&root, "Root commit"));
    send.send(()).unwrap();
    settled(&mut h);
    assert_eq!(
        graph(&h).details.as_ref().unwrap().as_ref().unwrap().id,
        root
    );
    h.get_by_label("The full root message");
    let missing = "f".repeat(40);
    h.state_mut()
        .graphs
        .get_mut(&path)
        .unwrap()
        .select(&ctx, Some(missing.clone()));
    settled(&mut h);
    h.get_by_label_contains("no longer available");
    assert!(h.query_by_label("The full root message").is_none());
    assert!(h.query_by_label("Open diff").is_none());
    click(&mut h, "Retry commit");
    settled(&mut h);
    assert_eq!(graph(&h).selected.as_ref(), Some(&missing));
    click(&mut h, &label(&current, "Merge subject"));
    settled(&mut h);
    h.get_by_label("Merge subject");
    assert!(h.query_by_label_contains("no longer available").is_none());
    Ok(())
}

#[test]
fn branch_filter_and_text_filter_keep_independent_drafts_and_cancel_with_escape() -> io::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let (mut h, path) = fixture(tmp.path())?;
    let root = git(&path, &["rev-parse", "initial-tag"]);
    let head = git(&path, &["rev-parse", "HEAD"]);
    click(&mut h, "All branches");
    click(&mut h, "refs/tags/initial-tag");
    h.key_press(Key::Escape);
    h.run_steps(4);
    assert_eq!(graph(&h).scope, Scope::All);
    click(&mut h, "All branches");
    click(&mut h, "refs/tags/initial-tag");
    click(&mut h, "Apply");
    settled(&mut h);
    h.get_by_label("Chosen branches");
    assert_eq!(graph(&h).selected.as_ref(), Some(&root));
    assert!(h.query_by_label(&label(&head, "Merge subject")).is_none());
    click(&mut h, "Chosen branches");
    click(&mut h, "Current branch");
    settled(&mut h);
    click(&mut h, &label(&head, "Merge subject"));
    h.get_by_role(Role::TextInput).click();
    h.run_steps(2);
    h.input_mut().events.push(Event::Text("root".into()));
    settled(&mut h);
    assert_eq!(graph(&h).selected.as_ref(), Some(&root));
    assert!(h.query_by_label(&label(&head, "Merge subject")).is_none());
    click(&mut h, "Clear commit filter");
    settled(&mut h);
    assert_eq!(graph(&h).selected.as_ref(), Some(&head));
    Ok(())
}

/// A repository of `count` commits, called by their number.
fn long(root: &Path, count: usize) -> io::Result<PathBuf> {
    use std::{io::Write, process::Stdio};
    let path = repo(root)?;
    let mut import = Command::new("git")
        .current_dir(&path)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()?;
    {
        let mut input = io::BufWriter::new(import.stdin.take().unwrap());
        for index in 0..count {
            let subject = format!("Revision {index:03}");
            writeln!(
                input,
                "commit refs/heads/main\ncommitter Jay Lee <author@example.invalid> {} +0000\ndata {}\n{subject}\n",
                1_700_000_000 + index,
                subject.len()
            )?;
        }
        writeln!(input, "done")?;
    }
    assert!(import.wait()?.success());
    Ok(path)
}

fn graph_mut(h: &mut Window) -> &mut Graph {
    let path = h.state().workspace.clone().unwrap();
    h.state_mut().graphs.get_mut(&path).unwrap()
}

/// Waits until as many commits are listed and nothing more is read.
fn listed(h: &mut Window, count: usize) {
    wait(h, &format!("{count} commits"), |h| {
        let graph = graph(h);
        graph.page.rows.len() == count && graph.following.is_none()
    });
}

#[test]
fn older_commits_load_by_themselves_and_the_list_stays_where_it_is() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = long(tmp.path(), 900)?;
    let mut h = window(tmp.path(), &path)?;
    // At the top there is no need for more.
    h.run_steps(10);
    assert_eq!(graph(&h).page.rows.len(), 200);
    let far = |h: &Window, row: usize| graph(h).page.rows[row].clone();
    let row = far(&h, 180);
    let name = label(&row.id, &row.subject);
    // One reading at a time: this one has not ended.
    let ctx = h.ctx.clone();
    let (end, held) = std::sync::mpsc::channel::<()>();
    let job = Job::start(&ctx, move || {
        let _ = held.recv();
        Ok((Ok(None), Instant::now()))
    });
    let g = graph_mut(&mut h);
    g.following = Some((job, 200));
    g.offset.y = 170.0 * 24.0;
    h.run_steps(10);
    assert!(graph(&h).near && graph(&h).following.as_ref().unwrap().1 == 200);
    assert_eq!(graph(&h).page.rows.len(), 200);
    h.get_by_label(&name).click();
    h.run_steps(4);
    let place = h.get_by_label(&name).rect().center().y;
    let offset = graph(&h).offset.y;
    drop(end);
    listed(&mut h, 400);
    h.run_steps(4);
    assert_eq!(graph(&h).offset.y, offset);
    assert_eq!(graph(&h).selected.as_ref(), Some(&row.id));
    let still = h.get_by_label(&name);
    assert!(still.is_focused() && (still.rect().center().y - place).abs() < 1.0);
    // The keyboard gets there, too, and to the end of the history.
    for (from, count) in [(399, 800), (799, 900)] {
        let last = far(&h, from).id;
        let g = graph_mut(&mut h);
        (g.reveal, g.focus) = (true, true);
        g.select(&ctx, Some(last));
        listed(&mut h, count);
    }
    settled(&mut h);
    graph_mut(&mut h).offset.y = 1e6;
    h.run_steps(6);
    for more in ["Loading more commits…", "Load more"] {
        assert!(h.query_by_label(more).is_none(), "{more}");
    }
    h.get_by_label_contains("Revision 000");
    Ok(())
}

#[test]
fn older_commits_with_more_lanes_leave_the_text_where_it_is() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = long(tmp.path(), 100)?;
    let mut h = window(tmp.path(), &path)?;
    let edge = |h: &Window| h.get_by_label("Resize graph column").rect().center().x;
    let before = edge(&h);
    let mut rows = graph(&h).page.rows.clone();
    rows[90].lanes = "| ".repeat(9) + "* ";
    let page = Page {
        rows,
        ..Default::default()
    };
    graph_mut(&mut h).take(page);
    h.run_steps(3);
    assert_eq!(edge(&h), before);
    // Who wants to see them all makes the column wider, also without the pointer.
    h.get_by_label("Resize graph column").focus();
    h.run_steps(2);
    h.key_press(Key::End);
    h.run_steps(3);
    assert!(edge(&h) > before + 60.0, "{before} {}", edge(&h));
    // Another filter is another graph.
    let ctx = h.ctx.clone();
    graph_mut(&mut h).change_scope(Scope::Current, &ctx);
    settled(&mut h);
    assert_eq!(edge(&h), before);
    Ok(())
}

#[test]
fn a_reading_that_nobody_waits_for_ends_its_git() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = long(tmp.path(), 5)?;
    let mut h = window(tmp.path(), &path)?;
    let ctx = h.ctx.clone();
    let graph = graph_mut(&mut h);
    graph.load(&ctx);
    let stopped = |stop: &Arc<AtomicBool>| stop.load(Ordering::Relaxed);
    let first = graph.stop.0.clone();
    graph.change_scope(Scope::Current, &ctx);
    let second = graph.stop.0.clone();
    assert!(stopped(&first) && !stopped(&second));
    h.state_mut().graphs.clear();
    assert!(stopped(&second));
    Ok(())
}

#[test]
fn a_list_ends_at_the_most_it_holds_and_draws_what_is_in_view() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = long(tmp.path(), MOST + 5)?;
    let mut h = window(tmp.path(), &path)?;
    // A filter that finds nothing goes through all of them.
    h.get_by_role(Role::TextInput).click();
    h.run_steps(2);
    h.input_mut()
        .events
        .push(Event::Text("revision 004".into()));
    h.run_steps(3);
    h.get_by_label("Loading more commits…");
    assert!(h.query_by_label("No matching commits.").is_none());
    let until = Instant::now() + Duration::from_secs(90);
    while graph(&h).page.rows.len() < MOST {
        assert!(Instant::now() < until, "not all were listed");
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(10));
    }
    settled(&mut h);
    h.get_by_label("No matching commits.");
    h.get_by_label_contains("the latest 10000 commits");
    click(&mut h, "Clear commit filter");
    settled(&mut h);
    rows::MADE.set(0);
    rows::DRAWN.set(0);
    h.run_steps(5);
    assert_eq!(rows::MADE.get(), 0);
    assert!(rows::DRAWN.get() < 5 * 60, "{}", rows::DRAWN.get());
    graph_mut(&mut h).offset.y = 1e6;
    h.run_steps(6);
    h.get_by_label_contains("the latest 10000 commits");
    h.get_by_label_contains("Revision 005");
    crate::conflicts::tests::rests(&mut h);
    rows::DRAWN.set(0);
    h.run_steps(5);
    assert!(rows::DRAWN.get() < 5 * 60, "{}", rows::DRAWN.get());
    Ok(())
}

#[test]
fn commits_that_cannot_be_loaded_are_not_asked_for_again_and_again() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = long(tmp.path(), 300)?;
    let mut h = window(tmp.path(), &path)?;
    let (head, away) = (path.join(".git/HEAD"), path.join(".git/away"));
    fs::rename(&head, &away)?;
    graph_mut(&mut h).offset.y = 1e6;
    wait(&mut h, "the failure", |h| {
        h.query_by_label_contains(STUCK).is_some()
    });
    h.run_steps(10);
    assert!(graph(&h).following.is_none());
    assert_eq!(graph(&h).page.rows.len(), 200);
    // Nor after a look for changes that fails, too.
    h.state_mut().review.invalidate();
    wait(&mut h, "the next look", |h| {
        h.query_by_label_contains(LOST).is_some()
    });
    h.run_steps(10);
    assert!(graph(&h).following.is_none());
    crate::conflicts::tests::rests(&mut h);
    h.get_by_label_contains(LOST);
    fs::rename(&away, &head)?;
    click(&mut h, "Load more");
    listed(&mut h, 300);
    h.run_steps(2);
    assert!(h.query_by_label_contains(STUCK).is_none());
    Ok(())
}

#[test]
fn the_pause_between_looks_goes_by_how_long_they_read() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, _) = fixture(tmp.path())?;
    let ctx = h.ctx.clone();
    // Nobody collects what this look found while the tab is away.
    let look = graph_mut(&mut h).look(&ctx, 200, None);
    graph_mut(&mut h).following = Some((look, 200));
    std::thread::sleep(Duration::from_secs(3));
    settled(&mut h);
    let ahead = |h: &Window| (graph(h).rested).saturating_duration_since(Instant::now());
    assert!(ahead(&h) < Duration::from_secs(8), "{:?}", ahead(&h));
    // The first reading counts, and one that goes further down.
    let later = Instant::now() + Duration::from_secs(3600);
    let read = move || Ok((Ok(None), later));
    graph_mut(&mut h).listing = Some(Job::start(&ctx, read));
    wait(&mut h, "the list", |h| graph(h).listing.is_none());
    h.state_mut().review.invalidate();
    h.run_steps(5);
    assert!(graph(&h).stale && graph(&h).following.is_none());
    Ok(())
}

#[test]
fn scrolling_revealing_an_older_parent_and_refresh_preserve_the_selected_row() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = long(tmp.path(), 212)?;
    let mut h = window(tmp.path(), &path)?;
    assert!(graph(&h).page.more);
    assert_eq!(graph(&h).page.rows.len(), 200);
    let id = git(&path, &["rev-parse", "HEAD~60"]);
    let selected = label(&id, "Revision 151");
    h.state_mut().graphs.get_mut(&path).unwrap().offset.y = 1200.0;
    h.run_steps(4);
    click(&mut h, &selected);
    settled(&mut h);
    let position = h.get_by_label(&selected).rect().center().y;
    assert_eq!(graph(&h).selected.as_ref(), Some(&id));
    let offset = graph(&h).offset.y;
    assert!(offset > 1000.0);
    click(&mut h, "Open diff");
    wait(&mut h, "empty patch", |h| {
        h.query_by_label("No files changed.").is_some()
    });
    click(&mut h, &format!("Close Commit {}", &id[..8]));
    settled(&mut h);
    assert_eq!(graph(&h).selected.as_ref(), Some(&id));
    assert!((graph(&h).offset.y - offset).abs() < 2.0);

    git(&path, &["commit", "-q", "--allow-empty", "-m", "new head"]);
    click(&mut h, "Refresh commits");
    settled(&mut h);
    assert_eq!(graph(&h).selected.as_ref(), Some(&id));
    assert!((h.get_by_label(&selected).rect().center().y - position).abs() < 2.0);

    let last = graph(&h).page.rows.last().unwrap().id.clone();
    let ctx = h.ctx.clone();
    h.state_mut()
        .graphs
        .get_mut(&path)
        .unwrap()
        .select(&ctx, Some(last));
    settled(&mut h);
    let parent = graph(&h)
        .details
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .parents[0]
        .clone();
    assert!(!graph(&h).page.rows.iter().any(|r| r.id == parent));
    click(&mut h, &parent[..7]);
    settled(&mut h);
    assert_eq!(graph(&h).selected.as_ref(), Some(&parent));
    assert_eq!(graph(&h).page.rows.len(), 213);
    let title = graph(&h)
        .details
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .subject
        .clone();
    h.run_steps(8);
    let parent_label = label(&parent, &title);
    let row = h.get_by_label(&parent_label);
    assert!(row.is_focused());
    assert!(h.ctx.screen_rect().contains(row.rect().center()));
    Ok(())
}

#[test]
fn ref_and_commit_menu_reads_use_the_clicked_id_and_cancel_does_not_checkout() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, path) = fixture(tmp.path())?;
    let head = git(&path, &["rev-parse", "HEAD"]);
    let root = git(&path, &["rev-parse", "initial-tag"]);
    click(&mut h, &label(&head, "Merge subject"));
    settled(&mut h);
    click(&mut h, "Branch main");
    copy(&mut h, "Copy branch name", "main");
    h.get_by_label(&label(&root, "Root commit"))
        .click_secondary();
    h.run_steps(3);
    click(&mut h, "Checkout");
    h.get_by_label("Confirm Checkout");
    h.get_by_label_contains("Root commit. No branch is checked out then.");
    // Escape somewhere else does not answer it.
    h.get_by_role_and_label(eframe::egui::accesskit::Role::Button, "Tasks")
        .focus();
    h.run_steps(2);
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(graph(&h).confirm.is_some());
    click(&mut h, "Cancel");
    assert!(graph(&h).confirm.is_none() && graph(&h).mutation.is_none());
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&path, &["branch", "--show-current"]), "main");
    click(&mut h, &label(&root, "Root commit"));
    settled(&mut h);
    click(&mut h, "Tag initial-tag");
    copy(&mut h, "Copy tag name", "initial-tag");
    click(&mut h, "Tag initial-tag");
    click(&mut h, "Filter by this ref");
    settled(&mut h);
    assert_eq!(graph(&h).page.rows.len(), 1);
    assert_eq!(graph(&h).page.rows[0].id, root);
    Ok(())
}

#[test]
fn historical_diffs_stay_in_the_graph_group_and_restore_the_exact_revision() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, path) = fixture(tmp.path())?;
    let id = git(&path, &["rev-parse", "HEAD^1"]);
    h.state_mut()
        .benches
        .get_mut(&path)
        .unwrap()
        .move_to_group(1, true, false, false);
    h.run_steps(5);
    click(&mut h, &label(&id, "Rename"));
    settled(&mut h);
    h.get_by_label_contains("initial → new name").click();
    wait(&mut h, "rename file patch", |h| {
        h.query_by_label_contains("rename from initial").is_some()
    });
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.group_indices(false), [0]);
    assert_eq!(tabs.group_indices(true), [1, 2]);
    assert!(tabs.in_group(tabs.front));
    click(&mut h, "Git Graph");
    click(&mut h, "Open diff");
    wait(&mut h, "rename commit patch", |h| {
        h.query_by_label_contains("rename from initial").is_some()
    });
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.group_indices(true), [1, 2, 3]);
    let order = tabs.list.iter().map(Tab::key).collect::<Vec<_>>();
    let ctx = h.ctx.clone();
    h.state_mut().save_state(&ctx);
    drop(h);
    let mut app = Desktop::new(Store::new(tmp.path().join("state")))?;
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1440., 860.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    configure_style(&h.ctx);
    wait(&mut h, "restored commit", |h| {
        h.query_by_label_contains("rename from initial").is_some()
    });
    let tabs = &h.state().benches[&path];
    assert_eq!(tabs.list.iter().map(Tab::key).collect::<Vec<_>>(), order);
    assert!(matches!(tabs.front(), Some(Tab::CommitDiff(view)) if view.id == id));
    Ok(())
}

#[test]
fn a_deleted_ref_has_no_stale_files_and_the_filter_can_recover() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, path) = fixture(tmp.path())?;
    click(&mut h, "All branches");
    click(&mut h, "refs/tags/initial-tag");
    click(&mut h, "Apply");
    settled(&mut h);
    h.get_by_label("The full root message");
    git(&path, &["tag", "-d", "initial-tag"]);
    click(&mut h, "Refresh commits");
    settled(&mut h);
    // The commit is still there, and so is what is shown of it.
    h.get_by_label_contains("It shows all branches again");
    h.get_by_label("All branches");
    h.get_by_label("The full root message");
    assert_eq!(graph(&h).scope, Scope::All);
    assert!(graph(&h).error.is_none());
    assert_eq!(
        graph(&h)
            .page
            .rows
            .iter()
            .filter(|r| !r.id.is_empty())
            .count(),
        4
    );
    Ok(())
}

/// Tells the window that something in the repository changed, as the end of an action does.
fn changed(h: &mut Window) {
    h.state_mut().review.invalidate();
    h.run_steps(3);
    settled(h);
}

#[test]
fn the_graph_follows_what_happens_to_the_repository_and_keeps_its_place() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = repo(tmp.path())?;
    let commit = |text: &str| git(&path, &["commit", "-q", "--allow-empty", "-m", text]);
    for number in 0..90 {
        commit(&format!("Revision {number:02}"));
    }
    let mut h = window(tmp.path(), &path)?;
    // At its top it shows the new commit there.
    commit("On top");
    changed(&mut h);
    assert_eq!(graph(&h).offset.y, 0.0);
    let top = git(&path, &["rev-parse", "HEAD"]);
    h.get_by_label(&label(&top, "On top"));
    // Further down everything stays where it is, whatever comes in above.
    h.state_mut().graphs.get_mut(&path).unwrap().offset.y = 1200.0;
    h.run_steps(4);
    let id = git(&path, &["rev-parse", "HEAD~55"]);
    let row = label(&id, "Revision 35");
    click(&mut h, &row);
    settled(&mut h);
    let place = h.get_by_label(&row).rect().center().y;
    let ids = |h: &Window| graph(h).page.rows.len();
    let before = ids(&h);
    commit("Mine");
    let far = git(&path, &["rev-parse", "HEAD~3"]);
    git(&path, &["update-ref", "refs/remotes/origin/far", &far]);
    changed(&mut h);
    assert_eq!(ids(&h), before + 1);
    let of = |h: &Window, name: &str| {
        let mut refs = graph(h).page.refs.iter();
        refs.find(|r| r.name == name).map(|r| r.id.clone())
    };
    assert_eq!(of(&h, "refs/remotes/origin/far"), Some(far));
    assert_eq!(graph(&h).selected.as_ref(), Some(&id));
    assert!((h.get_by_label(&row).rect().center().y - place).abs() < 1.0);
    git(&path, &["switch", "-qc", "topic"]);
    changed(&mut h);
    assert_eq!(graph(&h).page.head.branch.as_deref(), Some("topic"));
    assert!((h.get_by_label(&row).rect().center().y - place).abs() < 1.0);
    // So does the place that a filter leaves.
    let offset = graph(&h).offset.y;
    let g = h.state_mut().graphs.get_mut(&path).unwrap();
    g.before_search = Some((Some(id.clone()), g.offset));
    commit("Under a filter");
    changed(&mut h);
    let kept = graph(&h).before_search.as_ref().unwrap().1.y;
    assert!(kept > offset && kept == graph(&h).offset.y);
    h.state_mut().graphs.get_mut(&path).unwrap().before_search = None;
    // Nothing is read again where nothing moved.
    let rows = graph(&h).page.rows.as_ptr();
    changed(&mut h);
    assert_eq!(graph(&h).page.rows.as_ptr(), rows);
    // What happened while the tab was away shows when it comes back.
    click(&mut h, "Open diff");
    commit("Meanwhile");
    click(&mut h, "Git Graph");
    settled(&mut h);
    let last = git(&path, &["rev-parse", "HEAD"]);
    assert_eq!(graph(&h).page.rows[0].id, last);
    Ok(())
}

#[test]
fn a_look_that_failed_is_forgotten_after_the_next_one_and_looks_have_a_rest() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, path) = fixture(tmp.path())?;
    let (head, away) = (path.join(".git/HEAD"), path.join(".git/away"));
    fs::rename(&head, &away)?;
    changed(&mut h);
    h.get_by_label_contains(LOST);
    fs::rename(&away, &head)?;
    changed(&mut h);
    assert!(h.query_by_label_contains(LOST).is_none());
    // In a large repository a look takes long, and one follows the other while an agent works.
    let rest = Duration::from_secs(3600);
    h.state_mut().graphs.get_mut(&path).unwrap().rested = Instant::now() + rest;
    h.state_mut().review.invalidate();
    h.run_steps(5);
    assert!(graph(&h).stale && graph(&h).following.is_none());
    h.state_mut().graphs.get_mut(&path).unwrap().rested = Instant::now();
    settled(&mut h);
    Ok(())
}

#[test]
fn a_question_of_the_graph_is_void_once_another_branch_is_checked_out() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, path) = fixture(tmp.path())?;
    git(&path, &["checkout", "-q", "--", "side"]);
    let side = git(&path, &["rev-parse", "side"]);
    git(&path, &["branch", "other", "initial-tag"]);
    changed(&mut h);
    let ask = |h: &mut Window, menu: &str, confirm: &str| {
        h.get_by_label(&label(&side, "Add side")).click_secondary();
        h.run_steps(3);
        click(h, menu);
        wait(h, "the question", |h| {
            let button = h.query_by_label(confirm);
            button.is_some_and(|button| !button.accesskit_node().is_disabled())
        });
    };
    ask(&mut h, "Cherry-pick", "Confirm Cherry-pick");
    h.get_by_label_contains("onto main? Add side");
    git(&path, &["switch", "-q", "other"]);
    let before = git(&path, &["rev-parse", "HEAD"]);
    click(&mut h, "Confirm Cherry-pick");
    settled(&mut h);
    wait(&mut h, "the refusal", |h| {
        h.query_by_label_contains("What is checked out changed since")
            .is_some()
    });
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), before);
    // Asked again it names the branch of now, and does it.
    settled(&mut h);
    ask(&mut h, "Cherry-pick", "Confirm Cherry-pick");
    h.get_by_label_contains("onto other? Add side");
    click(&mut h, "Confirm Cherry-pick");
    wait(&mut h, "the commit", |h| {
        h.query_by_label_contains("Cherry-picked").is_some()
    });
    assert_eq!(git(&path, &["rev-parse", "HEAD~1"]), before);
    Ok(())
}

#[test]
fn a_merge_commit_has_no_cherry_pick_and_no_revert() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, path) = fixture(tmp.path())?;
    let head = git(&path, &["rev-parse", "HEAD"]);
    let side = git(&path, &["rev-parse", "side"]);
    for (id, subject, off) in [(head, "Merge subject", true), (side, "Add side", false)] {
        h.get_by_label(&label(&id, subject)).click_secondary();
        h.run_steps(3);
        for entry in ["Cherry-pick", "Revert"] {
            let node = h.get_by_label(entry).accesskit_node();
            assert_eq!(node.is_disabled(), off, "{entry} of {subject}");
            let why = node.description().unwrap_or_default();
            assert_eq!(why.contains("merge commit"), off, "{why}");
        }
        h.key_press(Key::Escape);
        h.run_steps(3);
    }
    Ok(())
}

#[test]
fn a_branch_in_the_graph_can_be_checked_out() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, path) = fixture(tmp.path())?;
    git(&path, &["checkout", "-q", "--", "side"]);
    let side = git(&path, &["rev-parse", "side"]);
    let start = git(&path, &["rev-parse", "initial-tag"]);
    git(&path, &["remote", "add", "origin", "."]);
    for (name, at) in [("side", &side), ("far", &start)] {
        git(
            &path,
            &["update-ref", &format!("refs/remotes/origin/{name}"), at],
        );
    }
    changed(&mut h);
    let on = || git(&path, &["branch", "--show-current"]);
    let menu = |h: &mut Window, commit: (&str, &str), name: &str| {
        click(h, &label(commit.0, commit.1));
        settled(h);
        click(h, name);
        h.query_by_label("Check out").is_some()
    };
    let head = git(&path, &["rev-parse", "HEAD"]);
    // Not of the branch that is checked out, nor of a remote's where there is a local one.
    assert!(!menu(&mut h, (&head, "Merge subject"), "Branch main"));
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(!menu(&mut h, (&side, "Add side"), "Remote origin/side"));
    h.key_press(Key::Escape);
    h.run_steps(3);
    let confirm = |h: &mut Window, said: &str| {
        click(h, "Check out");
        wait(h, "the question", |h| {
            h.query_by_label_contains(said).is_some()
        });
        click(h, "Confirm Check out");
    };
    assert!(menu(&mut h, (&side, "Add side"), "Branch side"));
    confirm(&mut h, "Check out side? Now it is main.");
    wait(&mut h, "the branch", |_| on() == "side");
    settled(&mut h);
    assert!(menu(&mut h, (&start, "Root commit"), "Remote origin/far"));
    confirm(
        &mut h,
        "Check out origin/far as a new local branch? Now it is side.",
    );
    wait(&mut h, "the new branch", |_| on() == "far");
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), start);
    settled(&mut h);
    // A branch that moved since is not what was asked about.
    git(&path, &["branch", "-f", "side", "main"]);
    assert!(menu(&mut h, (&side, "Add side"), "Branch side"));
    confirm(&mut h, "Check out side? Now it is far.");
    wait(&mut h, "the refusal", |h| {
        h.query_by_label_contains("side changed since this was asked")
            .is_some()
    });
    assert_eq!(on(), "far");
    Ok(())
}

#[test]
fn workspace_switch_uses_the_existing_checkout_and_preserves_the_previous_selection()
-> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, path) = fixture(tmp.path())?;
    let other = tmp.path().join("linked");
    git(
        &path,
        &["worktree", "add", "-q", other.to_str().unwrap(), "side"],
    );
    let other = ruca_workspace::canonical_path(&other)?;
    let project = h.state().project.clone().unwrap();
    let active = h.state().store.workspaces(&project, false)?;
    h.state_mut().workspaces = active;
    h.state_mut()
        .benches
        .insert(other.clone(), Tabs::new(vec![Tab::Chat], 0));
    let side = git(&path, &["rev-parse", "side"]);
    click(&mut h, &label(&side, "Add side"));
    settled(&mut h);
    click(&mut h, "Branch side");
    click(&mut h, "Switch to workspace");
    assert_eq!(h.state().workspace.as_ref(), Some(&other));
    assert!(matches!(h.state().front_tab(), Some(Tab::Chat)));
    assert_eq!(git(&path, &["branch", "--show-current"]), "main");
    assert_eq!(git(&other, &["branch", "--show-current"]), "side");
    h.state_mut().select_workspace(path);
    settled(&mut h);
    assert_eq!(graph(&h).selected.as_ref(), Some(&side));
    h.get_by_label("Add side");
    Ok(())
}

#[test]
fn changing_selection_or_closing_the_graph_cancels_pending_copy_intent() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, path) = fixture(tmp.path())?;
    let ctx = h.ctx.clone();
    let root = git(&path, &["rev-parse", "initial-tag"]);
    let head = git(&path, &["rev-parse", "HEAD"]);
    let (send, receive) = std::sync::mpsc::channel();
    let old = history::details(&path, &head)?;
    {
        let g = h.state_mut().graphs.get_mut(&path).unwrap();
        g.details = None;
        g.reading = Some(Job::start(&ctx, move || {
            receive.recv_timeout(Duration::from_secs(10)).unwrap();
            Ok(old)
        }));
        g.copy_message = true;
    }
    click(&mut h, &label(&root, "Root commit"));
    send.send(()).unwrap();
    settled(&mut h);
    assert!(!graph(&h).copy_message);
    assert_eq!(graph(&h).selected.as_ref(), Some(&root));
    h.state_mut()
        .graphs
        .get_mut(&path)
        .unwrap()
        .select(&ctx, Some(head));
    h.state_mut().graphs.get_mut(&path).unwrap().copy_message = true;
    let index = h.state().benches[&path].front;
    h.state_mut().close_tab(&path, index);
    h.run_steps(4);
    assert!(!h.state().graphs.contains_key(&path));
    assert!(matches!(h.state().front_tab(), Some(Tab::Chat)));
    assert!(
        !h.output()
            .platform_output
            .commands
            .iter()
            .any(|o| matches!(o, egui::OutputCommand::CopyText(_)))
    );
    Ok(())
}

#[test]
fn the_details_leave_the_list_its_room_when_the_tab_gets_narrow() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = fixture(root.path())?;
    let beside = h.get_by_label("Open diff").rect();
    assert!(beside.left() > 700.0, "beside the list: {beside:?}");
    for height in [600.0, 400.0] {
        h.set_size(egui::vec2(560.0, height));
        h.run_steps(6);
        let details = h.get_by_label("Open diff").rect();
        // The row says its commit and its author too.
        let row = h.get_by_label_contains(" Merge subject").rect();
        assert!(row.bottom() < details.top(), "{row:?} and {details:?}");
        assert!(details.top() > height * 0.35, "{details:?} of {height}");
    }
    // Nor do they shrink to the spinner while another commit is read.
    let before = h.get_by_label("Open diff").rect();
    h.get_by_label_contains(" Add side").click();
    h.run_steps(2);
    settled(&mut h);
    h.run_steps(3);
    let after = h.get_by_label("Open diff").rect();
    assert_eq!(before.top(), after.top());
    Ok(())
}

#[test]
fn the_details_keep_their_width_and_the_selected_commit_stays_in_view() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = long(tmp.path(), 60)?;
    let mut h = window(tmp.path(), &path)?;
    let edge = |h: &Window| h.get_by_label("Open diff").rect().left();
    let wide = edge(&h);
    assert!(wide < 1100.0, "{wide}");
    let id = git(&path, &["rev-parse", "HEAD~28"]);
    let selected = label(&id, "Revision 031");
    click(&mut h, &selected);
    settled(&mut h);
    h.run_steps(3);
    assert_eq!(edge(&h), wide);
    h.set_size(egui::vec2(560.0, 960.0));
    h.run_steps(6);
    let row = h.get_by_label(&selected).rect();
    let details = h.get_by_label("Open diff").rect();
    assert!(row.bottom() < details.top(), "{row:?} and {details:?}");
    Ok(())
}
