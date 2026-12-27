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
        let head = project.join(".git/HEAD");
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
    let before = fs::read(root.path().join("profile/projects.json"))?;

    let away = Away::new(path)?;
    let row = workspace(path);
    quickly(SOON, || {
        for _ in 0..PROBES + 2 {
            assert_eq!(answers(path).unwrap_err().kind(), ErrorKind::TimedOut);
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
    answers(&root.path().join("gone"))
}

fn workspace(path: &Path) -> crate::Workspace {
    crate::Workspace {
        path: path.to_owned(),
        branch: None,
        head: None,
        is_main: true,
    }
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
    held(&STUCK).push((path.to_owned(), child));
    assert_eq!(run(path, "exit 0").unwrap_err().kind(), ErrorKind::TimedOut);
    assert!(run(&path.join("other"), "exit 0")?.status.success());
    for (of, child) in held(&STUCK).iter_mut() {
        if of == path {
            child.kill()?;
            child.wait()?;
        }
    }
    assert!(run(path, "exit 0")?.status.success());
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
