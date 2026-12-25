use super::*;

fn git(repo: &Path, args: &[&str]) -> io::Result<String> {
    let out = std::process::Command::new("git")
        .current_dir(repo)
        .args([
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=local@example.invalid",
        ])
        .args(args)
        .output()?;
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_owned())
}

fn project(root: &Path, linked: bool) -> io::Result<(Desktop, PathBuf)> {
    let repo = root.join("project");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    fs::write(repo.join("tracked"), "base")?;
    fs::write(
        repo.join("orca.yaml"),
        "scripts:\n  setup: |\n    echo setup > setup-ran\n",
    )?;
    git(&repo, &["add", "."])?;
    git(&repo, &["commit", "-qm", "base"])?;
    let store = Store::new(root.join("state"));
    let project = store.add(&repo)?;
    if linked {
        let w = store.create_worktree(&project, "feature/source", Some(&root.join("source")))?;
        fs::write(w.path.join("tracked"), "source commit")?;
        git(&w.path, &["commit", "-qam", "source"])?;
        store.select_workspace(&project, &w)?;
    }
    let mut app = Desktop::new(store)?;
    let path = app.workspace.clone().unwrap();
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    app.settings.right_click_paste = false;
    let bin = root.join("bin");
    fs::create_dir(&bin)?;
    let file = bin.join(format!("codex{}", std::env::consts::EXE_SUFFIX));
    fs::write(&file, "fixture only")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o700))?;
    }
    app.installed_agents = ruca_terminal::agents::installed_on(bin.as_os_str());
    assert_eq!(app.installed_agents.len(), 1);
    app.agents = app.installed_agents.clone();
    Ok((app, path))
}

fn setup(root: &Path, linked: bool) -> io::Result<(Window, PathBuf, Fixture)> {
    let (mut app, path) = project(root, linked)?;
    let agent = Fixture::new(&app, &path)?;
    let mut pane = agent.terminal(&app, "Source")?;
    pane.session.feed_find_fixture(
        "selected output\r\n````rust\r\n\x1b[32mvisible\x1b[0m text\x1b]2;window title\x07",
    );
    app.benches.insert(
        path.clone(),
        Tabs::new(vec![Tab::Browser, Tab::Terminal(Split::Leaf(pane))], 1),
    );
    Ok((paint(app), path, agent))
}

fn menu(h: &mut Window, id: egui::Id, header: bool) {
    let rect = h.ctx.read_response(id).unwrap().rect;
    let pos = egui::pos2(
        rect.center().x,
        rect.top() + if header { -12. } else { 52. },
    );
    for pressed in [true, false] {
        h.input_mut().events.extend([
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Secondary,
                modifiers: Modifiers::NONE,
            },
        ]);
        h.step();
    }
    h.run_steps(3);
}

fn preview(h: &mut Window, agent: &Fixture, header: bool) {
    let id = agent.pane(h).input_id();
    menu(h, id, header);
    click(h, "Fork Agent Session…");
    h.get_by_label("Fork Agent Session");
}

fn wait(h: &mut Window) {
    let deadline = Instant::now() + Duration::from_secs(12);
    while h.state().agent_fork.is_some()
        && h.query_by_label_contains("Could not finish the fork")
            .is_none()
    {
        h.run_steps(2);
        assert!(Instant::now() < deadline, "fork did not settle");
        std::thread::sleep(Duration::from_millis(8));
    }
    h.run_steps(3);
}

#[test]
fn copy_and_cancel_leave_the_repository_terminal_and_source_focus_intact() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, agent) = setup(root.path(), false)?;
    let id = agent.pane(&h).input_id();
    let before = git(&path, &["worktree", "list", "--porcelain"])?;
    preview(&mut h, &agent, false);
    let draft = h.get_by_role(Role::MultilineTextInput).value().unwrap();
    assert!(draft.contains("selected output") && draft.contains("visible text"));
    assert!(draft.contains("`````text") && !draft.contains("window title"));
    click(&mut h, "Cancel");
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(id));
    preview(&mut h, &agent, true);
    h.get_by_role(Role::MultilineTextInput).focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    text(&mut h, "edited context");
    h.run_steps(4);
    assert_eq!(
        h.get_by_role(Role::MultilineTextInput).value().as_deref(),
        Some("edited context")
    );
    h.get_by_label("Copy context").click();
    h.run_steps(1);
    assert!(
        h.output()
            .platform_output
            .commands
            .contains(&egui::OutputCommand::CopyText("edited context".into()))
    );
    h.run_steps(2);
    assert!(h.state().agent_fork.is_none());
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(id));
    assert_eq!(git(&path, &["worktree", "list", "--porcelain"])?, before);
    assert!(!h.state().store.profile_dir().join("worktrees").exists());
    assert!(agent.input().is_empty());
    Ok(())
}

#[test]
fn create_uses_the_linked_sources_commit_once_and_never_runs_or_sends_the_draft() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, path, agent) = setup(root.path(), true)?;
    assert_eq!(git(&path, &["branch", "--show-current"])?, "feature/source");
    fs::write(path.join("tracked"), "unstaged edit")?;
    fs::write(path.join("local"), "untracked")?;
    let before = git(&path, &["status", "--porcelain"])?;
    let head = git(&path, &["rev-parse", "HEAD"])?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let hook = root.path().join("project/.git/hooks/post-checkout");
        fs::write(&hook, "#!/bin/sh\nprintf hook > hook-ran\n")?;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o700))?;
    }
    preview(&mut h, &agent, false);
    let shown = h.get_by_role(Role::MultilineTextInput).value().unwrap();
    h.get_by_label("Create fork").click();
    h.get_by_label("Create fork").click();
    h.run_steps(3);
    wait(&mut h);
    assert!(h.state().agent_fork.is_none());
    let app = h.state();
    let target = app.workspace.clone().unwrap();
    assert_ne!(target, path);
    assert_eq!(app.workspaces.len(), 3);
    assert_eq!(git(&target, &["rev-parse", "HEAD"])?, head);
    assert_eq!(
        git(&target, &["branch", "--show-current"])?,
        "feature-source-fork"
    );
    assert_eq!(fs::read_to_string(target.join("tracked"))?, "source commit");
    for file in ["local", "setup-ran", "hook-ran"] {
        assert!(!target.join(file).exists());
    }
    assert_eq!(git(&path, &["status", "--porcelain"])?, before);
    assert_eq!(fs::read_to_string(path.join("tracked"))?, "unstaged edit");
    assert_eq!(
        app.metadata[&target].name.as_deref(),
        Some("Fork of feature/source")
    );
    assert!(app.metadata[&target].parent.is_none());
    let tabs = &app.benches[&target];
    let Some(Tab::Draft(id)) = tabs.front() else {
        panic!("expected one independent draft")
    };
    assert_eq!(tabs.list.len(), 1);
    assert_eq!(tabs.chat_drafts[id].composer(), shown);
    assert_eq!(tabs.chat_drafts[id].tab_agent(), Some("codex"));
    assert!(tabs.chat_drafts[id].conversation().is_none());
    h.get_by_role_and_label(Role::Button, "Agent settings");
    assert!(app.session_starts.is_empty());
    assert_eq!(app.sessions.list()?.len(), 1);
    assert_eq!(app.sessions.chats()?.list()?.len(), 1);
    assert!(agent.input().is_empty());
    assert!(app.benches[&path].front().unwrap().has_session(agent.id));
    Ok(())
}

#[test]
fn a_fork_goes_into_the_project_s_own_folder_as_the_preview_says() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, agent) = setup(root.path(), false)?;
    let store = h.state().store.clone();
    store.set_worktree_folder(&path, Some(Path::new(".ruca/worktrees")))?;
    preview(&mut h, &agent, false);
    let target = path.join(".ruca").join("worktrees").join("main-fork");
    h.get_by_label(&target.display().to_string());
    click(&mut h, "Create fork");
    wait(&mut h);
    assert_eq!(h.state().workspace.as_ref(), Some(&target));
    assert_eq!(git(&path, &["status", "--porcelain"])?, "");
    assert!(agent.input().is_empty());
    Ok(())
}

#[test]
fn a_branch_change_while_reviewing_refuses_creation_and_preserves_context() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, agent) = setup(root.path(), false)?;
    preview(&mut h, &agent, false);
    let before = h.get_by_role(Role::MultilineTextInput).value().unwrap();
    git(&path, &["switch", "-qc", "elsewhere"])?;
    click(&mut h, "Create fork");
    wait(&mut h);
    h.get_by_label_contains("source checkout, branch or commit changed");
    assert_eq!(
        h.get_by_role(Role::MultilineTextInput).value().unwrap(),
        before
    );
    assert_eq!(git(&path, &["branch", "--show-current"])?, "elsewhere");
    assert_eq!(
        git(&path, &["worktree", "list", "--porcelain"])?
            .lines()
            .filter(|l| l.starts_with("worktree "))
            .count(),
        1
    );
    assert!(!h.state().store.profile_dir().join("worktrees").exists());
    click(&mut h, "Cancel");
    preview(&mut h, &agent, false);
    h.get_by_label("Fork of elsewhere");
    click(&mut h, "Cancel");
    assert!(agent.input().is_empty());
    Ok(())
}

#[test]
fn only_the_clicked_installed_agent_can_fork_and_unsaved_files_keep_the_source_open()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = project(root.path(), false)?;
    let agent = Fixture::new(&app, &path)?;
    let shell = Fixture::new(&app, &path)?;
    // A fresh managed direct agent has argv. Reusing its display name
    // without that command must not expose the action on an ordinary shell.
    for f in [&agent, &shell] {
        f.db.execute("DROP TABLE terminal_chat", []).unwrap();
    }
    let mut left = agent.terminal(&app, "Left")?;
    left.argv = Some(app.installed_agents[0].command());
    left.session.feed_find_fixture("left-only output");
    let mut right = shell.terminal(&app, "codex")?;
    right.session.feed_find_fixture("private text from sibling");
    right.defer_focus();
    let split = Split::Branch {
        ratio: Default::default(),
        down: false,
        first: Box::new(Split::Leaf(left)),
        second: Box::new(Split::Leaf(right)),
    };
    let editor = app.explorer.as_mut().unwrap();
    editor.preview("tracked".into())?;
    editor.documents[0].text = "unsaved buffer".into();
    app.benches.insert(
        path.clone(),
        Tabs::new(vec![Tab::File("tracked".into()), Tab::Terminal(split)], 1),
    );
    let mut h = paint(app);
    let id = shell.pane(&h).input_id();
    menu(&mut h, id, false);
    assert!(h.query_by_label("Fork Agent Session…").is_none());
    h.key_press(Key::Escape);
    h.run_steps(3);
    preview(&mut h, &agent, true);
    let shown = h.get_by_role(Role::MultilineTextInput).value().unwrap();
    assert!(shown.contains("left-only output") && !shown.contains("private text from sibling"));
    click(&mut h, "Create fork");
    wait(&mut h);
    let app = h.state();
    assert!(app.agent_fork.is_none());
    assert_eq!(app.workspace.as_ref(), Some(&path));
    assert_eq!(
        app.explorer.as_ref().unwrap().documents[0].text,
        "unsaved buffer"
    );
    assert_eq!(fs::read_to_string(path.join("tracked"))?, "base");
    let target = &app.workspaces.iter().find(|w| !w.is_main).unwrap().path;
    let tabs = &app.benches[target];
    let Some(Tab::Draft(id)) = tabs.front() else {
        panic!("missing independent draft")
    };
    assert_eq!(tabs.chat_drafts[id].composer(), shown);
    assert!(agent.input().is_empty() && shell.input().is_empty());
    Ok(())
}

#[test]
fn an_occupied_destination_can_be_reviewed_and_retried_without_overwriting_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, agent) = setup(root.path(), false)?;
    let taken = h
        .state()
        .store
        .profile_dir()
        .join("worktrees/project/main-fork");
    fs::create_dir_all(&taken)?;
    fs::write(taken.join("keep"), "original")?;
    preview(&mut h, &agent, false);
    let before = h.get_by_role(Role::MultilineTextInput).value().unwrap();
    click(&mut h, "Create fork");
    wait(&mut h);
    h.get_by_label_contains("partial changes before retrying");
    assert_eq!(fs::read_to_string(taken.join("keep"))?, "original");
    assert_eq!(
        h.get_by_role(Role::MultilineTextInput).value().unwrap(),
        before
    );
    h.get_all_by_role(Role::TextInput)
        .find(|node| node.value().as_deref() == Some("main-fork"))
        .unwrap()
        .focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    text(&mut h, "retry-fork");
    click(&mut h, "Create fork");
    wait(&mut h);
    assert!(h.state().agent_fork.is_none());
    assert_eq!(
        h.state().workspace.as_ref().unwrap().file_name().unwrap(),
        "retry-fork"
    );
    assert_eq!(fs::read_to_string(taken.join("keep"))?, "original");
    Ok(())
}

#[test]
fn a_replaced_agent_link_cannot_fork_the_previous_preview() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, path, agent) = setup(root.path(), false)?;
    preview(&mut h, &agent, false);
    agent
        .chats
        .execute("UPDATE chats SET thread=?", [Uuid::new_v4().to_string()])
        .unwrap();
    click(&mut h, "Create fork");
    wait(&mut h);
    h.get_by_label_contains("original conversation is no longer available");
    assert_eq!(h.state().workspace.as_ref(), Some(&path));
    assert!(!h.state().store.profile_dir().join("worktrees").exists());
    assert!(agent.input().is_empty());
    Ok(())
}

#[test]
fn a_folder_only_terminal_never_offers_worktree_creation() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, path) = window(root.path())?;
    let agent = Fixture::new(&app, &path)?;
    let pane = agent.terminal(&app, "Agent")?;
    let id = pane.input_id();
    app.benches
        .insert(path, Tabs::new(vec![Tab::Terminal(Split::Leaf(pane))], 0));
    let mut h = paint(app);
    menu(&mut h, id, false);
    h.get_by_label("Copy Context");
    assert!(h.query_by_label("Fork Agent Session…").is_none());
    Ok(())
}
