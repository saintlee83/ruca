//! A pipe nobody writes to stands for a disk that does not answer: who opens it to read waits in
//! the kernel, too.
use super::*;
use crate::{Project, ProjectKind, Store, workspaces};
use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    time::{Duration, Instant},
};

const SOON: Duration = Duration::from_millis(60);

struct Away {
    head: PathBuf,
    was: Vec<u8>,
}

impl Away {
    fn new(project: &Path) -> io::Result<Self> {
        Self::of(project.join(".git/HEAD"))
    }

    fn of(head: PathBuf) -> io::Result<Self> {
        let was = fs::read(&head)?;
        fs::remove_file(&head)?;
        let made = Command::new("mkfifo").arg(&head).status()?;
        assert!(made.success());
        Ok(Self { head, was })
    }

    /// The disk is back, for those that wait too.
    fn end(self) -> io::Result<()> {
        let pipe = self.head.with_extension("pipe");
        fs::rename(&self.head, &pipe)?;
        fs::write(&self.head, &self.was)?;
        let mut open = File::options();
        // It fails when nobody waits.
        if let Ok(mut pipe) = open.write(true).custom_flags(libc::O_NONBLOCK).open(&pipe) {
            pipe.write_all(&self.was)?;
        }
        // One of several that wait can sleep on when a pipe closes at once: seen on macOS.
        let until = Instant::now() + Duration::from_secs(60);
        while open.open(&pipe).is_ok() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        fs::remove_file(pipe)
    }
}

fn repository(root: &Path) -> io::Result<(Store, Project)> {
    let repo = root.join("repo");
    fs::create_dir(&repo)?;
    let made = Command::new("git")
        .arg("init")
        .arg("-q")
        .arg(&repo)
        .status()?;
    assert!(made.success());
    let store = Store::new(root.join("profile"));
    let project = store.add(&repo)?;
    Ok((store, project))
}

fn probes(path: &Path) -> usize {
    held(&ASKED).get(path).map_or(0, |folder| folder.probes)
}

/// On a thread that waits for `limit` at most, as the one of a window.
fn quickly<T: Send>(limit: Duration, work: impl FnOnce() -> T + Send) -> T {
    thread::scope(|scope| {
        let quick = scope.spawn(|| {
            be_quick(limit);
            work()
        });
        quick.join().unwrap()
    })
}

#[test]
fn a_disk_that_does_not_answer_is_said_so_and_few_threads_wait_for_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (store, project) = repository(root.path())?;
    let path = &project.path;
    assert_eq!(workspaces(&project)?.len(), 1);
    let group = store.create_group("Desk", None, Some(path))?.id;
    assert!(store.group_hooks(&group)?.setup.is_none());
    let before = fs::read(root.path().join("profile/projects.json"))?;

    let away = Away::new(path)?;
    let row = workspace(path);
    quickly(SOON, || {
        for _ in 0..PROBES + 2 {
            assert_eq!(answers(path).unwrap_err().kind(), ErrorKind::TimedOut);
            assert_eq!(there(path).unwrap_err().kind(), ErrorKind::TimedOut);
            let hooks = store.group_hooks(&group).err().unwrap();
            assert_eq!(hooks.kind(), ErrorKind::TimedOut);
            assert_eq!(
                workspaces(&project).unwrap_err().kind(),
                ErrorKind::TimedOut
            );
            // Neither is taken for a workspace that is gone.
            let refused = store.select_workspace(&project, &row).unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::TimedOut);
        }
        assert_eq!(probes(path), 1);
        for _ in 0..PROBES + 2 {
            ask_again(path).unwrap();
        }
        assert_eq!(probes(path), PROBES);
        // Those may be lost, so that a later question asks anew all the same, but not each one.
        let long_ago = Instant::now().checked_sub(Duration::from_secs(60 * 60));
        held(&ASKED).get_mut(path).unwrap().asking = long_ago;
        for _ in 0..3 {
            assert!(answers(path).is_err());
        }
        assert_eq!(probes(path), PROBES + 1);
        // A click does not wait for that, but does not add one each time either.
        ask_again(path).unwrap();
        assert_eq!(probes(path), PROBES + 1);
        let before = Instant::now().checked_sub(MINUTE);
        held(&ASKED).get_mut(path).unwrap().asking = before;
        ask_again(path).unwrap();
        assert_eq!(probes(path), PROBES + 2);
    });
    assert_eq!(fs::read(root.path().join("profile/projects.json"))?, before);

    away.end()?;
    let until = Instant::now() + Duration::from_secs(30);
    while probes(path) > 0 {
        assert!(Instant::now() < until, "a probe still waits");
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(workspaces(&project)?.len(), 1);
    // One that is not there is an answer.
    assert!(there(path)? && !there(&root.path().join("gone"))?);
    Ok(())
}

fn workspace(path: &Path) -> crate::Workspace {
    crate::Workspace {
        path: path.to_owned(),
        branch: None,
        head: None,
        is_main: true,
    }
}

/// What looks at every project does not take one for gone whose disk is silent.
#[test]
fn a_silent_project_counts_as_unknown_where_others_are_asked_about() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (store, project) = repository(root.path())?;
    let aside = root.path().join("aside");
    fs::create_dir(&aside)?;
    let other = store.add(&repository(&aside)?.1.path)?;
    let link = "https://github.com/owner/repo/issues/7";
    let edit = crate::references::Edit::Attach;
    store.update_reference(&project, &workspace(&project.path), link, edit)?;

    let away = Away::new(&project.path)?;
    quickly(SOON, || {
        let refused = store.preview_removal(&other, &other.path).err().unwrap();
        assert_eq!(refused.kind(), ErrorKind::TimedOut);
        #[cfg(feature = "managed-skills")]
        {
            let target = (other.clone(), workspace(&other.path));
            let refused = crate::managed_skills::list(&store, &target).unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::TimedOut);
        }
        let mut why = vec![];
        let found = store.find_references(link, None, None, true, 10, |_, error| {
            why.push(error.map(|e| e.kind()));
            Ok(())
        });
        assert!(found.unwrap().0.is_empty());
        assert_eq!(why, [Some(ErrorKind::TimedOut)]);
    });
    away.end()
}

#[test]
fn a_git_that_does_not_end_holds_up_only_its_own_folder() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    let run = |of: &Path, script: &str| output(of, Command::new("sh").args(["-c", script]));
    let stopped = quickly(SOON, || run(path, "sleep 60").unwrap_err());
    assert_eq!(stopped.kind(), ErrorKind::TimedOut);
    // It ended when it was told to, so the next one runs.
    assert!(run(path, "exit 0")?.status.success());
    // One that stays, though it was killed.
    let child = Command::new("sleep").arg("60").spawn()?;
    held(&STUCK).push((path.to_owned(), Some(Instant::now()), child));
    assert_eq!(run(path, "exit 0").unwrap_err().kind(), ErrorKind::TimedOut);
    assert!(run(&path.join("other"), "exit 0")?.status.success());
    // Not for ever, and not after a click later on.
    let ago = |past: Duration| {
        for (of, began, child) in held(&STUCK).iter_mut() {
            if of == path {
                *began = Instant::now().checked_sub(past);
                assert!(matches!(child.try_wait(), Ok(None)));
            }
        }
    };
    ago(MINUTE);
    assert!(run(path, "exit 0").is_err());
    ask_again(path)?;
    assert!(run(path, "exit 0")?.status.success());
    ago(2 * MINUTE);
    assert!(run(path, "exit 0")?.status.success());
    for (of, _, child) in held(&STUCK).iter_mut() {
        if of == path {
            child.kill()?;
            child.wait()?;
        }
    }
    assert!(run(path, "exit 0")?.status.success());
    Ok(())
}

#[test]
fn a_window_waits_longer_for_what_was_slow_before_and_not_for_one_that_hangs() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let pause = root.path().join("pause");
    let script = format!("sleep $(cat '{}')", pause.display());
    let run = || output(root.path(), Command::new("sh").args(["-c", &script]));
    let quick = || quickly(SOON, run).map_err(|e| e.kind());
    fs::write(&pause, "1.2")?;
    assert_eq!(quick().unwrap_err(), ErrorKind::TimedOut);
    // As the list of the projects reads it, on a thread that can wait.
    run()?;
    assert!(quick().is_ok() && quick().is_ok());
    // Once it was fast, a slow one is not waited for any more.
    fs::write(&pause, "0")?;
    run()?;
    fs::write(&pause, "1.2")?;
    assert_eq!(quick().unwrap_err(), ErrorKind::TimedOut);

    // One that does not end when it is told to holds up the window for a moment only.
    let began = Instant::now();
    let deaf = ["-c", "trap '' TERM; sleep 60"];
    quickly(SOON, || output(root.path(), Command::new("sh").args(deaf))).unwrap_err();
    assert!(began.elapsed() < GRACE);
    Ok(())
}

#[test]
fn the_project_list_is_free_while_git_is_asked_for_a_visit() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (store, project) = repository(root.path())?;
    let topic = root.path().join("topic");
    let made = Command::new("git")
        .arg("-C")
        .arg(&project.path)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "initial",
        ])
        .status()?;
    assert!(made.success());
    let row = store.create_worktree(&project, "topic", Some(&topic))?;
    // Git reads this one for the list, and the look at the disk does not.
    let away = Away::of(project.path.join(".git/worktrees/topic/gitdir"))?;
    thread::scope(|scope| {
        let visits = scope.spawn(|| store.select_workspace(&project, &row));
        thread::sleep(Duration::from_millis(300));
        let other = root.path().join("other");
        fs::create_dir(&other)?;
        // Long enough for a busy computer, and far less than the visit waits.
        let added = quickly(Duration::from_secs(5), || {
            store.add_as(&other, ProjectKind::Folder)
        });
        let asks = !visits.is_finished();
        away.end()?;
        visits.join().unwrap()?;
        assert!(asks);
        added.map(drop)
    })?;
    assert_eq!(store.selected_place()?.1, row.path);
    // One that is deleted meanwhile is not chosen.
    let there = store.registered(&project, &row.path)?;
    assert!(there(&project));
    fs::remove_dir_all(&row.path)?;
    assert!(!there(&project));
    Ok(())
}

#[test]
fn a_window_does_not_wait_long_for_the_project_list_and_changes_nothing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().join("profile"));
    let folder = root.path().join("notes");
    fs::create_dir(&folder)?;
    store.add(&folder)?;
    let writer = store.catalog_lock()?;
    writer.lock()?;
    let (told, asked) = std::sync::mpsc::channel();
    let other = store.clone();
    let path = folder.clone();
    thread::spawn(move || {
        be_quick(SOON);
        let _ = told.send(other.remove(&path));
    });
    let refused = asked.recv_timeout(Duration::from_secs(30));
    let refused = refused.expect("it still waits").unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::WouldBlock);
    assert!(refused.to_string().contains("Nothing was changed"));
    assert_eq!(store.list()?[0].kind, ProjectKind::Folder);
    writer.unlock()?;
    store.remove(&folder)?;
    assert!(store.list()?.is_empty());
    Ok(())
}

/// As long as the app waits: a busy computer can need most of it for a healthy folder.
const WINDOW: Duration = Duration::from_secs(3);

fn until(what: &str, done: impl Fn() -> bool) {
    let limit = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < limit, "{what}");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_window_does_not_wait_again_for_a_disk_that_is_known_to_be_silent() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (_, project) = repository(root.path())?;
    let (path, there) = (&project.path, project.path.canonicalize()?);
    quickly(WINDOW, || {
        assert_eq!(real(path).unwrap(), there);
        assert_eq!(within(path, || 7).unwrap(), 7);
    });
    let away = Away::new(path)?;
    quickly(WINDOW, || {
        assert!(!silent(path));
        assert_eq!(answers(path).unwrap_err().kind(), ErrorKind::TimedOut);
        assert!(silent(path));
        // A window asks this in each frame, and that would be five minutes.
        let began = Instant::now();
        let (begun, ran) = mpsc::channel();
        for _ in 0..100 {
            let begun = begun.clone();
            let refused = within(path, move || begun.send(()));
            assert_eq!(refused.unwrap_err().kind(), ErrorKind::TimedOut);
            // Where it is stays known.
            assert_eq!(real(path).unwrap(), there);
        }
        assert!(began.elapsed() < Duration::from_secs(60));
        assert!(ran.try_recv().is_err() && probes(path) == 1);
    });
    away.end()?;
    // Nobody has to ask for that.
    until("it answers again", || !silent(path));
    quickly(WINDOW, || assert_eq!(within(path, || 8).unwrap(), 8));
    Ok(())
}

#[test]
fn work_that_takes_too_long_goes_on_beside_the_window() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().to_owned();
    let (go, wait) = mpsc::channel();
    let (done, ended) = mpsc::channel();
    quickly(WINDOW, || {
        let work = move || {
            let given: i32 = wait.recv().unwrap();
            done.send(given).unwrap();
        };
        assert_eq!(within(&path, work).unwrap_err().kind(), ErrorKind::TimedOut);
    });
    go.send(7).unwrap();
    assert_eq!(ended.recv_timeout(Duration::from_secs(60)).unwrap(), 7);
    // The disk itself has answered: only this was slow.
    until("it is not taken for silent", || !silent(&path));
    // A folder that is somewhere else since is found there.
    let (link, other) = (path.join("link"), path.join("other"));
    fs::create_dir(&other)?;
    std::os::unix::fs::symlink(&path, &link)?;
    quickly(WINDOW, || {
        assert_eq!(real(&link).unwrap(), path.canonicalize().unwrap());
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&other, &link).unwrap();
        until("it is asked again", || {
            real(&link).unwrap() == other.canonicalize().unwrap()
        });
    });
    // Another thread waits for the disk and asks it each time.
    fs::remove_file(&link)?;
    assert_eq!(real(&link).unwrap_err().kind(), ErrorKind::NotFound);
    Ok(())
}

#[test]
fn a_folder_that_moved_long_after_the_last_answer_is_not_taken_for_the_old_one() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let folders = ["one", "two"].map(|name| root.path().join(name));
    for folder in &folders {
        fs::create_dir(folder)?;
    }
    let link = root.path().join("link");
    std::os::unix::fs::symlink(&folders[0], &link)?;
    quickly(WINDOW, || {
        assert_eq!(real(&link).unwrap(), folders[0].canonicalize().unwrap());
        // What a frame asks takes no thread each time.
        let answers = || held(&ASKED).get(&link).unwrap().answers;
        let before = answers();
        for _ in 0..100 {
            answered(&link).unwrap();
        }
        assert!(answers() - before < 50);
        let old = || {
            let mut asked = held(&ASKED);
            let real = asked.get_mut(&link).unwrap().real.as_mut();
            real.unwrap().1 = Instant::now().checked_sub(FRESH).unwrap();
        };
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&folders[1], &link).unwrap();
        old();
        assert_eq!(real(&link).unwrap(), folders[1].canonicalize().unwrap());
        fs::remove_file(&link).unwrap();
        old();
        assert_eq!(real(&link).unwrap_err().kind(), ErrorKind::NotFound);
    });
    Ok(())
}
