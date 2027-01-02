//! The dialog over real temporary repositories. No terminal or agent is started.
use super::force_delete::tests::{Window, git, press, press_at, record_run, says, until, window};
use super::*;
use egui::{Key, Modifiers, accesskit::Role};
use egui_kittest::kittest::{NodeT, Queryable};
use std::fs;

/// A window with the clean worktrees `topic` and each of `names`.
fn worktrees(root: &Path, names: &[&str]) -> io::Result<(Window, BTreeMap<String, PathBuf>)> {
    let (mut h, topic) = window(root)?;
    let mut paths = BTreeMap::from([("topic".to_owned(), topic.path)]);
    let app = h.state_mut();
    let project = app.project.clone().unwrap();
    for name in names {
        let made = app
            .store
            .create_worktree(&project, name, Some(&root.join(name)))?;
        paths.insert((*name).to_owned(), made.path);
    }
    app.next = Some(Navigation::Refresh);
    until(&mut h, |h| !h.state().busy());
    Ok((h, paths))
}

fn review(h: &mut Window) {
    let ctx = h.ctx.clone();
    h.state_mut().open_cleanup(&ctx);
    until(h, |h| {
        h.state()
            .cleanup
            .pick
            .as_ref()
            .is_some_and(|pick| pick.scan.is_none())
    });
}

fn row<'a>(h: &'a Window, title: &str) -> &'a Row {
    let pick = h.state().cleanup.pick.as_ref().unwrap();
    pick.rows.iter().find(|row| row.title == title).unwrap()
}

fn chosen(h: &Window) -> Vec<String> {
    let rows = h.state().cleanup.pick.iter().flat_map(|pick| &pick.rows);
    let mut names: Vec<_> = rows.filter(|r| r.chosen).map(|r| r.title.clone()).collect();
    names.sort();
    names
}

fn choose(h: &mut Window, titles: &[&str]) {
    for row in &mut h.state_mut().cleanup.pick.as_mut().unwrap().rows {
        row.chosen = titles.contains(&&*row.title);
    }
    h.run_steps(2);
}

/// From the list to a confirmation that has read everything.
fn confirm(h: &mut Window, titles: &[&str]) {
    choose(h, titles);
    press(h, &format!("Delete {}…", titles.len()));
    until(h, |h| {
        h.state()
            .cleanup
            .confirm
            .as_ref()
            .is_some_and(Confirm::ready)
    });
}

fn end(h: &mut Window) {
    until(h, |h| {
        h.state().cleanup.run.as_ref().is_some_and(Run::finished)
    });
}

fn state<'a>(h: &'a Window, title: &str) -> &'a State {
    let run = h.state().cleanup.run.as_ref().unwrap();
    &run.items.iter().find(|i| i.title == title).unwrap().state
}

fn branches(h: &Window) -> String {
    let project = h.state().project.clone().unwrap();
    let out = std::process::Command::new("git")
        .current_dir(project.path)
        .args(["branch", "--format=%(refname:short)"])
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn every_worktree_says_what_holds_it_and_select_all_takes_only_the_clean_ones() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let names = [
        "built", "dirty", "ahead", "locked", "pinned", "busy", "torn",
    ];
    let (mut h, at) = worktrees(root.path(), &names)?;
    let project = h.state().project.clone().unwrap();
    fs::write(project.path.join(".git/info/exclude"), "out\n")?;
    fs::write(at["built"].join("out"), "x")?;
    fs::write(at["dirty"].join("readme"), "changed")?;
    git(
        &at["ahead"],
        &["commit", "-q", "--allow-empty", "-m", "own"],
    )?;
    git(
        &project.path,
        &["worktree", "lock", at["locked"].to_str().unwrap()],
    )?;
    let app = h.state_mut();
    let pinned = app.workspaces.iter().find(|w| w.path == at["pinned"]);
    let pin = Patch {
        pinned: Some(true),
        ..Default::default()
    };
    app.store
        .workspace_metadata(&project, pinned.unwrap(), pin)?;
    record_run(&root.path().join("state"), &at["busy"])?;
    // Git cannot read this one: it is unknown, not clean.
    let admin = project.path.join(".git/worktrees/torn/index");
    fs::write(admin, "not an index")?;
    review(&mut h);

    // The main checkout is not in the list, and nothing is chosen for the user.
    let pick = h.state().cleanup.pick.as_ref().unwrap();
    assert_eq!(pick.rows.len(), 8);
    assert!(pick.rows.iter().all(|row| row.path != project.path));
    assert!(chosen(&h).is_empty());
    for (title, fact) in [
        ("topic", "No commits beyond main · No changes"),
        ("built", "Ignored files"),
        ("dirty", "1 uncommitted file"),
        (
            "ahead",
            "Not merged into main · 1 commit found nowhere else",
        ),
        ("locked", "Locked"),
        ("pinned", "Pinned"),
        ("busy", "An agent or terminal is running in it"),
        ("torn", "Couldn't check for changes"),
    ] {
        let facts = &row(&h, title).facts;
        assert!(facts.contains(fact), "{title}: {facts}");
    }
    assert!(!row(&h, "torn").clean());
    press(&mut h, "Select all 1 with nothing to lose");
    assert_eq!(chosen(&h), ["topic"]);
    press(&mut h, "Select all 1 with nothing to lose");
    assert!(chosen(&h).is_empty());
    let tick = |h: &Window, title: &str| {
        h.query_by_role_and_label(Role::CheckBox, title)
            .map(|node| (node.rect().center(), node.accesskit_node().is_disabled()))
    };
    assert!(tick(&h, "pinned").unwrap().1);
    let (pos, disabled) = tick(&h, "dirty").unwrap();
    assert!(!disabled);
    press_at(&mut h, pos);
    assert_eq!(chosen(&h), ["dirty"]);
    assert!(says(&h, "1 selected · 1 with changes"));
    // A filter does not drop what is chosen.
    press(&mut h, "No changes 4");
    assert!(tick(&h, "dirty").is_none() && tick(&h, "topic").is_some());
    assert_eq!(chosen(&h), ["dirty"]);
    Ok(())
}

#[test]
fn build_output_is_nothing_to_lose_and_reading_the_list_again_keeps_the_ticks() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, at) = worktrees(root.path(), &["built", "secret", "left"])?;
    let project = h.state().project.clone().unwrap();
    fs::write(project.path.join(".git/info/exclude"), ".next/\n.env\n")?;
    for name in ["built", "secret"] {
        fs::create_dir_all(at[name].join(".next/server"))?;
        fs::write(at[name].join(".next/server/app"), "x")?;
    }
    fs::write(at["secret"].join(".env"), "KEY=1")?;
    review(&mut h);
    let facts = |h: &Window, title: &str| row(h, title).facts.clone();
    assert!(facts(&h, "built").contains("No changes · Build output: .next/"));
    let secret = facts(&h, "secret");
    assert!(secret.contains("Ignored files: .env · Build output: .next/"));
    assert!(!secret.contains("No changes"));
    press(&mut h, "Select all 3 with nothing to lose");
    assert_eq!(chosen(&h), ["built", "left", "topic"]);

    // Ticked one by one, it stays so when the list is read again. One that held nothing and does
    // now is asked about again.
    choose(&mut h, &["built", "secret", "topic"]);
    fs::write(at["topic"].join("notes"), "x")?;
    press(&mut h, "Refresh");
    until(&mut h, |h| h.state().cleanup.reviewed().is_some());
    assert_eq!(chosen(&h), ["built", "secret"]);
    press(&mut h, "Refresh");
    // Even before the last reading has ended.
    press(&mut h, "Refresh");
    until(&mut h, |h| h.state().cleanup.reviewed().is_some());
    assert_eq!(chosen(&h), ["built", "secret"]);

    confirm(&mut h, &["built", "secret"]);
    for text in [
        "1 ignored file: .env",
        "Removed for good (1)",
        "Only build or terminal output (1)",
    ] {
        assert!(says(&h, text), "{text}");
    }
    let made =
        h.query_all_by_label_contains("Build output goes too, with every file in it: .next/");
    assert_eq!(made.count(), 2);
    assert!(at["built"].join(".next/server/app").is_file());
    Ok(())
}

#[test]
fn a_project_out_of_reach_is_named_and_its_ticks_come_back_with_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = worktrees(root.path(), &["one"])?;
    review(&mut h);
    choose(&mut h, &["one"]);
    let path = h.state().project.clone().unwrap().path;
    let ctx = h.ctx.clone();
    let silent = |h: &mut Window| {
        let why = io::Error::from(io::ErrorKind::TimedOut);
        let job = Job::start(&ctx, || Err(why));
        (h.state_mut().readings).start(path.clone(), job, Default::default());
        let path = path.clone();
        until(h, move |h| h.state().readings.silent(&path).is_some());
    };
    silent(&mut h);
    press(&mut h, "Refresh");
    until(&mut h, |h| h.state().cleanup.reviewed().is_some());
    assert!(chosen(&h).is_empty() && says(&h, "Could not check repo: The disk of"));
    h.state_mut().readings.retry(&path);
    until(&mut h, |h| h.state().readings.idle());
    press(&mut h, "Refresh");
    until(&mut h, |h| h.state().cleanup.reviewed().is_some());
    assert_eq!(chosen(&h), ["one"]);
    Ok(())
}

#[test]
fn a_worktree_that_changes_its_branch_during_the_checks_is_not_chosen_any_more() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, at) = worktrees(root.path(), &["one", "two"])?;
    let app = h.state();
    let only = app.workspaces.iter().filter(|w| !w.is_main);
    let only = only.map(|w| (w.path.clone(), w.branch.clone())).collect();
    let ctx = h.ctx.clone();
    h.state_mut().open_cleanup_of(&ctx, only);
    until(&mut h, |h| h.state().cleanup.reviewed().is_some());
    assert_eq!(chosen(&h), ["one", "topic", "two"]);
    // Git is asked again, as if the list had been read before the switch.
    git(&at["one"], &["checkout", "-q", "-b", "elsewhere"])?;
    let project = h.state().project.clone().unwrap();
    let paths = [at["one"].clone(), at["two"].clone()];
    let pick = h.state_mut().cleanup.pick.as_mut().unwrap();
    pick.scan = Some(scan::Reads::start(&ctx, move |out| {
        out.each(&paths, |path| {
            let evidence = ruca_workspace::lineage::cleanup::read(&project, path, None, &out.stop);
            Found::Evidence(path.clone(), evidence, None)
        });
    }));
    until(&mut h, |h| h.state().cleanup.reviewed().is_some());
    assert_eq!(row(&h, "one").branch.as_deref(), Some("elsewhere"));
    assert_eq!(chosen(&h), ["topic", "two"]);
    Ok(())
}

#[test]
fn the_confirmation_names_the_losses_and_only_a_click_on_it_deletes() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, at) = worktrees(root.path(), &["dirty", "late", "loose", "gone"])?;
    fs::write(at["dirty"].join("notes"), "x")?;
    fs::write(at["late"].join("notes"), "x")?;
    git(&at["loose"], &["checkout", "-q", "--detach"])?;
    git(
        &at["loose"],
        &["commit", "-q", "--allow-empty", "-m", "own"],
    )?;
    review(&mut h);
    fs::remove_dir_all(&at["gone"])?;
    confirm(&mut h, &["topic", "dirty", "late", "loose", "gone"]);
    for text in [
        "Delete 4 workspaces?",
        "Removed for good (3)",
        "1 untracked file: notes",
        "1 commit is on no branch",
        "Nothing local (1)",
        "The branch topic stays",
        "Can't be deleted (1)",
    ] {
        assert!(
            h.query_all_by_label_contains(text).next().is_some(),
            "{text}"
        );
    }

    // Escape goes back with the choice kept, and Enter confirms nothing.
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert!(h.state().cleanup.open && h.state().cleanup.confirm.is_none());
    assert_eq!(chosen(&h).len(), 5);
    confirm(&mut h, &["topic", "dirty", "late", "loose", "gone"]);
    h.get_by_label("Delete permanently").focus();
    h.run_steps(2);
    for modifiers in [Modifiers::NONE, Modifiers::COMMAND] {
        h.key_press_modifiers(modifiers, Key::Enter);
        h.run_steps(2);
    }
    assert!(h.state().cleanup.run.is_none() && h.state().cleanup.confirm.is_some());

    fs::write(at["late"].join("more"), "x")?;
    press(&mut h, "Delete permanently");
    end(&mut h);
    assert!(says(&h, "Deleted 3 of 5 workspaces") && says(&h, "2 kept."));
    assert!(matches!(state(&h, "late"), State::Kept(why) if why.contains("changed since")));
    assert!(matches!(state(&h, "gone"), State::Kept(_)));
    assert!(
        matches!(state(&h, "loose"), State::Deleted(Some(command)) if command.starts_with("git branch rescued"))
    );
    assert!(at["late"].join("more").is_file() && at["late"].join("notes").is_file());
    assert!(!at["dirty"].join("notes").exists() && !at["topic"].join("readme").exists());
    let kept = branches(&h);
    for name in ["topic", "dirty", "late", "loose"] {
        assert!(kept.lines().any(|line| line == name), "{kept}");
    }
    let shown = &h.state().workspaces;
    assert!(
        shown
            .iter()
            .all(|w| w.path != at["dirty"] && w.path != at["topic"])
    );
    press(&mut h, "Done");
    assert!(!h.state().cleanup.open && h.state().cleanup.run.is_none());
    Ok(())
}

#[cfg(unix)]
#[test]
fn saved_output_of_terminals_is_named_and_goes_only_with_what_was_deleted() -> io::Result<()> {
    use super::records::tests::Terminal;
    let root = tempfile::tempdir()?;
    let (mut h, at) = worktrees(root.path(), &["late"])?;
    let [own, late] = ["topic", "late"].map(|name| Terminal::start(&h, &at[name], false));
    let (own, late) = (own?, late?);
    review(&mut h);
    confirm(&mut h, &["topic", "late"]);
    let named = "The saved output of its terminals is deleted too: 1 terminal, less than 1 MB.";
    assert_eq!(h.query_all_by_label_contains(named).count(), 2);
    assert!(says(&h, "Only build or terminal output (2)") && !says(&h, "Nothing local"));
    fs::write(at["late"].join("more"), "x")?;
    press(&mut h, "Delete permanently");
    end(&mut h);
    until(&mut h, |h| h.state().record_deletions.is_empty());
    assert!(matches!(state(&h, "late"), State::Kept(_)));
    assert!(!own.kept() && late.kept());
    Ok(())
}

#[test]
fn a_run_goes_on_behind_a_closed_dialog_and_can_be_stopped_between_two() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, at) = worktrees(root.path(), &["second"])?;
    review(&mut h);
    confirm(&mut h, &["topic", "second"]);
    // Pressed by hand: a frame per event would let the first deletion end meanwhile.
    let app = h.state_mut();
    app.cleanup.run = app.cleanup.confirm.take().map(Run::new);
    app.cleanup.pick = None;
    let ctx = h.ctx.clone();
    assert!(h.state_mut().step_cleanup(&ctx));
    assert!(h.state().cleanup.deleting());
    h.state_mut().cleanup.run.as_mut().unwrap().stop();
    end(&mut h);
    let run = h.state().cleanup.run.as_ref().unwrap();
    let first = &run.items[0];
    assert!(matches!(first.state, State::Deleted(None)) && !first.path.join("readme").exists());
    assert_eq!((run.counts().deleted, run.counts().kept), (1, 1));

    for (_, path) in at.iter().filter(|(_, path)| path.join("readme").exists()) {
        let project = h.state().project.clone().unwrap();
        h.state().store.preview_removal(&project, path)?;
    }
    Ok(())
}

#[test]
fn stopping_keeps_what_has_not_begun_and_the_open_workspace_stays() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, at) = worktrees(root.path(), &["second"])?;
    review(&mut h);
    confirm(&mut h, &["topic", "second"]);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.cleanup.run = app.cleanup.confirm.take().map(Run::new);
    app.cleanup.pick = None;
    // Opened since it was confirmed.
    let open = app.cleanup.run.as_ref().unwrap().items[0].path.clone();
    app.workspace = Some(open.clone());
    app.step_cleanup(&ctx);
    app.cleanup.run.as_mut().unwrap().stop();
    let run = app.cleanup.run.as_ref().unwrap();
    assert!(matches!(&run.items[0].state, State::Kept(why) if why.contains("open now")));
    // The second had begun, and goes to its end.
    assert!(run.deleting().is_some());
    end(&mut h);
    assert!(open.join("readme").is_file());
    assert_eq!(h.state().cleanup.run.as_ref().unwrap().counts().deleted, 1);
    assert_eq!(at.values().filter(|p| p.join("readme").exists()).count(), 1);

    let mut run = Run {
        items: vec![Chosen {
            project: h.state().project.clone().unwrap(),
            path: open,
            title: "waits".into(),
            terminals: vec![],
            state: State::Waiting(plan_of(&h, &at)?.into()),
        }],
        ..Default::default()
    };
    run.stop();
    assert!(run.finished() && run.counts().kept == 1);
    Ok(())
}

/// The plan of the worktree that is left.
fn plan_of(h: &Window, at: &BTreeMap<String, PathBuf>) -> io::Result<run::Plan> {
    let app = h.state();
    let path = at.values().find(|p| p.join("readme").exists()).unwrap();
    let project = app.project.clone().unwrap();
    run::plan(&app.store, &app.sessions, &project, path, &[])
}

#[test]
fn a_closed_dialog_says_that_the_workspaces_are_gone_and_review_opens_the_list() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = worktrees(root.path(), &["second"])?;
    review(&mut h);
    confirm(&mut h, &["topic", "second"]);
    let app = h.state_mut();
    app.cleanup.run = app.cleanup.confirm.take().map(Run::new);
    app.cleanup.close();
    end(&mut h);
    let title = h.get_by_label("2 workspaces removed").rect();
    let review = h.get_by_label("Review").rect();
    // Orca's one row.
    assert!(review.y_range().contains(title.center().y) && title.right() <= review.left());
    press(&mut h, "Review");
    h.run_steps(2);
    assert!(h.state().cleanup.open && says(&h, "Done"));
    assert!(!crate::toast::showing(&h.ctx, NOTICE));
    Ok(())
}

#[test]
fn a_parent_goes_before_its_child_which_then_stands_alone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, at) = worktrees(root.path(), &["child", "grandchild"])?;
    let project = h.state().project.clone().unwrap();
    let store = h.state().store.clone();
    store.set_parent(&project, &at["child"], Some(&at["topic"]))?;
    store.set_parent(&project, &at["grandchild"], Some(&at["child"]))?;
    review(&mut h);
    confirm(&mut h, &["topic", "child", "grandchild"]);
    assert!(says(&h, "Delete 3 workspaces?"));
    press(&mut h, "Delete permanently");
    let order: Vec<_> = h
        .state()
        .cleanup
        .run
        .iter()
        .flat_map(|run| &run.items)
        .collect();
    let titles: Vec<_> = order.iter().map(|item| &*item.title).collect();
    assert_eq!(titles, ["topic", "child", "grandchild"]);
    end(&mut h);
    assert!(says(&h, "3 workspaces removed"));
    Ok(())
}

#[test]
fn a_run_in_the_worktree_keeps_it_and_a_deletion_that_stopped_is_called_partial() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (h, at) = worktrees(root.path(), &["second"])?;
    let app = h.state();
    let project = app.project.clone().unwrap();
    let delete = |path: &Path, plan: &run::Plan| {
        run::delete(
            &app.store,
            &app.sessions,
            &project,
            path,
            &[],
            &plan.approval,
            None,
        )
    };
    let look = |path: &Path| run::plan(&app.store, &app.sessions, &project, path, &[]);

    let plan = look(&at["topic"])?;
    fs::write(at["topic"].join("new"), "x")?;
    assert!(
        matches!(delete(&at["topic"], &plan), run::Outcome::Kept(why) if why.contains("changed since"))
    );
    fs::remove_file(at["topic"].join("new"))?;
    record_run(&root.path().join("state"), &at["topic"])?;
    assert!(
        matches!(delete(&at["topic"], &plan), run::Outcome::Kept(why) if why.contains("still running"))
    );
    assert!(look(&at["topic"]).is_err() && at["topic"].join("readme").is_file());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = &at["second"];
        fs::create_dir(path.join("held"))?;
        fs::write(path.join("held/file"), "x")?;
        git(path, &["add", "."])?;
        git(path, &["commit", "-qm", "held"])?;
        let plan = look(path)?;
        let mode = |mode| fs::set_permissions(path.join("held"), fs::Permissions::from_mode(mode));
        mode(0o500)?;
        // Root is not held back by the mode.
        let held = fs::write(path.join("held/more"), "x").is_err();
        let outcome = delete(path, &plan);
        mode(0o700)?;
        assert_eq!(matches!(outcome, run::Outcome::Partly(_)), held);
    }
    Ok(())
}

#[test]
fn a_long_list_draws_only_the_rows_in_sight() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _) = worktrees(root.path(), &[])?;
    review(&mut h);
    let project = h.state().project.clone().unwrap();
    let pick = h.state_mut().cleanup.pick.as_mut().unwrap();
    pick.rows = (0..300)
        .map(|n| Row {
            project: project.clone(),
            path: format!("/w/{n}").into(),
            title: format!("row {n}"),
            branch: None,
            search: format!("row {n}"),
            at: Some(n),
            terminals: vec![],
            running: Some(false),
            blocked: None,
            evidence: None,
            done: false,
            size: None,
            facts: "facts".into(),
            chosen: false,
        })
        .collect();
    h.run_steps(3);
    let drawn = h.query_all_by_label_contains("row ").count();
    assert!((5..30).contains(&drawn), "{drawn}");
    Ok(())
}

#[test]
fn an_edit_git_was_told_not_to_see_keeps_the_worktree() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (h, at) = worktrees(root.path(), &[])?;
    let app = h.state();
    let (project, path) = (app.project.clone().unwrap(), &at["topic"]);
    let plan = run::plan(&app.store, &app.sessions, &project, path, &[])?;
    assert!(plan.lost.is_empty());
    git(path, &["update-index", "--assume-unchanged", "readme"])?;
    fs::write(path.join("readme"), "only here")?;
    let outcome = run::delete(
        &app.store,
        &app.sessions,
        &project,
        path,
        &[],
        &plan.approval,
        None,
    );
    assert!(matches!(outcome, run::Outcome::Kept(why) if why.contains("changed since")));
    assert_eq!(fs::read(path.join("readme"))?, b"only here");

    // Nor one with a commit that only its own log has, until that is named.
    fs::write(path.join("readme"), "hi")?;
    git(path, &["update-index", "--no-assume-unchanged", "readme"])?;
    let plan = run::plan(&app.store, &app.sessions, &project, path, &[])?;
    git(path, &["checkout", "-q", "--detach"])?;
    git(path, &["commit", "-q", "--allow-empty", "-m", "left"])?;
    git(path, &["checkout", "-q", "topic"])?;
    let outcome = run::delete(
        &app.store,
        &app.sessions,
        &project,
        path,
        &[],
        &plan.approval,
        None,
    );
    assert!(matches!(outcome, run::Outcome::Kept(why) if why.contains("changed since")));
    let plan = run::plan(&app.store, &app.sessions, &project, path, &[])?;
    assert!(plan.lost[0].starts_with("1 commit is only in its own log"));
    Ok(())
}

#[test]
fn only_the_worktree_that_is_going_does_not_open_and_an_exit_waits_for_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, at) = worktrees(root.path(), &["second"])?;
    let (end, ended) = std::sync::mpsc::channel();
    let (project, path) = (h.state().project.clone().unwrap(), at["topic"].clone());
    let over = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let told = over.clone();
    let job = Job::start(&h.ctx, move || {
        ended.recv().map_err(io::Error::other)?;
        std::thread::sleep(std::time::Duration::from_millis(50));
        told.store(true, std::sync::atomic::Ordering::Relaxed);
        Ok((run::Outcome::Deleted(None), None))
    });
    let app = h.state_mut();
    app.cleanup.run = Some(Run {
        items: vec![Chosen {
            project: project.clone(),
            path: path.clone(),
            title: "topic".into(),
            terminals: vec![],
            state: State::Deleting(job, None),
        }],
        ..Default::default()
    });
    app.select_project(Some(project.clone()), Some(at["second"].clone()));
    assert_eq!(app.workspace.as_ref(), Some(&at["second"]));
    app.select_project(Some(project), Some(path.clone()));
    assert!(app.error.take().unwrap().contains("being deleted"));
    app.select_workspace(path);
    assert!(app.error.take().unwrap().contains("being deleted"));
    // What was open stays open.
    assert_eq!(app.workspace.as_ref(), Some(&at["second"]));
    assert!(app.explorer.is_some());

    end.send(()).unwrap();
    app.cleanup.finish();
    assert!(over.load(std::sync::atomic::Ordering::Relaxed));
    Ok(())
}

#[test]
fn sizes_come_after_the_checks_and_sort_the_list() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, at) = worktrees(root.path(), &["large", "gone"])?;
    // Incompressible enough for a file system that packs what it stores.
    let noise: Vec<u8> = (0..3u32 << 20)
        .map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    fs::write(at["large"].join("blob"), noise)?;
    let ctx = h.ctx.clone();
    h.state_mut().open_cleanup(&ctx);
    let read = |h: &Window| {
        h.state()
            .cleanup
            .pick
            .as_ref()
            .is_some_and(|p| p.scan.is_none())
    };
    until(&mut h, read);
    let size = |h: &Window, title: &str| row(h, title).size.clone().unwrap().unwrap().bytes;
    assert!(size(&h, "large") >= 3 << 20 && size(&h, "topic") < 1 << 20);
    let shown = |h: &Window, text: &str| h.query_all_by_label_contains(text).count();
    assert_eq!((shown(&h, "4 MB ·"), shown(&h, "1 MB ·")), (1, 2));

    let top = |h: &Window, title: &str| {
        let node = h.get_by_role_and_label(Role::CheckBox, title);
        node.rect().top()
    };
    let pick = h.state_mut().cleanup.pick.as_mut().unwrap();
    pick.order = Order::Largest;
    let unread = pick.rows.iter_mut().find(|row| row.title == "gone");
    unread.unwrap().size = Some(Err("no".into()));
    h.run_steps(2);
    assert!(top(&h, "large") < top(&h, "topic") && top(&h, "topic") < top(&h, "gone"));
    choose(&mut h, &["large", "topic"]);
    assert!(says(
        &h,
        "2 selected · 1 with changes · up to 4 MB reclaimable"
    ));
    choose(&mut h, &["large", "gone"]);
    assert!(says(&h, "4 MB reclaimable, not all could be measured"));

    // A workspace of unknown age is not the newest.
    let pick = h.state_mut().cleanup.pick.as_mut().unwrap();
    pick.order = Order::Newest;
    let unknown = pick.rows.iter_mut().find(|row| row.title == "gone");
    unknown.unwrap().at = None;
    pick.rows.sort_by_key(|row| row.at.unwrap_or(u64::MAX));
    h.run_steps(2);
    assert!(top(&h, "gone") > top(&h, "large").max(top(&h, "topic")));

    // The rows are there before their sizes.
    let pick = h.state_mut().cleanup.pick.as_mut().unwrap();
    for row in pick.rows.iter_mut().filter(|row| row.title != "large") {
        row.size = None;
    }
    choose(&mut h, &["large", "topic"]);
    assert_eq!(shown(&h, "Size pending ·"), 2);
    assert!(says(&h, "4 MB reclaimable so far"));
    Ok(())
}

#[test]
fn a_running_session_that_cannot_be_read_is_named_with_what_to_do() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, at) = worktrees(root.path(), &[])?;
    let id = record_run(&root.path().join("state"), &at["topic"])?;
    let folder = root.path().join(format!("state/sessions/{id}"));
    fs::write(
        folder.join("session.sqlite3"),
        "not a database, and long enough to say so",
    )?;
    let owner = fs::File::open(folder.join("owner.lock"))?;
    owner.lock()?;
    review(&mut h);
    h.run_steps(2);
    assert!(says(
        &h,
        &format!("No workspace can be deleted now: session {id}")
    ));
    assert!(says(&h, "Quit the program in it or restart the computer"));
    assert!(!row(&h, "topic").swept());
    // Not only closed: a program that another test starts may hold a copy of it for a moment.
    owner.unlock()?;
    review(&mut h);
    h.run_steps(2);
    assert!(!says(&h, "No workspace can be deleted now"));
    assert!(row(&h, "topic").swept());
    Ok(())
}

#[cfg(unix)]
#[test]
fn the_review_runs_a_ticked_script_and_takes_only_the_ticked_branch() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, at) = worktrees(root.path(), &["second", "third"])?;
    let ran = root.path().join("ran");
    let script = "echo $ORCA_WORKSPACE_NAME >> ../ran; test $ORCA_WORKSPACE_NAME != third";
    fs::write(
        root.path().join("repo/orca.yaml"),
        format!("scripts:\n  archive: '{script}'\n"),
    )?;
    let names = ["topic", "second", "third"];
    review(&mut h);
    confirm(&mut h, &names);
    assert!(says(&h, "Archive script of repo") && says(&h, script));
    press(&mut h, "Run archive script first");
    press(&mut h, "Also delete the branch topic");
    h.run_steps(1);
    assert!(says(&h, "Delete 3 workspaces and 1 branch?"));
    // Nothing of that is kept for the next time.
    press(&mut h, "Back");
    confirm(&mut h, &names);
    assert!(says(&h, "Delete 3 workspaces?"));
    press(&mut h, "Run archive script first");
    press(&mut h, "Also delete the branch topic");
    press(&mut h, "Delete permanently");
    end(&mut h);
    let mut names: Vec<_> = fs::read_to_string(&ran)?
        .lines()
        .map(str::to_owned)
        .collect();
    names.sort();
    assert_eq!(names, ["second", "third", "topic"]);
    assert!(!at["topic"].exists() && !at["second"].exists());
    assert!(
        matches!(state(&h, "third"), State::Kept(why) if why.contains("failed with exit code 1"))
    );
    assert!(at["third"].join("readme").is_file());
    let kept = branches(&h);
    assert_eq!(
        kept.lines().collect::<Vec<_>>(),
        ["main", "second", "third"]
    );
    assert!(says(&h, "The branch topic is deleted too."));

    press(&mut h, "Delete branch second…");
    until(&mut h, |h| says(h, "Delete the branch second?"));
    // Escape is for the question only.
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert!(h.state().cleanup.run.is_some() && h.state().kept_branch.is_none());
    press(&mut h, "Delete branch second…");
    until(&mut h, |h| says(h, "Delete the branch second?"));
    press(&mut h, "Delete branch");
    until(&mut h, |h| says(h, "The branch second is deleted too."));
    assert_eq!(branches(&h).lines().count(), 2);
    Ok(())
}

#[test]
fn an_unmerged_branch_is_ticked_one_by_one_and_the_confirmation_waits_for_no_answer()
-> io::Result<()> {
    use ruca_workspace::lineage::branch::Pull;
    let root = tempfile::tempdir()?;
    let (mut h, at) = worktrees(root.path(), &["second", "third"])?;
    for (name, path) in &at {
        // Two that say the same would be one commit, which none of them has alone.
        let own = format!("own work of {name}");
        git(path, &["commit", "-q", "--allow-empty", "-m", &own])?;
    }
    review(&mut h);
    confirm(&mut h, &["topic", "second", "third"]);
    // Nothing is chosen for the user.
    assert!(says(&h, "Delete 3 workspaces?"));
    let lost = "1 commit is nowhere else and would be lost:";
    assert_eq!(h.query_all_by_label(lost).count(), 3);
    assert!(says(&h, " own work of third"));
    let ctx = h.ctx.clone();
    let (answer, waits) = std::sync::mpsc::channel::<()>();
    let confirm = h.state_mut().cleanup.confirm.as_mut().unwrap();
    confirm.reads = Some(scan::Reads::start(&ctx, move |_| {
        let _ = waits.recv();
    }));
    let at_second = confirm.items.iter().position(|i| i.title == "second");
    let into = "main".into();
    confirm.answer(at_second.unwrap(), Pull::Merged { number: 7, into });
    h.run_steps(2);
    assert!(says(
        &h,
        "Pull request #7 was merged into main with exactly"
    ));
    press(&mut h, "Also delete the branch second");
    press(&mut h, "Delete the branch third anyway");
    h.run_steps(1);
    assert!(says(&h, "Delete 3 workspaces and 2 branches?"));
    press(&mut h, "Delete permanently");
    end(&mut h);
    drop(answer);
    assert!(at.values().all(|path| !path.exists()));
    assert_eq!(branches(&h).lines().collect::<Vec<_>>(), ["main", "topic"]);
    assert!(says(&h, "The branch third is deleted too."));
    assert!(says(&h, "git branch second ") && says(&h, "git branch third "));
    Ok(())
}

#[test]
fn a_merged_pull_request_is_said_here_as_on_the_card_and_nothing_is_chosen_for_it() -> io::Result<()>
{
    use ruca_workspace::github::{
        PullRequest,
        pull_details::lifecycle::Standing,
        sidebar::{Finished, Linked, Reviews},
    };
    let root = tempfile::tempdir()?;
    let (mut h, at) = worktrees(root.path(), &["shut"])?;
    // A project without a worktree that could go is not asked about.
    let lone = root.path().join("lone");
    fs::create_dir(&lone)?;
    git(&lone, &["init", "-q", "-b", "main"])?;
    git(&lone, &["commit", "-q", "--allow-empty", "-m", "initial"])?;
    let app = h.state_mut();
    let lone = app.store.add(&lone)?;
    app.projects = app.store.list()?;
    app.listings_stale = true;
    for name in ["topic", "shut"] {
        git(&at[name], &["commit", "-q", "--allow-empty", "-m", name])?;
    }
    let project = h.state().project.clone().unwrap();
    review(&mut h);
    // The list also reads what is closed, whatever the sidebar is grouped by. A reading of the
    // worktrees from before the commits must not end later.
    until(&mut h, |h| {
        let app = h.state();
        !app.listings_stale
            && app.readings.idle()
            && app.listings.get(&project.path).is_some_and(|row| {
                row.with_history && row.pulls_job.is_none() && row.pulls_at.is_some()
            })
    });
    until(&mut h, |h| {
        let listing = h.state().listings.get(&lone.path);
        listing.is_some_and(|row| row.pulls_job.is_none() && row.pulls_at.is_some())
    });
    assert!(!h.state().listings[&lone.path].with_history);
    assert!(row(&h, "topic").facts.contains("Not merged into main"));
    let head = |h: &Window, title: &str| row(h, title).read().unwrap().head.clone();
    let ended = |number, name: &str, commit, merged| Finished {
        pull: PullRequest {
            number,
            title: name.into(),
            head_ref_name: name.into(),
            base_ref_name: "main".into(),
            is_draft: false,
        },
        commit,
        merged,
    };
    let finished = vec![
        ended(1, "topic", head(&h, "topic"), true),
        ended(2, "shut", head(&h, "shut"), false),
    ];
    let known = |h: &mut Window, finished| {
        let row = h.state_mut().listings.get_mut(&project.path).unwrap();
        row.pulls = Reviews {
            finished,
            ..Default::default()
        }
        .into();
        h.run_steps(2);
    };
    known(&mut h, finished);
    let facts = |h: &Window, title: &str| row(h, title).facts.clone();
    let topic = facts(&h, "topic");
    assert!(
        topic.contains("Pull request merged · 1 commit found nowhere else"),
        "{topic}"
    );
    assert!(facts(&h, "shut").contains("Not merged into main"));
    assert!(says(&h, "Merged 1"));
    assert!(chosen(&h).is_empty() && !row(&h, "topic").swept());
    // Not one of an earlier commit, nor what is not known any more.
    for finished in [vec![ended(1, "topic", "0".repeat(40), true)], vec![]] {
        known(&mut h, finished);
        assert!(facts(&h, "topic").contains("Not merged into main"));
    }
    // One that the user linked holds for its last commit only, whatever its branch was called.
    let commit = head(&h, "topic");
    let link = ruca_workspace::workspace_meta::PullLink {
        repo: "acme/app".into(),
        number: 7,
        ..Default::default()
    };
    let notes = &mut h.state_mut().metadata;
    notes.entry(at["topic"].clone()).or_default().pull = Some(link);
    for (commit, fact) in [
        ("0".repeat(40), "Not merged into main"),
        (commit, "Pull request merged"),
    ] {
        let linked = Linked {
            pull: ended(7, "elsewhere", String::new(), true).pull,
            commit: Some(commit),
            standing: Standing::Merged,
        };
        let row = h.state_mut().listings.get_mut(&project.path).unwrap();
        row.pulls = Reviews {
            linked: vec![linked],
            ..Default::default()
        }
        .into();
        h.run_steps(2);
        assert!(facts(&h, "topic").contains(fact));
    }
    Ok(())
}

#[test]
fn a_worktree_with_a_submodule_goes_once_what_is_lost_with_it_was_named() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (h, at) = worktrees(root.path(), &[])?;
    let app = h.state();
    let (project, path) = (app.project.clone().unwrap(), &at["topic"]);
    let lib = force_delete::tests::submodule(root.path(), path)?;
    let plan = || run::plan(&app.store, &app.sessions, &project, path, &[]);
    let delete = |approval: &[u8; 32]| {
        let (store, sessions) = (&app.store, &app.sessions);
        run::delete(store, sessions, &project, path, &[], approval, None)
    };
    let shown = plan()?;
    assert!(shown.lost.is_empty());
    let named = "1 submodule goes with it, Git data included: lib.";
    assert!(shown.stays.iter().any(|line| line == named));
    fs::write(lib.join("note"), "mine")?;
    let kept = delete(&shown.approval);
    assert!(matches!(kept, run::Outcome::Kept(why) if why.contains("changed since")));
    let shown = plan()?;
    assert_eq!(shown.lost, ["Submodule lib: 1 untracked file: note"]);
    assert_eq!(delete(&shown.approval), run::Outcome::Deleted(None));
    assert!(!path.exists());
    Ok(())
}

#[test]
fn old_chat_inventory_refreshes_apart_from_the_checked_worktrees() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, paths) = worktrees(root.path(), &[])?;
    review(&mut h);
    choose(&mut h, &["topic"]);
    press(&mut h, "Check saved personal chats…");
    until(&mut h, |h| {
        says(h, "No saved personal chats in this profile.")
    });
    assert!(h.query_by_label("Delete 1…").is_none());
    let chats = h.state().sessions.chats()?;
    let id = chats.create(&paths["topic"], ruca_sessions::chat::Provider::Codex)?;
    press(&mut h, "Refresh");
    until(&mut h, |h| {
        says(h, "0 unregistered, 1 protected, 0 unknown")
    });
    assert!(!says(&h, &id.to_string()));
    h.key_press(Key::Escape);
    until(&mut h, |h| h.state().cleanup.inventory.is_none());
    assert_eq!(chosen(&h), ["topic"]);
    assert!(h.state().cleanup.confirm.is_none());
    assert!(paths["topic"].is_dir());
    assert_eq!(chats.info(id)?.id, id);
    Ok(())
}

#[cfg(unix)]
#[test]
fn earlier_output_names_the_workspace_and_requires_a_separate_confirmation() -> io::Result<()> {
    use crate::sidebar::records::tests::Terminal;
    let root = tempfile::tempdir()?;
    let (mut h, paths) = worktrees(root.path(), &[])?;
    let topic = &paths["topic"];
    let ended = Terminal::start(&h, topic, false)?;
    let away = topic.with_file_name("moved");
    fs::rename(topic, &away)?;
    review(&mut h);
    let review = format!("Review output for {}", topic.display());
    press(&mut h, "Review saved output from missing workspaces…");
    until(&mut h, |h| h.query_by_label(&review).is_some());
    press(&mut h, &review);
    until(&mut h, |h| {
        h.query_by_label("Delete saved terminal output?").is_some()
    });
    assert!(says(&h, &topic.display().to_string()));
    let delete = "Delete saved output";
    assert!(h.get_by_label(delete).accesskit_node().is_disabled());
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(ended.kept());
    press(&mut h, &review);
    until(&mut h, |h| {
        h.query_by_label("Delete saved terminal output?").is_some()
    });
    press(&mut h, "I checked that this workspace was deleted");
    h.run_steps(3);
    press(&mut h, delete);
    until(&mut h, |h| says(h, "Deleted saved output for"));
    assert!(!ended.kept());
    assert!(away.is_dir());
    Ok(())
}
