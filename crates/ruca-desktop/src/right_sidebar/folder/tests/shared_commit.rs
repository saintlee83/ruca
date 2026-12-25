use super::*;
use egui_kittest::kittest::NodeT;

const CARD: &str = "Commit in each repository, ";

/// Both repositories with everything staged, and the shared commit unfolded with a message.
fn staged(temp: &Path) -> io::Result<(Window, PathBuf, PathBuf)> {
    let (app, folder) = attached_app(temp)?;
    let (api, web) = (folder.join("api"), folder.join("web"));
    for repo in [&api, &web] {
        git(repo, &["add", "."])?;
    }
    let mut h = tall(app);
    wait(&mut h, &format!("{CARD}2 staged"));
    h.get_by_label_contains(CARD).click();
    h.run_steps(3);
    // Its field is the first one on the page.
    type_message(&mut h, "Shared words", 0);
    Ok((h, api, web))
}

fn subject(repo: &Path) -> io::Result<String> {
    read(repo, &["log", "-1", "--format=%s"])
}

fn commits(repo: &Path) -> io::Result<String> {
    read(repo, &["rev-list", "--count", "HEAD"])
}

#[test]
fn one_message_is_committed_where_something_is_staged() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, api, web) = staged(tmp.path())?;
    h.get_by_label("api · main · 2 files");
    h.get_by_label("web · main · 2 files");
    click_nth(&mut h, "Commit in 2 repositories", 0);
    wait(&mut h, "api · main: committed");
    wait(&mut h, "web · main: committed");
    wait(&mut h, &format!("{CARD}None staged"));
    for repo in [&api, &web] {
        assert_eq!(subject(repo)?, "Shared words\n");
        assert_eq!(read(repo, &["status", "--porcelain"])?, "");
    }
    // The message is gone with the commits, and one that has nothing staged is not touched.
    fs::write(web.join("later.txt"), "later")?;
    git(&web, &["add", "."])?;
    h.state_mut().review.invalidate();
    wait(&mut h, "Nothing staged in api · main.");
    let commit = h.get_by_label("Commit in 1 repository");
    assert!(commit.accesskit_node().is_disabled());
    type_message(&mut h, "Web again", 0);
    click_nth(&mut h, "Commit in 1 repository", 0);
    wait(&mut h, "web · main: committed");
    assert_eq!(subject(&web)?, "Web again\n");
    assert_eq!(
        (commits(&api)?, commits(&web)?),
        ("2\n".into(), "3\n".into())
    );
    Ok(())
}

#[test]
fn a_failed_commit_keeps_the_message_and_leaves_the_others_as_they_are() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, api, web) = staged(tmp.path())?;
    // The first one cannot be signed. The next one is made all the same.
    git(&api, &["config", "commit.gpgsign", "true"])?;
    git(&api, &["config", "gpg.program", "no-such-program"])?;
    click_nth(&mut h, "Commit in 2 repositories", 0);
    let deadline = Instant::now() + Duration::from_secs(60);
    while !has(&h, "The message is kept for what is left.") {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
    // From the first frame on, another try is only for what is left.
    h.get_by_label("Commit in 1 repository");
    wait(&mut h, "api · main: not committed. ");
    wait(&mut h, "web · main: committed");
    wait(&mut h, "The message is kept for what is left.");
    assert_eq!(
        (commits(&api)?, commits(&web)?),
        ("1\n".into(), "2\n".into())
    );
    // Its own section has the error with the ways to repair it.
    h.get_by_label("Commit blocked");
    h.get_by_label("AI Fix");
    wait(&mut h, &format!("{CARD}Not all done"));
    git(&api, &["config", "commit.gpgsign", "false"])?;
    click_nth(&mut h, "Commit in 1 repository", 0);
    wait(&mut h, "api · main: committed");
    assert_eq!(subject(&api)?, "Shared words\n");
    assert_eq!(
        (commits(&api)?, commits(&web)?),
        ("2\n".into(), "2\n".into())
    );
    assert!(!has(&h, "Commit blocked"));
    Ok(())
}

#[test]
fn a_repository_in_the_middle_of_a_merge_is_left_out_and_said_so() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (app, folder) = attached_app(tmp.path())?;
    let (api, web) = (folder.join("api"), folder.join("web"));
    git(&web, &["switch", "-q", "-c", "other"])?;
    git(&web, &["add", "."])?;
    git(&web, &["commit", "-q", "-m", "theirs"])?;
    git(&web, &["switch", "-q", "main"])?;
    git(&web, &["merge", "-q", "--no-ff", "--no-commit", "other"])?;
    git(&api, &["add", "."])?;
    let mut h = tall(app);
    wait(&mut h, "web · main, Merge in progress");
    wait(&mut h, &format!("{CARD}1 staged"));
    h.get_by_label_contains(CARD).click();
    h.run_steps(3);
    h.get_by_label("Left out: web · main: finish or abort its merge first.");
    type_message(&mut h, "Api alone", 0);
    click_nth(&mut h, "Commit in 1 repository", 0);
    wait(&mut h, "api · main: committed");
    assert_eq!(subject(&api)?, "Api alone\n");
    assert_eq!(subject(&web)?, "initial\n");
    assert!(web.join(".git/MERGE_HEAD").exists());
    Ok(())
}

#[test]
fn what_was_staged_after_it_was_shown_is_not_committed() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, api, web) = staged(tmp.path())?;
    h.get_by_label("web · main · 2 files");
    fs::write(web.join("later.txt"), "later")?;
    git(&web, &["add", "."])?;
    click_nth(&mut h, "Commit in 2 repositories", 0);
    wait(&mut h, "api · main: committed");
    wait(
        &mut h,
        "web · main: not committed. What is staged changed since it was shown",
    );
    assert_eq!(
        (commits(&api)?, commits(&web)?),
        ("2\n".into(), "1\n".into())
    );
    // Now it is shown.
    wait(&mut h, "web · main · 3 files");
    click_nth(&mut h, "Commit in 1 repository", 0);
    wait(&mut h, "web · main: committed");
    assert_eq!(subject(&web)?, "Shared words\n");
    Ok(())
}

/// Makes a commit in `repo` wait for `.git/go-on`.
#[cfg(unix)]
fn hold(repo: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let hook = repo.join(".git/hooks/pre-commit");
    fs::create_dir_all(hook.parent().unwrap())?;
    fs::write(
        &hook,
        "#!/bin/sh\ntouch .git/begun\nwhile [ ! -f .git/go-on ]; do sleep 0.05; done\n",
    )?;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700))
}

#[cfg(unix)]
fn wait_until_held(h: &mut Window, repo: &Path) {
    // macOS looks at a new script for a while before its first run.
    let deadline = Instant::now() + Duration::from_secs(90);
    while !repo.join(".git/begun").exists() {
        h.run_steps(2);
        assert!(Instant::now() < deadline, "the hook never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
#[test]
fn a_file_staged_anew_while_another_repository_commits_is_looked_at_first() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, api, web) = staged(tmp.path())?;
    hold(&api)?;
    click_nth(&mut h, "Commit in 2 repositories", 0);
    wait_until_held(&mut h, &api);
    // The list of files is the same as before.
    fs::write(web.join("both.txt"), "by an agent")?;
    git(&web, &["add", "."])?;
    fs::write(api.join(".git/go-on"), "")?;
    wait(&mut h, "api · main: committed");
    wait(&mut h, "web · main: not committed. What is staged changed");
    assert_eq!(commits(&web)?, "1\n");
    Ok(())
}

#[cfg(unix)]
#[test]
fn what_moves_to_another_folder_while_it_is_committed_is_left_out_there() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, api, web) = staged(tmp.path())?;
    hold(&api)?;
    let store = h.state().store.clone();
    let first = h.state().workspace.clone().unwrap();
    let first = store.folder_registration(&first)?;
    let second = api.with_file_name("second");
    fs::create_dir(&second)?;
    let group = store.groups()?.remove(0).id;
    store.create_folder(Create::local(group, Some(second.clone()), None))?;
    click_nth(&mut h, "Commit in 2 repositories", 0);
    wait_until_held(&mut h, &api);
    // A checkout is attached to one folder at a time.
    for row in store.folder_worktrees(&first)?.attached {
        store.set_folder_attachment(&first, &row, false)?;
    }
    let registration = store.folder_registration(&second)?;
    for row in store.folder_worktrees(&registration)?.available {
        store.set_folder_attachment(&registration, &row, true)?;
    }
    h.state_mut().refresh(Some(&second));
    h.run_steps(3);
    wait(&mut h, &format!("{CARD}None staged"));
    h.get_by_label_contains(CARD).click();
    h.run_steps(3);
    for name in ["api", "web"] {
        h.get_by_label(&format!("Left out: {name} · main: it is being committed."));
    }
    fs::write(api.join(".git/go-on"), "")?;
    wait(&mut h, "Nothing staged in api · main.");
    // The first folder has it no more.
    wait(&mut h, "web · main · 2 files");
    assert_eq!(subject(&api)?, "Shared words\n");
    assert_eq!(
        (commits(&api)?, commits(&web)?),
        ("2\n".into(), "1\n".into())
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn stopped_in_between_the_next_repository_is_not_started() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut h, api, web) = staged(tmp.path())?;
    hold(&api)?;
    let ready = |h: &Window| {
        let commits = h.query_all_by_label("Commit");
        let ready = commits.filter(|commit| !commit.accesskit_node().is_disabled());
        ready.count()
    };
    type_message(&mut h, "Its own words", 1);
    assert_eq!(ready(&h), 1);
    click_nth(&mut h, "Commit in 2 repositories", 0);
    wait_until_held(&mut h, &api);
    wait(&mut h, "api · main: committing…");
    h.get_by_label("web · main: waiting");
    // Its own section does not commit into the middle of it.
    assert_eq!(ready(&h), 0);
    click_nth(&mut h, "Stop after this one", 0);
    h.get_by_label("web · main: not started");
    fs::write(api.join(".git/go-on"), "")?;
    wait(&mut h, "api · main: committed");
    wait(&mut h, &format!("{CARD}Not all done"));
    assert_eq!(subject(&api)?, "Shared words\n");
    assert_eq!(subject(&web)?, "initial\n");
    assert_eq!(
        read(&web, &["diff", "--cached", "--name-only"])?,
        "both.txt\nweb-only.txt\n"
    );
    // What is left can be committed with the message that was typed.
    click_nth(&mut h, "Commit in 1 repository", 0);
    wait(&mut h, "web · main: committed");
    assert_eq!(subject(&web)?, "Shared words\n");
    Ok(())
}
