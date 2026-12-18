use super::*;
use crate::{
    split::Split,
    tabs::{ClosedTab, Tabs},
    tests::window,
};
use egui::{Key, Modifiers};
use std::{
    fs,
    sync::mpsc,
    time::{Duration, Instant},
};

// A directory cannot execute a worker. Its failed start leaves a real session
// record to attach, without running the test user's shell or an agent.
fn record(sessions: &ruca_sessions::Store, cwd: &Path, argv: &[OsString]) -> io::Result<Terminal> {
    let before = sessions.list()?;
    assert!(sessions.start(cwd, argv, cwd).is_err());
    let info = sessions
        .list()?
        .into_iter()
        .find(|new| !before.iter().any(|old| old.id == new.id))
        .unwrap();
    let mut terminal = Terminal::attach(sessions.open(info.id)?)?;
    terminal.ended = true;
    Ok(terminal)
}

fn finish(app: &mut Desktop) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !app.session_starts.is_empty() {
        app.finish_session_start();
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
}

fn terminal_snapshot(tabs: &mut Tabs) -> ClosedTerminal {
    let Some(ClosedTab::Terminal(snapshot)) = tabs.closed.pop() else {
        panic!("expected a terminal snapshot")
    };
    snapshot
}

#[test]
fn a_closed_split_reopens_as_one_fresh_configured_shell_without_replaying_its_command()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let workspace = app.workspace.clone().unwrap();
    let child = workspace.join("child");
    fs::create_dir(&child)?;
    let first = record(&app.sessions, &workspace, &[])?;
    let previous = first.id();
    let mut active = record(
        &app.sessions,
        &child,
        &["codex".into(), "resume".into(), "old command".into()],
    )?;
    let old = active.id();
    active.focused = true;
    active.name = Some("Build pane".into());
    let tabs = app.benches.get_mut(&workspace).unwrap();
    tabs.reveal(Tab::new_chat());
    tabs.move_to_group(tabs.front, true, true, false);
    let split = Split::Branch {
        ratio: Default::default(),
        down: false,
        first: Box::new(Split::Leaf(first)),
        second: Box::new(Split::Leaf(active)),
    };
    tabs.reveal(Tab::Terminal(split));
    tabs.colors.insert(previous.to_string(), "#abcdef".into());
    tabs.titles
        .insert(previous.to_string(), "Build tools".into());
    tabs.pin(tabs.front);
    let index = tabs.front;
    assert!(tabs.in_group(index) && index < tabs.pinned);
    app.close_tab(&workspace, index);
    let tabs = app.benches.get_mut(&workspace).unwrap();
    tabs.focus(tabs.index_of(&Tab::Chat.key()).unwrap());
    let snapshot = terminal_snapshot(tabs);
    let approved = std::env::current_exe()?;
    app.settings.terminal_shell = approved.display().to_string();
    app.settings.shell_arguments = "--fresh --test".into();
    let (send, receive) = mpsc::channel();
    app.reopen_terminal(&ctx, &workspace, snapshot, move |sessions, cwd, argv| {
        send.send((cwd.to_owned(), argv.to_vec())).unwrap();
        record(sessions, cwd, argv)
    });
    let tabs = app.benches.get_mut(&workspace).unwrap();
    assert_eq!(tabs.front, index);
    assert!(matches!(tabs.front(), Some(Tab::Starting(_))));
    assert!(tabs.in_group(index) && index < tabs.pinned);
    assert_eq!(tabs.colors[&tabs.list[index].key()], "#abcdef");
    let other = tabs.index_of(&Tab::Chat.key()).unwrap();
    tabs.focus(other);
    finish(app);
    let (cwd, argv) = receive.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(cwd, child.canonicalize()?);
    assert_eq!(
        argv,
        [approved.into_os_string(), "--fresh".into(), "--test".into()]
    );
    let tabs = &app.benches[&workspace];
    assert_eq!(tabs.front, other);
    assert_eq!(tabs.group_fronts(), Some((other, index)));
    let Tab::Terminal(Split::Leaf(reopened)) = &tabs.list[index] else {
        panic!("expected one shell")
    };
    assert_ne!(reopened.id(), old);
    assert_ne!(reopened.id(), previous);
    assert_eq!(reopened.startup_cwd(), cwd);
    assert_eq!(reopened.name.as_deref(), Some("Build pane"));
    assert_eq!(tabs.colors[&reopened.id().to_string()], "#abcdef");
    assert_eq!(tabs.title(index), "Build tools");
    assert!(!tabs.titles.contains_key(&previous.to_string()));
    assert!(index < tabs.pinned && tabs.in_group(index));
    Ok(())
}

#[test]
fn the_shortcut_obeys_mixed_close_order_and_an_invalid_shell_preserves_the_snapshot()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    let agent = record(
        &h.state().sessions,
        &workspace,
        &["claude".into(), "--resume".into()],
    )?;
    let old = agent.id();
    let app = h.state_mut();
    app.settings.terminal_shell = workspace.join("missing-shell").display().to_string();
    let tabs = app.benches.get_mut(&workspace).unwrap();
    tabs.reveal(Tab::Terminal(Split::Leaf(agent)));
    h.run_steps(3);
    h.key_press_modifiers(Modifiers::COMMAND, Key::W);
    h.run_steps(3);
    assert!(
        !h.state().benches[&workspace]
            .list
            .iter()
            .any(|tab| tab.has_session(old))
    );
    let app = h.state_mut();
    let page = app.benches[&workspace]
        .index_of(&Tab::Browser.key())
        .unwrap();
    app.close_tab(&workspace, page);
    app.next = Some(crate::Navigation::File("notes".into()));
    h.run_steps(3);
    assert!(matches!(h.state().front_tab(), Some(Tab::File(_))));
    h.key_press_modifiers(Modifiers::COMMAND, Key::W);
    h.run_steps(3);
    // The most recent editor reopens permanently, then the browser, then the terminal.
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::T);
    h.run_steps(3);
    assert!(matches!(h.state().front_tab(), Some(Tab::File(path)) if path == Path::new("notes")));
    assert!(h.state().benches[&workspace].preview.is_none());
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::T);
    h.run_steps(3);
    assert!(matches!(h.state().front_tab(), Some(Tab::Browser)));
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::T);
    h.run_steps(3);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    assert!(
        app.error
            .as_deref()
            .is_some_and(|e| e.contains("missing-shell"))
    );
    assert!(app.session_starts.is_empty());
    let snapshot = terminal_snapshot(app.benches.get_mut(&workspace).unwrap());
    assert!(
        snapshot.name.is_none(),
        "the program name is not a user title"
    );
    app.settings.terminal_shell.clear();
    app.reopen_terminal(&ctx, &workspace, snapshot, |sessions, cwd, argv| {
        assert!(argv.is_empty(), "use the default shell");
        record(sessions, cwd, argv)
    });
    finish(app);
    let Some(Tab::Terminal(Split::Leaf(new))) = app.front_tab() else {
        panic!("missing shell")
    };
    assert_ne!(new.id(), old);
    assert_eq!(new.title, "Shell");
    assert_eq!(new.name, None);
    assert!(
        app.benches
            .get_mut(&workspace)
            .unwrap()
            .closed
            .pop()
            .is_none()
    );
    Ok(())
}

#[test]
fn sleeping_or_removing_a_worker_slot_does_not_record_a_user_close() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let app = h.state_mut();
    let workspace = app.workspace.clone().unwrap();
    let shell = record(&app.sessions, &workspace, &[])?;
    let tabs = app.benches.get_mut(&workspace).unwrap();
    tabs.reveal(Tab::Terminal(Split::Leaf(shell)));
    tabs.reveal(Tab::Starting(Uuid::new_v4()));
    app.sleep_workspace(&workspace);
    let tabs = app.benches.get_mut(&workspace).unwrap();
    assert!(tabs.closed.pop().is_none());
    assert!(
        !tabs
            .list
            .iter()
            .any(|t| matches!(t, Tab::Terminal(_) | Tab::Starting(_)))
    );
    tabs.reveal(Tab::Starting(Uuid::new_v4()));
    app.close_tab(&workspace, app.benches[&workspace].front);
    assert!(
        app.benches
            .get_mut(&workspace)
            .unwrap()
            .closed
            .pop()
            .is_none()
    );
    Ok(())
}

#[test]
fn startup_directory_must_still_be_in_the_original_workspace() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("work");
    let child = path.join("child");
    fs::create_dir_all(&child)?;
    let workspace = ruca_workspace::canonical_path(&path)?;
    let root = workspace.canonicalize()?;
    let old = child.canonicalize()?;
    assert_eq!(reopen_cwd(&workspace, &old)?, old);
    // An unregistered Agents folder can still use Windows' verbatim path.
    assert_eq!(reopen_cwd(&root, &old)?, old);
    assert_eq!(reopen_cwd(&workspace, &tmp.path().canonicalize()?)?, root);
    fs::remove_dir(&child)?;
    assert_eq!(reopen_cwd(&workspace, &old)?, root);
    fs::write(&child, "not a directory")?;
    assert_eq!(reopen_cwd(&workspace, &old)?, root);
    #[cfg(unix)]
    {
        fs::remove_file(&child)?;
        std::os::unix::fs::symlink(tmp.path(), &child)?;
        assert_eq!(reopen_cwd(&workspace, &old)?, root);
        let moved = tmp.path().join("moved");
        fs::rename(&path, &moved)?;
        std::os::unix::fs::symlink(moved, &path)?;
        assert!(reopen_cwd(&workspace, &old).is_err());
    }
    Ok(())
}

#[test]
fn only_the_ten_latest_shells_and_pages_are_kept_without_evicting_drafts() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = ruca_sessions::Store::at(&root.path().join("profile"))?;
    let mut tabs = Tabs::default();
    let draft = Uuid::new_v4();
    tabs.reveal(Tab::Draft(draft));
    tabs.chat_draft(draft, &[]).add_to_composer("unsent");
    let closed = tabs.close(0);
    tabs.remember_closed(closed);
    let mut pages = vec![];
    let original = record(&sessions, root.path(), &[])?.id();
    for n in 0..12 {
        let mut t = Terminal::attach(sessions.open(original)?)?;
        t.name = Some(n.to_string());
        tabs.reveal(Tab::Terminal(Split::Leaf(t)));
        let closed = tabs.close(0);
        tabs.remember_closed(closed);
        let browser = Uuid::new_v4();
        pages.push(browser);
        tabs.browser_pages
            .restore(browser, Some("https://local.example/"));
        tabs.reveal(Tab::BrowserPage(browser));
        let closed = tabs.close(0);
        tabs.remember_closed(closed);
    }
    assert!(tabs.browser_pages.saved_address(pages[0]).is_none());
    assert!(tabs.browser_pages.saved_address(pages[2]).is_some());
    for n in (2..12).rev() {
        let Some(ClosedTab::Tool(page)) = tabs.closed.pop() else {
            panic!("missing page")
        };
        assert!(matches!(*page, Tab::BrowserPage(id) if id == pages[n]));
        assert_eq!(terminal_snapshot(&mut tabs).name, Some(n.to_string()));
    }
    let Some(ClosedTab::Tool(tab)) = tabs.closed.pop() else {
        panic!("missing draft")
    };
    assert!(matches!(*tab, Tab::Draft(id) if id == draft));
    assert_eq!(tabs.chat_drafts[&draft].composer(), "unsent");
    assert!(tabs.closed.pop().is_none());
    Ok(())
}

#[test]
fn cancelling_a_reopen_or_losing_its_worker_does_not_recreate_the_slot() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let workspace = app.workspace.clone().unwrap();
    let before = app.benches[&workspace].list.len();
    for cancel in [true, false] {
        let old = record(&app.sessions, &workspace, &[])?;
        let index = app.benches.get_mut(&workspace).unwrap().insert_in_group(
            Tab::Terminal(Split::Leaf(old)),
            false,
            None,
        );
        app.close_tab(&workspace, index);
        let snapshot = terminal_snapshot(app.benches.get_mut(&workspace).unwrap());
        app.reopen_terminal(&ctx, &workspace, snapshot, move |sessions, cwd, argv| {
            if cancel {
                record(sessions, cwd, argv)
            } else {
                Err(io::Error::other("start refused"))
            }
        });
        assert!(matches!(app.front_tab(), Some(Tab::Starting(_))));
        assert!(
            app.benches
                .get_mut(&workspace)
                .unwrap()
                .closed
                .pop()
                .is_none()
        );
        if cancel {
            app.close_tab(&workspace, app.benches[&workspace].front);
        }
        finish(app);
        let tabs = app.benches.get_mut(&workspace).unwrap();
        assert_eq!(tabs.list.len(), before);
        assert!(tabs.closed.pop().is_none());
        assert_eq!(app.error.as_deref(), (!cancel).then_some("start refused"));
    }
    Ok(())
}
