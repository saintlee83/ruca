use super::*;

#[test]
fn the_command_is_always_in_the_name() {
    let named = |title, words: &[&str]| {
        let argv: Vec<_> = words.iter().map(OsString::from).collect();
        name(title, &argv)
    };
    assert_eq!(named(None, &[]), None);
    assert_eq!(named(Some("Shell"), &[]).as_deref(), Some("Shell"));
    let dev = ["npm", "run", "dev"];
    // Quoted as it can be typed there.
    let typed = match cfg!(windows) {
        true => r#""npm" "run" "dev""#,
        false => "npm run dev",
    };
    assert_eq!(named(Some(""), &dev).as_deref(), Some(typed));
    let titled = named(Some("Tests"), &dev);
    assert_eq!(titled, Some(format!("{typed} (Tests)")));
    // Nothing in it can hide or break the line.
    let odd = named(None, &["sh", "-c", "a\n\u{1b}[2K\u{202e}b"]).unwrap();
    assert!(odd.contains("U+202E"), "{odd}");
    assert!(!odd.contains(char::is_control), "{odd:?}");
    let odd = named(Some("a\u{202e}   b"), &dev).unwrap();
    assert_eq!(odd, format!("{typed} (a⟨U+202E⟩ b)"));
    let long = named(None, &["x"; 2000]).unwrap();
    assert_eq!(long.chars().count(), TITLE_LIMIT + 1);
}

#[test]
fn a_split_discovered_while_loading_is_placed_only_once() -> std::io::Result<()> {
    use crate::cli_requests::tests::{front, owned, pane};
    for (down, child_first, target_present) in [
        (true, true, true),
        (false, false, true),
        (true, false, false),
    ] {
        let root = tempfile::tempdir()?;
        let (mut h, workspace) = owned(root.path())?;
        h.state_mut().fill_all_now();
        let before = front(&h, &workspace);
        let app = h.state_mut();
        let project = project_of(&app.store, &workspace)?;
        // Simulate the two attachments without depending on worker timing.
        let mut parent = pane(app, &workspace)?;
        let target = parent.id();
        parent.expanded = true;
        let mut terminal = pane(app, &workspace)?;
        let id = terminal.id();
        let argv = [OsString::from("example"), OsString::from("two words")];
        terminal.started_with(&argv);
        let mut found = Terminal::attach(app.sessions.open(id)?)?;
        found.unseen = true;
        found.defer_focus();
        let tabs = app.benches.get_mut(&workspace).unwrap();
        let count = tabs.list.len();
        let mut inserted = vec![Tab::Terminal(Split::Leaf(found))];
        if target_present {
            inserted.insert(usize::from(child_first), Tab::Terminal(Split::Leaf(parent)));
        }
        tabs.list.extend(inserted);
        let done = app
            .show_created(Created {
                project,
                workspace: workspace.clone(),
                terminal,
                name: Some("CLI program".into()),
                beside: Some((target, down)),
            })
            .unwrap();
        assert_eq!(done.terminal, Some(id));
        assert_eq!(done.message.contains("separate tab"), !target_present);
        let tabs = &app.benches[&workspace];
        assert_eq!(tabs.list.len(), count + 1);
        assert_eq!(tabs.front().unwrap().key(), before);
        assert!(tabs.closed.is_empty());
        let Tab::Terminal(tree) = &tabs.list[count] else {
            panic!()
        };
        let leaves = tree.leaves();
        let child = leaves.last().unwrap();
        assert_eq!(child.id(), id);
        assert_eq!(child.name.as_deref(), Some("CLI program"));
        assert!(child.unseen);
        assert_eq!(child.restart_argv(&[]), argv);
        assert!(!child.grabs_focus());
        if target_present {
            assert!(matches!(tree, Split::Branch { down: axis, .. } if *axis == down));
            assert_eq!(leaves.len(), 2);
            assert_eq!(leaves[0].id(), target);
            assert!(!leaves[0].expanded);
        } else {
            assert_eq!(leaves.len(), 1);
        }
    }
    Ok(())
}

#[cfg(unix)]
mod started {
    use super::*;
    use crate::cli_requests::tests::{front, owned, request};
    use ruca_sessions::{State, Uuid, desktop::Command};
    use std::{fs, io, time::Duration};

    struct Stop(ruca_sessions::Store);
    impl Drop for Stop {
        fn drop(&mut self) {
            for info in self.0.list().into_iter().flatten() {
                let _ = self.0.open(info.id).and_then(|session| session.stop());
            }
        }
    }

    fn create(worktree: &Path, title: Option<&str>) -> Command {
        // Its second word would be two for a shell.
        let script = "echo \"$1\"; exec sleep 60";
        Command::Create {
            worktree: worktree.to_owned(),
            title: title.map(str::to_owned),
            argv: ["/bin/sh", "-c", script, "sh", "a  b; exit"]
                .map(Into::into)
                .into(),
        }
    }

    #[test]
    fn a_split_stays_behind_until_the_requested_pane_is_selected() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut h, workspace) = owned(root.path())?;
        let sessions = h.state().sessions.clone();
        let _stop = Stop(sessions.clone());
        let shown = front(&h, &workspace);
        let first = request(&mut h, create(&workspace, None))
            .unwrap()
            .terminal
            .unwrap();
        let split = |id| Command::Split {
            worktree: workspace.clone(),
            terminal: id,
            down: true,
            title: None,
            argv: vec!["/bin/sleep".into(), "60".into()],
        };
        let count = sessions.list()?.len();
        assert!(request(&mut h, split(Uuid::new_v4())).is_err());
        assert_eq!(sessions.list()?.len(), count);
        let child = request(&mut h, split(first)).unwrap().terminal.unwrap();
        assert_eq!(front(&h, &workspace), shown);
        let selected = Command::Switch {
            worktree: workspace.clone(),
            terminal: child,
        };
        request(&mut h, selected).unwrap();
        let Tab::Terminal(tree) = h.state().benches[&workspace].front().unwrap() else {
            panic!()
        };
        assert!(matches!(tree, Split::Branch { down: true, .. }));
        assert_eq!(
            tree.leaves().iter().map(|p| p.id()).collect::<Vec<_>>(),
            [first, child]
        );
        assert!(tree.leaves()[1].grabs_focus());
        Ok(())
    }

    #[test]
    fn a_program_starts_once_in_a_tab_behind_the_one_in_use() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut h, workspace) = owned(root.path())?;
        let sessions = h.state().sessions.clone();
        let _stop = Stop(sessions.clone());
        let (shown, before) = (front(&h, &workspace), sessions.list()?.len());
        let done = request(&mut h, create(&workspace, Some("Dev"))).unwrap();
        let id = done.terminal.unwrap();
        assert_eq!(sessions.list()?.len(), before + 1);
        let session = sessions.open(id)?;
        let waited = session.wait_for(Some("a  b; exit"), Duration::from_secs(60))?;
        assert!(matches!(waited, ruca_sessions::Waited::Found(_)));
        assert_eq!(front(&h, &workspace), shown);
        let tabs = &h.state().benches[&workspace];
        let pane = tabs.terminals().flat_map(Split::leaves);
        let pane = { pane }.find(|pane| pane.id() == id).unwrap();
        assert!(!pane.grabs_focus());
        let name = pane.name.clone().unwrap();
        assert!(name.starts_with("/bin/sh -c "), "{name}");
        assert!(name.ends_with(" (Dev)"), "{name}");
        let list = Command::List {
            worktree: workspace.clone(),
        };
        let listed = request(&mut h, list).unwrap().terminals;
        let title = |id| {
            let row = listed.iter().find(|row| row.id == id);
            row.and_then(|row| row.title.clone())
        };
        assert_eq!(title(id), Some(name));
        Ok(())
    }

    #[test]
    fn an_unopened_workspace_keeps_the_tab_and_a_strange_folder_gets_none() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut h, workspace) = owned(root.path())?;
        let sessions = h.state().sessions.clone();
        let _stop = Stop(sessions.clone());
        let other = root.path().join("other");
        fs::create_dir(&other)?;
        let other = canonical_path(&other)?;
        let before = sessions.list()?.len();
        let refused = request(&mut h, create(&other, None)).unwrap_err();
        assert!(refused.contains("not a workspace"), "{refused}");
        let refused = request(&mut h, create(&workspace, Some("a\nb"))).unwrap_err();
        assert!(refused.contains("one line"), "{refused}");
        assert_eq!(sessions.list()?.len(), before);

        h.state().store.add(&other)?;
        // What the user left there, and put to sleep.
        let left = [SavedTab::Draft(Uuid::new_v4()), SavedTab::File("a".into())];
        let key = other.to_str().unwrap().to_owned();
        let strip = crate::state::SavedTabs {
            tabs: left.to_vec(),
            front: 1,
            asleep: true,
            ..Default::default()
        };
        h.state_mut().saved.workspaces.insert(key, strip);
        let done = request(&mut h, create(&other, None)).unwrap();
        let id = done.terminal.unwrap();
        assert!(!h.state().benches.contains_key(&other));
        let strip = h.state().saved.workspace_tabs(&other).unwrap();
        assert_eq!((strip.asleep, strip.front), (false, 1));
        assert!(strip.tabs[..2] == left, "what was there is lost");
        assert_eq!(strip.tabs.len(), 3);
        let list = Command::List {
            worktree: other.clone(),
        };
        let listed = request(&mut h, list).unwrap().terminals;
        assert_eq!(listed.len(), 1);
        let name = listed[0].title.clone().unwrap();
        // The first visit, after a restart too, brings the tab.
        let app = h.state_mut();
        app.save_now(&egui::Context::default()).unwrap();
        let (saved, _) = crate::state::Saved::load(app.store.profile_dir());
        assert_eq!(saved.pane_names.get(&id), Some(&name));
        let project = app.store.list()?.into_iter().find(|p| p.path == other);
        app.select_project(project, None);
        app.fill_all_now();
        let panes: Vec<(Uuid, Option<String>)> = app.benches[&other]
            .terminals()
            .flat_map(Split::leaves)
            .map(|pane| (pane.id(), pane.name.clone()))
            .collect();
        assert_eq!(panes, [(id, Some(name))]);
        assert_eq!(sessions.open(id)?.info()?.state, State::Running);
        Ok(())
    }
}
