//! The dialog over real temporary repositories, with scripts of a few words.
use super::super::force_delete::tests::{Window, git, press, says, until, window};
use super::*;
use egui_kittest::kittest::Queryable;
use std::fs;

const RUN: &str = "Run archive script first";

fn archive_script(root: &Path, script: &str) -> io::Result<()> {
    let text = format!("scripts:\n  archive: '{script}'\n");
    fs::write(root.join("repo/orca.yaml"), text)
}

fn added(h: &mut Window, root: &Path, name: &str) -> io::Result<PathBuf> {
    let app = h.state_mut();
    let project = app.project.clone().unwrap();
    let at = root.join(name);
    let made = app.store.create_worktree(&project, name, Some(&at))?;
    app.next = Some(Navigation::Refresh);
    until(h, |h| !h.state().busy());
    Ok(made.path)
}

fn along(h: &Window) -> Option<&Along> {
    match &h.state().prompt {
        Some(Prompt::Delete(_, _, along)) => Some(along),
        _ => None,
    }
}

/// Whether the script is ticked in the open dialog, and the branch.
fn ticked(h: &Window) -> (bool, bool) {
    let along = along(h).unwrap();
    let script = along.script.as_ref();
    (script.is_some_and(|s| s.run), along.also)
}

fn ask(h: &mut Window, path: &Path) {
    let ctx = h.ctx.clone();
    h.state_mut().look_before_deleting(&ctx, path.to_owned());
    until(h, |h| along(h).is_some());
}

/// The lines above a box say so in the next frame.
fn tick(h: &mut Window, label: &str) {
    press(h, label);
    h.run_steps(1);
}

fn delete(h: &mut Window, button: &str) {
    press(h, button);
    until(h, |h| h.state().deletion.is_none());
}

fn has_branch(root: &Path, name: &str) -> bool {
    let out = std::process::Command::new("git")
        .current_dir(root.join("repo"))
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("refs/heads/{name}"))
        .output();
    out.unwrap().status.success()
}

#[test]
fn the_script_runs_only_when_it_was_ticked_and_is_trusted_only_as_it_was_read() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (root, ran) = (root.path(), root.path().join("ran"));
    let (mut h, topic) = window(root)?;
    archive_script(
        root,
        "echo $ORCA_WORKSPACE_NAME $CONDUCTOR_WORKSPACE_NAME >> $ORCA_ROOT_PATH/../ran; ls >> ../ran",
    )?;
    ask(&mut h, &topic.path);
    assert!(says(&h, "echo $ORCA_WORKSPACE_NAME"));
    assert_eq!(ticked(&h), (false, false));
    delete(&mut h, "Delete");
    assert!(!topic.path.exists() && !ran.exists());

    let second = added(&mut h, root, "second")?;
    ask(&mut h, &second);
    tick(&mut h, RUN);
    assert!(h.state().settings.archive_scripts.is_empty());
    tick(&mut h, "Always trust");
    delete(&mut h, "Delete");
    assert!(!second.exists());
    // It ran there, while the files were still there.
    assert_eq!(fs::read_to_string(&ran)?, "second second\nreadme\n");

    let third = added(&mut h, root, "third")?;
    ask(&mut h, &third);
    assert_eq!(ticked(&h), (true, false));
    press(&mut h, "Cancel");
    archive_script(root, "echo other >> ../ran")?;
    ask(&mut h, &third);
    assert_eq!(ticked(&h), (false, false));
    delete(&mut h, "Delete");
    assert!(!third.exists() && !fs::read_to_string(&ran)?.contains("other"));
    // Not run this time, so it is asked about again.
    assert!(h.state().settings.archive_scripts.is_empty());
    Ok(())
}

#[test]
fn a_script_shows_the_characters_that_would_hide_what_it_does() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    archive_script(root.path(), "echo \u{202e}bye")?;
    ask(&mut h, &topic.path);
    assert!(says(&h, "echo ⟨U+202E⟩bye"));
    Ok(())
}

#[test]
fn a_failed_script_keeps_the_workspace_and_shows_its_output_and_a_way_without_it() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    archive_script(root.path(), "echo out$((6 * 7)); exit 3")?;
    ask(&mut h, &topic.path);
    tick(&mut h, RUN);
    tick(&mut h, "Always trust");
    tick(&mut h, "Also delete the branch topic");
    assert_eq!(ticked(&h), (true, true));
    delete(&mut h, "Delete");
    until(&mut h, |h| along(h).is_some());
    assert!(topic.path.join("readme").is_file() && has_branch(root.path(), "topic"));
    assert!(says(&h, "failed with exit code 3 in ") && says(&h, "out42"));
    let notice = &h.state().card_notices[&topic.path];
    assert!(notice.contains("The workspace stays"), "{notice}");
    // Everything is asked again, also of a script that is trusted.
    assert_eq!(ticked(&h), (false, false));
    delete(&mut h, "Delete");
    assert!(!topic.path.exists() && has_branch(root.path(), "topic"));
    assert_eq!(h.state().card_notices.get(&topic.path), None);
    Ok(())
}

#[test]
fn what_the_script_adds_keeps_the_workspace_and_what_it_takes_away_does_not() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let path = &topic.path;
    let commit =
        "git -c user.name=Demo -c user.email=demo@example.invalid commit -q --allow-empty -m late";
    for script in ["echo x > left", commit] {
        archive_script(root.path(), script)?;
        h.state_mut().card_notices.clear();
        ask(&mut h, path);
        tick(&mut h, RUN);
        delete(&mut h, "Delete");
        let notice = &h.state().card_notices[path];
        assert!(notice.contains("while the archive script ran"), "{notice}");
        assert!(path.join("readme").is_file());
        until(&mut h, |h| along(h).is_some());
        assert!(says(&h, "while the archive script ran"));
        h.key_press(Key::Escape);
        h.run_steps(2);
        let _ = fs::remove_file(path.join("left"));
    }

    // The same for a deletion that takes work along.
    fs::write(path.join("notes"), "mine")?;
    fs::create_dir(path.join("built"))?;
    fs::write(path.join("built/one"), "1")?;
    for (script, goes) in [("echo x > built/two", false), ("rm -r built", true)] {
        archive_script(root.path(), script)?;
        ask(&mut h, path);
        until(&mut h, |h| h.query_by_label(RUN).is_some());
        tick(&mut h, RUN);
        press(&mut h, "Force delete");
        if goes {
            until(&mut h, |h| h.state().prompt.is_none());
            assert!(!path.exists());
        } else {
            until(&mut h, |h| says(h, "Nothing was deleted: something in"));
            assert_eq!(fs::read(path.join("notes"))?, b"mine");
            until(&mut h, |h| h.query_by_label(RUN).is_some());
            press(&mut h, "Close");
        }
    }
    assert!(has_branch(root.path(), "topic"));
    Ok(())
}

#[test]
fn a_forced_deletion_asks_again_after_a_failed_script() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    fs::write(topic.path.join("notes"), "mine")?;
    archive_script(root.path(), "echo out$((6 * 7)); exit 3")?;
    ask(&mut h, &topic.path);
    until(&mut h, |h| h.query_by_label(RUN).is_some());
    tick(&mut h, RUN);
    press(&mut h, "Force delete");
    until(&mut h, |h| says(h, "failed with exit code 3 in "));
    assert!(says(&h, "out42") && topic.path.join("notes").is_file());
    until(&mut h, |h| h.query_by_label(RUN).is_some());
    assert_eq!(ticked(&h), (false, false));
    tick(&mut h, "Also delete the branch topic");
    assert!(!says(&h, "The branch topic stays"));
    press(&mut h, "Force delete");
    until(&mut h, |h| h.state().prompt.is_none());
    assert!(!topic.path.exists() && !has_branch(root.path(), "topic"));
    Ok(())
}

#[test]
fn a_merged_branch_goes_only_when_ticked_and_is_offered_once_more_when_not() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let (second, own) = (
        added(&mut h, root.path(), "second")?,
        added(&mut h, root.path(), "own")?,
    );
    ask(&mut h, &topic.path);
    assert!(says(&h, "main has all its commits."));
    tick(&mut h, "Also delete the branch topic");
    assert!(says(&h, "Its commits stay in the repository."));
    delete(&mut h, "Delete");
    assert!(!topic.path.exists() && !has_branch(root.path(), "topic"));
    assert!(!toast::showing(&h.ctx, KEPT) && says(&h, "Branch topic deleted"));
    // It would move the next one when it leaves, just as that is clicked.
    until(&mut h, |h| !says(h, "Branch topic deleted"));

    // The tick is not remembered.
    ask(&mut h, &second);
    assert_eq!(ticked(&h), (false, false));
    delete(&mut h, "Delete");
    assert!(!second.exists() && has_branch(root.path(), "second"));
    assert!(says(
        &h,
        "The branch second stays. main has all its commits."
    ));
    // A click on the notice only asks, and Enter confirms nothing.
    press(&mut h, "Delete branch…");
    until(&mut h, |h| says(h, "Delete the branch second?"));
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert!(h.state().kept_branch.is_none() && has_branch(root.path(), "second"));
    let kept = h.state().store.clone().merged_branch(
        &h.state().project.clone().unwrap(),
        "second",
        topic.head.as_deref().unwrap(),
        None,
    )?;
    let ctx = h.ctx.clone();
    let project = h.state().project.clone().unwrap();
    h.state_mut()
        .tell_branch(&ctx, &project, Branch::Kept(Offer::Merged(kept.unwrap())));
    h.run_steps(2);
    press(&mut h, "Delete branch…");
    until(&mut h, |h| says(h, "Delete the branch second?"));
    press(&mut h, "Delete branch");
    until(&mut h, |h| h.state().kept_branch.is_none());
    assert!(!has_branch(root.path(), "second") && has_branch(root.path(), "main"));

    git(&own, &["commit", "-q", "--allow-empty", "-m", "own"])?;
    git(&own, &["reset", "-q", "--hard", "main"])?;
    ask(&mut h, &own);
    // It would go with the branch, so the box names it.
    assert!(says(
        &h,
        "1 commit that was amended, rebased or reset away is only"
    ));
    press(&mut h, "Cancel");
    git(&own, &["commit", "-q", "--allow-empty", "-m", "own"])?;
    ask(&mut h, &own);
    assert!(!says(&h, "Also delete"));
    delete(&mut h, "Delete");
    assert!(!own.exists() && has_branch(root.path(), "own"));
    assert!(h.state().kept_branch.is_none() && !toast::showing(&h.ctx, KEPT));
    Ok(())
}

/// Lets GitHub say this once something arrives in the channel, or it is closed.
fn github(h: &mut Window, pull: Pull) -> std::sync::mpsc::Sender<()> {
    let (answer, waits) = std::sync::mpsc::channel();
    let ctx = h.ctx.clone();
    let Some(Prompt::Delete(_, _, along)) = &mut h.state_mut().prompt else {
        panic!("no dialog is open");
    };
    along.asking = Some(Job::start(&ctx, move || {
        let _ = waits.recv();
        Ok(pull)
    }));
    let Some(Offer::Unmerged(branch)) = &mut along.branch else {
        panic!("it is merged");
    };
    branch.pull = Pull::Asked;
    h.run_steps(1);
    answer
}

#[test]
fn an_unmerged_branch_goes_on_the_user_s_word_or_when_github_merged_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let (mut h, topic) = window(root)?;
    let own = |path: &Path| git(path, &["commit", "-q", "--allow-empty", "-m", "own work"]);
    let merged = || Pull::Merged {
        number: 7,
        into: "main".into(),
    };
    own(&topic.path)?;
    let anyway = |name: &str| format!("Delete the branch {name} anyway");

    ask(&mut h, &topic.path);
    // The project is on this computer only.
    assert!(!says(&h, "GitHub"));
    assert!(says(
        &h,
        "It stays unless you tick this: main does not have 1 commit of it."
    ));
    assert!(says(&h, "1 commit is nowhere else and would be lost:") && says(&h, " own work"));
    assert_eq!(ticked(&h), (false, false));
    let answer = github(&mut h, merged());
    assert!(says(&h, "Asking GitHub about its pull request…"));
    let place = h.get_by_label(&anyway("topic")).rect().left_top();
    h.get_by_label(&anyway("topic")).focus();
    h.run_steps(1);
    drop(answer);
    until(&mut h, |h| {
        says(h, "Pull request #7 was merged into main with exactly")
    });
    let label = "Also delete the branch topic";
    let now = h.get_by_label(label);
    assert!(now.is_focused() && now.rect().left() == place.x);
    assert!(!says(&h, "would be lost") && !says(&h, "It stays"));
    assert_eq!(ticked(&h), (false, false));
    delete(&mut h, "Delete");
    assert!(!topic.path.exists() && has_branch(root, "topic"));
    assert!(says(
        &h,
        "The branch topic stays. Pull request #7 was merged"
    ));
    press(&mut h, "Delete branch…");
    until(&mut h, |h| says(h, "Delete the branch topic?"));
    press(&mut h, "Delete branch");
    until(&mut h, |h| h.state().kept_branch.is_none());
    assert!(!has_branch(root, "topic"));

    let second = added(&mut h, root, "second")?;
    own(&second)?;
    ask(&mut h, &second);
    let answer = github(&mut h, merged());
    // The dialog does not wait for GitHub, and what it does not know stays.
    delete(&mut h, "Delete");
    drop(answer);
    assert!(!second.exists() && has_branch(root, "second"));
    assert!(h.state().kept_branch.is_none() && !toast::showing(&h.ctx, KEPT));

    let third = added(&mut h, root, "third")?;
    own(&third)?;
    let project = h.state().project.clone().unwrap();
    let plan = h.state().store.preview_removal(&project, &third)?;
    ask(&mut h, &third);
    drop(github(&mut h, Pull::None));
    until(&mut h, |h| {
        says(
            h,
            "found no merged pull request in the project's GitHub repository",
        )
    });
    assert!(says(&h, "Its branch and commits stay in the repository."));
    tick(&mut h, &anyway("third"));
    assert!(!says(&h, "commits stay in the repository"));
    delete(&mut h, "Delete");
    assert!(!third.exists() && !has_branch(root, "third"));
    let back = format!("git branch third {}", plan.workspace.head.unwrap());
    assert!(says(&h, "Branch third deleted. To get it back,") && says(&h, &back));
    Ok(())
}

#[test]
fn an_answer_of_github_leaves_the_keyboard_on_the_button_below() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let child = added(&mut h, root.path(), "child")?;
    let project = h.state().project.clone().unwrap();
    let store = h.state().store.clone();
    store.set_parent(&project, &child, Some(&topic.path))?;
    git(
        &topic.path,
        &["commit", "-q", "--allow-empty", "-m", "own work"],
    )?;
    ask(&mut h, &topic.path);
    let answer = github(
        &mut h,
        Pull::Merged {
            number: 7,
            into: "main".into(),
        },
    );
    h.get_by_label("Delete all").focus();
    h.run_steps(1);
    drop(answer);
    until(&mut h, |h| says(h, "Pull request #7 was merged"));
    h.run_steps(1);
    assert!(h.get_by_label("Delete all").is_focused());
    Ok(())
}

#[test]
fn a_branch_that_gets_a_commit_while_the_dialog_is_open_stays_with_its_workspace() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let commit = ["commit", "-q", "--allow-empty", "-m", "late"];
    git(&topic.path, &commit)?;
    ask(&mut h, &topic.path);
    tick(&mut h, "Delete the branch topic anyway");
    git(&topic.path, &commit)?;
    delete(&mut h, "Delete");
    until(&mut h, |h| along(h).is_some());
    assert!(topic.path.exists() && has_branch(root.path(), "topic"));
    // It is asked about again, with both.
    assert!(says(&h, "2 commits are nowhere else and would be lost:"));
    assert_eq!(ticked(&h), (false, false));
    Ok(())
}

#[test]
fn the_command_that_brings_a_branch_back_is_safe_in_a_shell() {
    let offer = |name: &str| {
        Offer::Unmerged(ruca_workspace::lineage::branch::UnmergedBranch {
            name: name.into(),
            head: "abc".into(),
            base: "main".into(),
            beyond: 1,
            pull: Pull::None,
            lost: 1,
            newest: vec![],
            logged: 0,
            first: None,
        })
    };
    assert_eq!(offer("fix/a-1.2_b").back(), "git branch fix/a-1.2_b abc");
    assert_eq!(offer("a;b'$(c)").back(), "git branch 'a;b'\"'\"'$(c)' abc");
}

#[test]
fn a_script_that_hangs_ends_with_its_button_or_the_window_and_the_workspace_stays() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    archive_script(root.path(), "sleep 300")?;
    ask(&mut h, &topic.path);
    tick(&mut h, RUN);
    press(&mut h, "Delete");
    until(&mut h, |h| h.query_by_label("Stop script").is_some());
    press(&mut h, "Stop script");
    until(&mut h, |h| says(h, "The archive script was stopped in "));

    tick(&mut h, RUN);
    press(&mut h, "Delete");
    until(&mut h, |h| h.query_by_label("Stop script").is_some());
    let ctx = egui::Context::default();
    let app = h.state_mut();
    app.next = Some(Navigation::Close);
    app.finish_navigation(&ctx);
    // The window waits for that, not for the script.
    assert!(matches!(app.next, Some(Navigation::Close)) && app.deletion.is_some());
    let begun = std::time::Instant::now();
    app.finish_deletion();
    assert!(begun.elapsed() < Duration::from_secs(60));
    assert!(topic.path.join("readme").is_file());
    Ok(())
}

#[test]
fn a_script_that_fails_for_the_parent_leaves_its_children_as_they_are() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    let child = added(&mut h, root.path(), "child")?;
    let project = h.state().project.clone().unwrap();
    let store = h.state().store.clone();
    store.set_parent(&project, &child, Some(&topic.path))?;
    let name = "echo $ORCA_WORKSPACE_NAME >> ../ran";
    archive_script(
        root.path(),
        &format!("{name}; test $ORCA_WORKSPACE_NAME = child"),
    )?;
    for choice in ["Delete all", "Detach and keep child workspaces"] {
        ask(&mut h, &topic.path);
        tick(&mut h, RUN);
        delete(&mut h, choice);
        until(&mut h, |h| along(h).is_some());
        assert!(topic.path.join("readme").is_file() && child.join("readme").is_file());
        assert!(store.lineage(&project)?.contains_key(&child));
        press(&mut h, "Close");
    }
    fs::remove_file(root.path().join("ran"))?;
    archive_script(root.path(), name)?;
    ask(&mut h, &topic.path);
    tick(&mut h, RUN);
    tick(&mut h, "Also delete the branch topic");
    assert!(says(&h, "Their branches and commits stay"));
    delete(&mut h, "Delete all");
    assert!(!topic.path.exists() && !child.exists());
    assert_eq!(
        fs::read_to_string(root.path().join("ran"))?,
        "topic\nchild\n"
    );
    // Only the branch that was named.
    assert!(!has_branch(root.path(), "topic") && has_branch(root.path(), "child"));
    Ok(())
}

#[test]
fn a_config_that_cannot_be_read_is_said_and_does_not_hold_the_deletion() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, topic) = window(root.path())?;
    fs::write(root.path().join("repo/orca.yaml"), "scripts: [")?;
    ask(&mut h, &topic.path);
    assert!(says(&h, "could not be read and does not run"));
    delete(&mut h, "Delete");
    assert!(!topic.path.exists());
    Ok(())
}

#[test]
fn delete_all_stops_when_a_workspace_comes_up_below_while_it_runs() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path();
    let (mut h, topic) = window(root)?;
    let project = h.state().project.clone().unwrap();
    let store = h.state().store.clone();
    let (one, two) = (added(&mut h, root, "one")?, added(&mut h, root, "two")?);
    for child in [&one, &two] {
        store.set_parent(&project, child, Some(&topic.path))?;
    }
    let waits = "touch ../at; while ! test -e ../go; do sleep 0.1; done";
    archive_script(
        root,
        &format!("test $ORCA_WORKSPACE_NAME != two || {{ {waits}; }}"),
    )?;
    ask(&mut h, &topic.path);
    tick(&mut h, RUN);
    press(&mut h, "Delete all");
    until(&mut h, |_| root.join("at").exists());
    let late = store.create_worktree(&project, "late", Some(&root.join("late")))?;
    store.set_parent(&project, &late.path, Some(&topic.path))?;
    fs::write(root.join("go"), "")?;
    until(&mut h, |h| along(h).is_some());
    for path in [&topic.path, &one, &two, &late.path] {
        assert!(path.join("readme").is_file(), "{}", path.display());
    }
    assert!(says(&h, "are not the ones you confirmed any more"));
    assert!(says(&h, "3 workspaces are nested under it."));
    Ok(())
}

#[test]
fn a_local_script_runs_in_place_of_the_repository_s_and_is_asked_about_too() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (root, ran) = (root.path(), root.path().join("ran"));
    let (mut h, topic) = window(root)?;
    archive_script(root, "echo shared >> ../ran")?;
    let project = h.state().project.clone().unwrap();
    let key = project.path.to_string_lossy().into_owned();
    let settings = &mut h.state_mut().settings;
    let trusted = "echo shared >> ../ran".to_owned();
    settings.archive_scripts.insert(key.clone(), trusted);
    let local = "echo local >> ../ran".to_owned();
    settings.local_archive.insert(key.clone(), local.clone());
    ask(&mut h, &topic.path);
    assert!(says(&h, "echo local") && says(&h, "local settings") && !says(&h, "echo shared"));
    // That the other was trusted says nothing about this one.
    assert_eq!(ticked(&h), (false, false));
    tick(&mut h, RUN);
    tick(&mut h, "Always trust");
    delete(&mut h, "Delete");
    assert!(!topic.path.exists());
    assert_eq!(fs::read_to_string(&ran)?, "local\n");
    assert_eq!(h.state().settings.archive_scripts[&key], local);
    Ok(())
}
