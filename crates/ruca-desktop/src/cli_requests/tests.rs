use super::*;
use crate::{
    single_instance::{Claim, claim},
    split::Split,
    state::{Saved, SavedTabs},
    terminal_owners::tests::Running,
    tests::window,
};
use ruca_sessions::desktop::{Reply, ask};
use std::{fs, thread, time::Duration};

const LIMIT: Duration = Duration::from_secs(20);

pub(super) type Harness = egui_kittest::Harness<'static, Desktop>;

/// The harness window, as the owner of its profile.
pub(super) fn owned(root: &Path) -> io::Result<(Harness, PathBuf)> {
    let mut h = window(root)?;
    let profile = h.state().store.profile_dir().to_owned();
    let Claim::Owner(mut instance) = claim(&profile, None, LIMIT, false)? else {
        panic!("the profile is free");
    };
    instance.listen(&h.ctx);
    h.state_mut().instance = Some(*instance);
    let workspace = h.state().workspace.clone().unwrap();
    Ok((h, workspace))
}

/// Ask as the command line does, and have the window look without drawing: a frame would
/// read the made-up state of the test's panes again.
pub(super) fn request(h: &mut Harness, command: Command) -> Reply {
    let profile = h.state().store.profile_dir().to_owned();
    let asked = thread::spawn(move || ask(&profile, &command, LIMIT));
    let ctx = h.ctx.clone();
    while !asked.is_finished() {
        let app = h.state_mut();
        app.instance.as_mut().unwrap().commands.waiting = true;
        app.cli_requests(&ctx);
        thread::sleep(Duration::from_millis(2));
    }
    asked.join().unwrap().map_err(|e| e.to_string())
}

fn open(worktree: &Path, path: &str, line: Option<u32>, focus: bool) -> Command {
    Command::OpenFile {
        worktree: worktree.to_owned(),
        path: path.into(),
        line,
        column: None,
        focus,
    }
}

pub(super) fn front(h: &Harness, workspace: &Path) -> String {
    h.state().benches[workspace].front().unwrap().key()
}

fn position(h: &Harness, workspace: &Path, path: &str) -> Option<SourcePosition> {
    let id = h.state().benches[workspace].editor_id(workspace, Path::new(path));
    h.ctx.data_mut(|d| d.get_temp(id.with("terminal-position")))
}

/// A record of a session whose start failed, so nothing runs.
pub(super) fn pane(app: &Desktop, cwd: &Path) -> io::Result<Terminal> {
    let before = app.sessions.list()?;
    assert!(app.sessions.start(cwd, &[], cwd).is_err());
    let info = app.sessions.list()?;
    let new = info
        .into_iter()
        .find(|new| !before.iter().any(|old| old.id == new.id))
        .unwrap();
    let mut terminal = Terminal::attach(app.sessions.open(new.id)?)?;
    terminal.ended = true;
    Ok(terminal)
}

fn beside(first: Terminal, second: Terminal) -> Tab {
    Tab::Terminal(Split::Branch {
        ratio: Default::default(),
        down: false,
        first: Box::new(Split::Leaf(first)),
        second: Box::new(Split::Leaf(second)),
    })
}

#[test]
fn a_file_opens_behind_the_tab_in_use_and_with_focus_in_front() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, workspace) = owned(root.path())?;
    fs::write(workspace.join("more"), "one\ntwo\nthree")?;
    let shown = front(&h, &workspace);
    let done = request(&mut h, open(&workspace, "more", Some(2), false)).unwrap();
    assert_eq!(done.message, "Opened more.");
    assert_eq!(front(&h, &workspace), shown);
    let file = Tab::File("more".into()).key();
    let tabs = &h.state().benches[&workspace];
    assert!(tabs.index_of(&file).is_some());
    // The line waits for the tab to be selected, over frames that show another tab.
    h.run_steps(3);
    assert!(position(&h, &workspace, "more").is_some());
    // Asking again does not add a second tab.
    let count = h.state().benches[&workspace].list.len();
    request(&mut h, open(&workspace, "more", Some(3), true)).unwrap();
    assert_eq!(h.state().benches[&workspace].list.len(), count);
    assert_eq!(front(&h, &workspace), file);
    h.run_steps(3);
    assert!(position(&h, &workspace, "more").is_none(), "it was shown");
    // In front already, the cursor stays unless --focus is given.
    let done = request(&mut h, open(&workspace, "more", Some(1), false)).unwrap();
    assert!(done.message.contains("--focus"), "{}", done.message);
    assert!(position(&h, &workspace, "more").is_none());
    // Behind another page it is not on screen, and the line waits until it is.
    h.state_mut().page = Page::Settings;
    h.run_steps(2);
    let done = request(&mut h, open(&workspace, "more", Some(1), false)).unwrap();
    assert_eq!(done.message, "Opened more.");
    h.run_steps(3);
    assert!(h.state().page == Page::Settings);
    assert!(position(&h, &workspace, "more").is_some());
    h.state_mut().page = Page::Workbench;
    h.run_steps(3);
    assert!(position(&h, &workspace, "more").is_none(), "it was shown");
    Ok(())
}

#[test]
fn only_files_inside_a_known_workspace_open() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, workspace) = owned(root.path())?;
    let outside = workspace.parent().unwrap().join("outside");
    fs::create_dir(&outside)?;
    fs::write(outside.join("secret"), "x")?;
    let before = h.state().benches[&workspace].list.len();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.join("secret"), workspace.join("link"))?;
    for (worktree, path) in [
        (&outside, "secret"),
        (&workspace, "../outside/secret"),
        (&workspace, "link"),
        (&workspace, "missing"),
        (&workspace, "."),
        (&workspace, "a\nb"),
    ] {
        for focus in [false, true] {
            let reply = request(&mut h, open(worktree, path, None, focus));
            assert!(reply.is_err(), "{path:?}: {reply:?}");
        }
    }
    let absolute = outside.join("secret");
    let reply = request(
        &mut h,
        open(&workspace, absolute.to_str().unwrap(), None, false),
    );
    assert!(reply.is_err());
    assert_eq!(h.state().benches[&workspace].list.len(), before);
    Ok(())
}

#[test]
fn a_workspace_not_visited_yet_keeps_the_tab_for_its_first_visit() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, workspace) = owned(root.path())?;
    let other = root.path().join("other");
    fs::create_dir(&other)?;
    fs::write(other.join("plan"), "x")?;
    // Registered by the command line while the window is open.
    let other = h.state().store.add(&other)?.path;
    // Saved already, so the new tab is all there is to write.
    let ctx = h.ctx.clone();
    h.state_mut().save_state(&ctx);
    request(&mut h, open(&other, "plan", None, false)).unwrap();
    assert_eq!(h.state().workspace.as_ref(), Some(&workspace));
    h.state_mut().save_state(&ctx);
    let (saved, _) = crate::state::Saved::load(h.state().store.profile_dir());
    let strip = &saved.workspaces[other.to_str().unwrap()];
    assert!(strip.tabs == [SavedTab::File("plan".into())]);
    // Unsaved text would make the window ask, so the switch is refused.
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.preview("notes".into())?;
    let at = explorer
        .documents
        .iter()
        .position(|f| f.path == Path::new("notes"));
    explorer.documents[at.unwrap()].text.push('!');
    let refused = request(&mut h, open(&other, "plan", None, true)).unwrap_err();
    assert!(refused.contains("unsaved text"), "{refused}");
    assert_eq!(h.state().workspace.as_ref(), Some(&workspace));
    let explorer = h.state_mut().explorer.as_mut().unwrap();
    explorer.documents[at.unwrap()].text.pop();
    request(&mut h, open(&other, "plan", None, true)).unwrap();
    assert_eq!(h.state().workspace.as_ref(), Some(&other));
    assert_eq!(front(&h, &other), Tab::File("plan".into()).key());
    Ok(())
}

#[test]
fn a_diff_opens_for_a_change_and_says_why_not() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, folder) = owned(root.path())?;
    let repo = root.path().join("repo");
    fs::create_dir(&repo)?;
    fs::write(repo.join("a"), "1\n")?;
    fs::write(repo.join("gone"), "1\n")?;
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(&repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);
    fs::write(repo.join("a"), "2\n")?;
    fs::remove_file(repo.join("gone"))?;
    let repo = h.state().store.add(&repo)?.path;
    let diff = |worktree: &Path, path: &str, staged, focus| Command::OpenDiff {
        worktree: worktree.to_owned(),
        path: path.into(),
        staged,
        focus,
    };
    let refused = request(&mut h, diff(&folder, "notes", false, false)).unwrap_err();
    assert!(refused.contains("plain folder"), "{refused}");
    let refused = request(&mut h, diff(&repo, "a", true, false)).unwrap_err();
    assert_eq!(refused, "a has no staged changes.");
    let done = request(&mut h, diff(&repo, "gone", false, true)).unwrap();
    assert_eq!(done.message, "Opened diff for gone.");
    let shown = front(&h, &repo);
    request(&mut h, diff(&repo, "a", false, false)).unwrap();
    assert_eq!(front(&h, &repo), shown);
    let paths: Vec<_> = h.state().benches[&repo]
        .list
        .iter()
        .filter_map(|tab| match tab {
            Tab::Diff(view) => Some(view.target.path.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(paths, ["gone", "a"]);
    Ok(())
}

#[test]
fn closing_refuses_what_the_window_would_ask_about() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, workspace) = owned(root.path())?;
    let app = h.state_mut();
    let (first, mut second) = (pane(app, &workspace)?, pane(app, &workspace)?);
    let third = pane(app, &workspace)?;
    let (a, b, c) = (first.id(), second.id(), third.id());
    second.ended = false;
    second.working = true;
    let tabs = app.benches.get_mut(&workspace).unwrap();
    tabs.reveal(beside(first, second));
    tabs.reveal(Tab::Terminal(Split::Leaf(third)));
    let close = |id, tab| Command::Close {
        pane: Pane::Terminal(id),
        tab,
    };
    let all = Command::CloseAll {
        worktree: workspace.clone(),
    };
    let has = |h: &Harness, id| {
        let tabs = &h.state().benches[&workspace];
        tabs.list.iter().any(|tab| tab.has_session(id))
    };
    for busy in [close(b, false), close(a, true), all.clone()] {
        let refused = request(&mut h, busy).unwrap_err();
        assert!(refused.contains("still working"), "{refused}");
        assert!(refused.contains(&b.to_string()), "{refused}");
        assert!([a, b, c].into_iter().all(|id| has(&h, id)));
    }
    // An idle pane beside the busy one closes alone.
    request(&mut h, close(a, false)).unwrap();
    assert!(!has(&h, a) && has(&h, b) && has(&h, c));
    let gone = request(&mut h, close(a, false)).unwrap_err();
    assert!(gone.contains("no open terminal pane"), "{gone}");
    let pane = h.state_mut().terminal_from_cli(&workspace, b).unwrap();
    pane.working = false;
    pane.ended = true;
    let tabs = h.state_mut().benches.get_mut(&workspace).unwrap();
    let index = tabs.list.iter().position(|t| t.has_session(c)).unwrap();
    tabs.pin(index);
    for pinned in [close(c, false), all.clone()] {
        let refused = request(&mut h, pinned).unwrap_err();
        assert!(refused.contains("pinned"), "{refused}");
        assert!(has(&h, b) && has(&h, c));
    }
    h.state_mut().benches.get_mut(&workspace).unwrap().pinned = 0;
    let done = request(&mut h, all).unwrap();
    assert_eq!(done.message, "Closed 2 terminal tabs.");
    assert!(!has(&h, b) && !has(&h, c));
    Ok(())
}

#[test]
fn a_title_is_set_and_cleared_on_one_pane() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, workspace) = owned(root.path())?;
    let app = h.state_mut();
    let (first, mut second) = (pane(app, &workspace)?, pane(app, &workspace)?);
    let (a, b) = (first.id(), second.id());
    second.focused = true;
    app.benches
        .get_mut(&workspace)
        .unwrap()
        .reveal(beside(first, second));
    let title = |pane: &Pane, title: &str| Command::SetPaneTitle {
        pane: pane.clone(),
        title: title.to_owned(),
    };
    let name = |h: &mut Harness, id| {
        let pane = h.state_mut().terminal_from_cli(&workspace, id);
        pane.unwrap().name.clone()
    };
    let active = Pane::ActiveIn(workspace.clone());
    let done = request(&mut h, title(&active, " Build ")).unwrap();
    assert_eq!(done.terminal, Some(b));
    assert_eq!(name(&mut h, b).as_deref(), Some("Build"));
    assert_eq!(name(&mut h, a), None);
    for bad in ["a\nb", "a\u{1b}[2J", &"x".repeat(TITLE_LIMIT + 1)] {
        assert!(request(&mut h, title(&active, bad)).is_err());
        assert_eq!(name(&mut h, b).as_deref(), Some("Build"));
    }
    request(&mut h, title(&Pane::Terminal(b), "")).unwrap();
    assert_eq!(name(&mut h, b), None);
    // Nothing runs in this pane, and the sender hears so.
    let send = Command::Send {
        pane: active,
        text: "x".into(),
        enter: true,
        interrupt: false,
    };
    let refused = request(&mut h, send).unwrap_err();
    assert!(refused.contains("Nothing was sent"), "{refused}");
    Ok(())
}

#[cfg(unix)]
#[test]
fn text_reaches_the_program_and_a_prompt_reaches_an_agent_in_one_paste() -> io::Result<()> {
    use std::{ffi::OsString, time::Instant};
    const EXPECTED: &[u8] = b"a\x1b[Z\r\x03\x1b[200~one\rtwo\x1b[201~\r";
    let root = tempfile::tempdir()?;
    let (mut h, workspace) = owned(root.path())?;
    let script = "stty raw -echo; printf '\\033[?2004hready'\n\
                  dd bs=1 count=\"$1\" of=captured 2>/dev/null";
    let argv = [
        "/bin/sh",
        "-f",
        "-c",
        script,
        "sh",
        &EXPECTED.len().to_string(),
    ]
    .map(OsString::from);
    let sessions = h.state().sessions.clone();
    let session = sessions.start(&workspace, &argv, &std::env::current_exe()?)?;
    struct Stop(ruca_sessions::Session);
    impl Drop for Stop {
        fn drop(&mut self) {
            let _ = self.0.stop();
        }
    }
    let monitor = Stop(sessions.open(session.id())?);
    let until = Instant::now() + Duration::from_secs(90);
    while !monitor.0.screen()?.bytes.windows(5).any(|s| s == b"ready") {
        assert!(Instant::now() < until, "the program did not start");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(monitor.0.quiet_for()?.is_some(), "it has printed");
    let id = session.id();
    let tabs = h.state_mut().benches.get_mut(&workspace).unwrap();
    tabs.reveal(Tab::Terminal(Split::Leaf(Terminal::attach(session)?)));
    let mut send = |text: &str, interrupt, agent: &str| {
        let pane = h.state_mut().terminal_from_cli(&workspace, id).unwrap();
        pane.title = agent.into();
        let command = Command::Send {
            pane: Pane::Terminal(id),
            text: text.into(),
            enter: true,
            interrupt,
        };
        request(&mut h, command).unwrap();
    };
    send("a\x1b[Z", true, "");
    send("one\ntwo", false, "codex");
    let captured = workspace.join("captured");
    while fs::read(&captured).map_or(0, |b| b.len()) < EXPECTED.len() {
        assert!(Instant::now() < until, "{:?}", fs::read(&captured));
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(fs::read(&captured)?, EXPECTED);
    Ok(())
}

#[test]
fn a_request_wakes_an_idle_window() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, workspace) = owned(root.path())?;
    let (wake, woken) = std::sync::mpsc::channel();
    h.ctx.set_request_repaint_callback(move |_| {
        let _ = wake.send(());
    });
    // The callback is not called again for a repaint that was already due when it was set.
    h.run_steps(3);
    let profile = h.state().store.profile_dir().to_owned();
    let command = open(&workspace, "notes", None, false);
    // The system never tells of the new file.
    h.state_mut().instance.as_mut().unwrap().watch = None;
    let asked = thread::spawn(move || ask(&profile, &command, 5 * LIMIT));
    // Frames follow only from repaints, as in an idle or hidden window.
    while !asked.is_finished() {
        if woken.recv_timeout(Duration::from_millis(50)).is_ok() {
            h.step();
        }
    }
    let done = asked.join().unwrap()?;
    assert_eq!(done.message, "Opened notes.");
    Ok(())
}

#[test]
fn the_pane_used_last_counts_across_both_groups() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, workspace) = owned(root.path())?;
    let app = h.state_mut();
    let (first, second) = (pane(app, &workspace)?, pane(app, &workspace)?);
    let (a, b) = (first.id(), second.id());
    let tabs = app.benches.get_mut(&workspace).unwrap();
    for (tab, group) in [
        (Tab::Terminal(Split::Leaf(second)), true),
        (Tab::File("notes".into()), true),
        (Tab::Terminal(Split::Leaf(first)), false),
    ] {
        tabs.reveal(tab);
        tabs.move_to_group(tabs.front, group, true, false);
    }
    let at = |tabs: &crate::tabs::Tabs, id| tabs.list.iter().position(|t| t.has_session(id));
    let file = tabs.index_of(&Tab::File("notes".into()).key()).unwrap();
    let (at_a, at_b) = (at(tabs, a).unwrap(), at(tabs, b).unwrap());
    assert!(!tabs.in_group(at_a) && tabs.in_group(at_b) && tabs.in_group(file));
    for index in [at_b, at_a, file] {
        tabs.focus(index);
    }
    let title = Command::SetPaneTitle {
        pane: Pane::ActiveIn(workspace),
        title: "x".into(),
    };
    assert_eq!(request(&mut h, title).unwrap().terminal, Some(a));
    Ok(())
}

#[test]
fn a_line_in_a_rendered_file_of_another_workspace_shows_its_source() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, workspace) = owned(root.path())?;
    let other = root.path().join("other");
    fs::create_dir(&other)?;
    fs::write(other.join("guide.md"), "# One\n\ntwo")?;
    let project = h.state().store.add(&other)?;
    let other = project.path.clone();
    let file = Path::new("guide.md");
    h.state_mut().settings.markdown_view = "preview".into();
    request(&mut h, open(&other, "guide.md", None, true)).unwrap();
    h.run_steps(2);
    request(&mut h, open(&workspace, "notes", None, true)).unwrap();
    request(&mut h, open(&other, "guide.md", Some(3), false)).unwrap();
    h.run_steps(2);
    // Nothing changes until the file is shown.
    assert!(h.state().previews.contains(file));
    assert!(position(&h, &other, "guide.md").is_some());
    h.state_mut()
        .select_project(Some(project), Some(other.clone()));
    // The editor left behind is not drawn any more, which the harness does not accept.
    h.ctx.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
    });
    h.run_steps(3);
    assert!(!h.state().previews.contains(file));
    assert!(position(&h, &other, "guide.md").is_none(), "it was shown");
    Ok(())
}

// Windows restores the window from the command line, before the request is read.
#[cfg(not(windows))]
#[test]
fn showing_restores_a_minimized_window_and_leaves_a_visible_one() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = owned(root.path())?;
    let profile = h.state().store.profile_dir().to_owned();
    for minimized in [false, true] {
        let profile = profile.clone();
        let asked = thread::spawn(move || ask(&profile, &Command::Show, 5 * LIMIT));
        let (mut restored, mut focused) = (false, false);
        while !asked.is_finished() {
            let viewports = &mut h.input_mut().viewports;
            viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .minimized = Some(minimized);
            h.run_steps(1);
            let commands = &h.output().viewport_output[&egui::ViewportId::ROOT].commands;
            restored |= commands.contains(&egui::ViewportCommand::Minimized(false));
            focused |= commands.contains(&egui::ViewportCommand::Focus);
            thread::sleep(Duration::from_millis(5));
        }
        asked.join().unwrap()?;
        assert_eq!(restored, minimized || cfg!(target_os = "macos"));
        assert!(!focused);
    }
    Ok(())
}

/// A second workspace this window has not opened: a file tab, a tab for `second` and one split
/// between a pane whose program ended and `first`, in use.
struct Unvisited {
    h: Harness,
    shown: PathBuf,
    other: PathBuf,
    ended: Uuid,
    first: Running,
    second: Running,
}

fn unvisited(root: &Path) -> io::Result<Unvisited> {
    let (mut h, shown) = owned(root)?;
    let other = root.join("other");
    fs::create_dir(&other)?;
    fs::write(other.join("plan"), "x")?;
    let other = h.state().store.add(&other)?.path;
    let app = h.state_mut();
    let ended = pane(app, &other)?.id();
    let (first, second) = (Running::start(app, &other)?, Running::start(app, &other)?);
    let (split, _) = Split::Leaf(ended).insert(&|_| true, false, first.id);
    let strip = SavedTabs {
        tabs: vec![
            SavedTab::File("plan".into()),
            SavedTab::Terminal(Split::Leaf(second.id)),
            SavedTab::Terminal(split),
        ],
        front: 2,
        active_panes: [(first.id, false)].into(),
        last_activity_at: Some(7),
        ..Default::default()
    };
    let key = other.to_str().unwrap().to_owned();
    app.saved.workspaces.insert(key, strip);
    app.save_now(&egui::Context::default()).unwrap();
    for running in [&first, &second] {
        // Made by the worker, which these have none of.
        let table = "CREATE TABLE workspace_activity(last_output_at INTEGER);
                     INSERT INTO workspace_activity VALUES(NULL)";
        running.db.execute_batch(table).unwrap();
        printed(running, "1");
    }
    Ok(Unvisited {
        h,
        shown,
        other,
        ended,
        first,
        second,
    })
}

fn printed(session: &Running, at: &str) {
    let sql = format!("UPDATE workspace_activity SET last_output_at={at}");
    assert_eq!(session.db.execute(&sql, []).unwrap(), 1);
}

fn typed(session: &Running) -> Vec<Vec<u8>> {
    let mut rows = session.db.prepare("SELECT data FROM input").unwrap();
    let rows = rows.query_map([], |r| r.get(0)).unwrap();
    rows.collect::<Result<_, _>>().unwrap()
}

fn send(pane: Pane, text: &str) -> Command {
    Command::Send {
        pane,
        text: text.into(),
        enter: true,
        interrupt: false,
    }
}

fn close(id: Uuid, tab: bool) -> Command {
    Command::Close {
        pane: Pane::Terminal(id),
        tab,
    }
}

impl Unvisited {
    /// The strip in the file, after checking that nothing moved on screen.
    fn strip(&self) -> SavedTabs {
        let app = self.h.state();
        assert_eq!(app.workspace.as_ref(), Some(&self.shown));
        assert!(!app.benches.contains_key(&self.other), "it was opened");
        let (saved, _) = Saved::load(app.store.profile_dir());
        saved.workspaces[self.other.to_str().unwrap()].clone()
    }

    fn visit(&mut self) {
        let app = self.h.state_mut();
        let project = app.store.list().unwrap();
        let project = project.into_iter().find(|p| p.path == self.other);
        app.select_project(project, None);
        assert_eq!(app.error, None);
    }

    fn panes(&self) -> Vec<Uuid> {
        let tabs = self.h.state().benches[&self.other].terminals();
        tabs.flat_map(|s| s.leaves()).map(|t| t.id()).collect()
    }
}

#[test]
fn text_reaches_a_pane_of_an_unopened_workspace_once_and_starts_nothing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut it = unvisited(root.path())?;
    let (before, shown) = (it.strip(), front(&it.h, &it.shown));
    let sessions = it.h.state().sessions.list()?.len();
    let done = request(&mut it.h, send(Pane::Terminal(it.second.id), "one")).unwrap();
    assert_eq!(done.terminal, Some(it.second.id));
    // Without an ID it is the pane used last there, not the first of the split.
    let done = request(&mut it.h, send(Pane::ActiveIn(it.other.clone()), "two")).unwrap();
    assert_eq!(done.terminal, Some(it.first.id));
    assert_eq!(typed(&it.second), [b"one\r"]);
    assert_eq!(typed(&it.first), [b"two\r"]);
    let refused = request(&mut it.h, send(Pane::Terminal(it.ended), "x")).unwrap_err();
    assert!(refused.contains("is not running"), "{refused}");
    assert_eq!(it.h.state().sessions.list()?.len(), sessions);
    assert!(it.strip() == before);
    assert_eq!(front(&it.h, &it.shown), shown);
    Ok(())
}

#[test]
fn an_unopened_workspace_loses_only_the_pane_that_was_closed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut it = unvisited(root.path())?;
    let (a, b) = (it.first.id, it.second.id);
    let all = Command::CloseAll {
        worktree: it.other.clone(),
    };
    let before = it.strip();
    // Printing just now, and a worker that does not say when it printed.
    let now = "CAST(unixepoch('subsec')*1000 AS INTEGER)";
    for at in [now, "NULL"] {
        for busy in [close(a, false), close(it.ended, true), all.clone()] {
            printed(&it.first, at);
            let refused = request(&mut it.h, busy).unwrap_err();
            assert!(refused.contains("still working"), "{refused}");
        }
    }
    printed(&it.first, "1");
    let key = it.other.to_str().unwrap().to_owned();
    let app = it.h.state_mut();
    app.saved.workspaces.get_mut(&key).unwrap().pinned = 2;
    let refused = request(&mut it.h, close(b, false)).unwrap_err();
    assert!(refused.contains("pinned"), "{refused}");
    it.h.state_mut()
        .saved
        .workspaces
        .get_mut(&key)
        .unwrap()
        .pinned = 0;
    assert!(it.strip().tabs == before.tabs);
    assert!(!it.first.stopped() && !it.second.stopped());

    request(&mut it.h, close(b, false)).unwrap();
    assert!(it.second.stopped() && !it.first.stopped());
    let after = it.strip();
    assert!(after.tabs == [before.tabs[0].clone(), before.tabs[2].clone()]);
    assert_eq!((after.front, after.last_activity_at), (1, Some(7)));
    request(&mut it.h, close(it.ended, false)).unwrap();
    let left = SavedTab::Terminal(Split::Leaf(a));
    assert!(it.strip().tabs == [before.tabs[0].clone(), left]);
    // Its worker has not ended yet, and still the pane does not return.
    it.visit();
    assert_eq!(it.panes(), [a]);
    Ok(())
}

#[test]
fn a_title_waits_for_the_first_visit() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut it = unvisited(root.path())?;
    let id = it.first.id;
    let title = |title: &str| Command::SetPaneTitle {
        pane: Pane::Terminal(id),
        title: title.into(),
    };
    let names = |it: &Unvisited| {
        let (saved, _) = Saved::load(it.h.state().store.profile_dir());
        saved.pane_names.get(&id).cloned()
    };
    request(&mut it.h, title("Build")).unwrap();
    it.strip();
    assert_eq!(names(&it).as_deref(), Some("Build"));
    request(&mut it.h, title("")).unwrap();
    assert_eq!(names(&it), None);
    request(&mut it.h, title("Tests")).unwrap();
    it.visit();
    let other = it.other.clone();
    let pane = it.h.state_mut().terminal_from_cli(&other, id).unwrap();
    assert_eq!(pane.name.as_deref(), Some("Tests"));
    Ok(())
}

#[test]
fn a_newer_layout_on_disk_is_neither_written_over_nor_contradicted() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut it = unvisited(root.path())?;
    let file = it.h.state().store.profile_dir().join("desktop.json");
    let theirs = fs::read_to_string(&file)?.replacen('{', r#"{"later": 1,"#, 1);
    fs::write(&file, &theirs)?;
    let refused = request(&mut it.h, close(it.second.id, false)).unwrap_err();
    assert!(refused.contains("changed the file"), "{refused}");
    assert!(!it.second.stopped());
    assert_eq!(fs::read_to_string(&file)?, theirs);
    Ok(())
}

#[test]
fn a_workspace_opened_while_its_pane_is_looked_up_gets_the_text_once() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut it = unvisited(root.path())?;
    let profile = it.h.state().store.profile_dir().to_owned();
    let command = send(Pane::Terminal(it.second.id), "one");
    let asked = thread::spawn(move || ask(&profile, &command, LIMIT));
    let ctx = it.h.ctx.clone();
    let looking = |it: &mut Unvisited| {
        let app = it.h.state_mut();
        app.instance.as_mut().unwrap().commands.waiting = true;
        app.cli_requests(&ctx);
        let commands = &app.instance.as_ref().unwrap().commands;
        commands.checking.is_some()
    };
    while !looking(&mut it) {
        thread::sleep(Duration::from_millis(2));
    }
    it.visit();
    while looking(&mut it) {
        thread::sleep(Duration::from_millis(2));
    }
    asked.join().unwrap()?;
    assert_eq!(typed(&it.second), [b"one\r"]);
    assert_eq!(it.panes(), [it.second.id, it.ended, it.first.id]);
    Ok(())
}

#[test]
fn an_archived_missing_or_sleeping_workspace_is_named_and_left_alone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut it = unvisited(root.path())?;
    let id = it.second.id;
    let store = it.h.state().store.clone();
    let project = store.list()?.into_iter().find(|p| p.path == it.other);
    let project = project.unwrap();
    let commands = [
        send(Pane::Terminal(id), "x"),
        close(id, false),
        Command::CloseAll {
            worktree: it.other.clone(),
        },
    ];
    let before = it.strip();
    let away = root.path().join("away");
    for (gone, why) in [(false, "is archived"), (true, "cannot be opened")] {
        if gone {
            fs::rename(&it.other, &away)?;
        } else {
            store.set_archived(&project, &it.other, true)?;
        }
        for command in &commands {
            let refused = request(&mut it.h, command.clone()).unwrap_err();
            assert!(refused.contains(why), "{refused}");
        }
        if gone {
            fs::rename(&away, &it.other)?;
        } else {
            store.set_archived(&project, &it.other, false)?;
        }
    }
    assert!(typed(&it.second).is_empty() && !it.second.stopped());
    assert!(it.strip() == before);
    let unknown = Uuid::new_v4();
    let refused = request(&mut it.h, close(unknown, false)).unwrap_err();
    assert!(refused.contains("no open terminal pane"), "{refused}");
    // Asleep: no pane is left, and none is started.
    let done = request(&mut it.h, commands[2].clone()).unwrap();
    assert_eq!(done.message, "Closed 2 terminal tabs.");
    let sessions = it.h.state().sessions.list()?.len();
    let refused = request(&mut it.h, send(Pane::ActiveIn(it.other.clone()), "x")).unwrap_err();
    assert!(refused.contains("no open terminal pane"), "{refused}");
    assert_eq!(it.h.state().sessions.list()?.len(), sessions);
    assert!(it.strip().tabs == [SavedTab::File("plan".into())]);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_workspace_is_not_said_to_be_of_no_project_while_its_disk_does_not_answer() -> io::Result<()> {
    use crate::reach::tests::{Away, profile, quickly};
    let root = tempfile::tempdir()?;
    let store = profile(root.path(), &["alpha", "beta"], "alpha")?;
    let away = Away::new(&root.path().join("beta"))?;
    let place = |name: &str| canonical_path(&root.path().join(name));
    let (alpha, beta) = (place("alpha")?, place("beta")?);
    let refused = quickly(|| project_of(&store, &beta)).unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::TimedOut);
    assert_eq!(quickly(|| project_of(&store, &alpha))?.path, alpha);
    away.end()
}

#[test]
fn an_automation_that_is_off_starts_no_run_and_the_caller_hears_why() -> io::Result<()> {
    use ruca_sessions::chat::{
        Provider,
        schedule::local::{Save, Target, Timing},
    };
    let root = tempfile::tempdir()?;
    let (mut h, workspace) = owned(root.path())?;
    let chats = h.state().sessions.chats()?;
    let target = Target::Workspace {
        cwd: &workspace,
        provider: Provider::Codex,
    };
    let new = Save::Propose(None);
    let job = chats.save_local_schedule(new, target, "A", "B", Timing::Interval(3600))?;
    let why = request(&mut h, Command::RunAutomation { id: job.id }).unwrap_err();
    assert!(why.contains("disabled"), "{why}");
    assert!(chats.schedule_history(job.id, 10)?.is_empty());
    let gone = Uuid::nil();
    assert!(request(&mut h, Command::RunAutomation { id: gone }).is_err());
    // It was not the user who asked.
    h.state_mut().page = Page::Automations;
    crate::automations::settled(&mut h);
    assert_eq!(h.state().automations_error(), None);
    Ok(())
}
