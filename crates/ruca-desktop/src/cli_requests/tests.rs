use super::*;
use crate::{
    single_instance::{Claim, claim},
    split::Split,
    tests::window,
};
use ruca_sessions::desktop::{Reply, ask};
use std::{fs, thread, time::Duration};

const LIMIT: Duration = Duration::from_secs(20);

type Harness = egui_kittest::Harness<'static, Desktop>;

/// The harness window, as the owner of its profile.
fn owned(root: &Path) -> io::Result<(Harness, PathBuf)> {
    let mut h = window(root)?;
    let profile = h.state().store.profile_dir().to_owned();
    let Claim::Owner(mut instance) = claim(&profile, None, LIMIT, false)? else {
        panic!("the profile is free");
    };
    instance.listen(&h.ctx);
    h.state_mut().instance = Some(instance);
    let workspace = h.state().workspace.clone().unwrap();
    Ok((h, workspace))
}

/// Ask as the command line does, and have the window look without drawing: a frame would
/// read the made-up state of the test's panes again.
fn request(h: &mut Harness, command: Command) -> Reply {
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

fn front(h: &Harness, workspace: &Path) -> String {
    h.state().benches[workspace].front().unwrap().key()
}

fn position(h: &Harness, workspace: &Path, path: &str) -> Option<SourcePosition> {
    let id = h.state().benches[workspace].editor_id(workspace, Path::new(path));
    h.ctx.data_mut(|d| d.get_temp(id.with("terminal-position")))
}

/// A record of a session whose start failed, so nothing runs.
fn pane(app: &Desktop, cwd: &Path) -> io::Result<Terminal> {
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
    let asked = thread::spawn(move || ask(&profile, &command, LIMIT));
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
        let asked = thread::spawn(move || ask(&profile, &Command::Show, LIMIT));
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
