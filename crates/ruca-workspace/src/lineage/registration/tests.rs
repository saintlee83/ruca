use super::*;
use std::{cell::RefCell, process::Command};

type Race = Option<Box<dyn Fn()>>;
thread_local! {
    /// What happens between the last look at the worktree and its registration going.
    pub(super) static BEFORE_DROP: RefCell<Race> = const { RefCell::new(None) };
}

fn git(path: &Path, args: &[&str]) -> io::Result<String> {
    let output = Command::new("git")
        .current_dir(path)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()?;
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

struct Fixture {
    dir: tempfile::TempDir,
    store: Store,
    project: Project,
    path: PathBuf,
}

/// A repository with one commit, and a linked worktree on `topic`.
fn fixture() -> io::Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let repo = dir.path().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "initial"])?;
    let store = Store::new(dir.path().join("profile"));
    let project = store.add(&repo)?;
    let path = store
        .create_worktree(&project, "topic", Some(&dir.path().join("topic")))?
        .path;
    Ok(Fixture {
        dir,
        store,
        project,
        path,
    })
}

impl Fixture {
    fn missing(&self) -> io::Result<Vec<Missing>> {
        let (active, archived, left_out) = self.store.checkouts(&self.project)?;
        // Nothing that opens workspaces sees it.
        assert_eq!((active.len(), archived.len()), (1, 0));
        assert!(active[0].is_main);
        Ok(left_out.missing)
    }
    fn show(&self) -> io::Result<Registration> {
        let rows = self.missing()?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].workspace.path, self.path);
        self.store.preview_drop(&self.project, &rows[0])
    }
    fn refusal(&self) -> String {
        self.show().expect_err("a refusal").to_string()
    }
    fn admin(&self) -> PathBuf {
        self.project.path.join(".git/worktrees/topic")
    }
    fn registered(&self) -> io::Result<bool> {
        Ok(git(&self.project.path, &["worktree", "list"])?.contains("topic"))
    }
}

#[test]
fn a_registration_goes_with_what_only_it_holds_and_the_branch_stays() -> io::Result<()> {
    let f = fixture()?;
    git(
        &f.path,
        &["commit", "-q", "--allow-empty", "-m", "on topic"],
    )?;
    let topic = git(&f.path, &["rev-parse", "HEAD"])?;
    git(&f.path, &["checkout", "-q", "--detach"])?;
    git(&f.path, &["commit", "-q", "--allow-empty", "-m", "loose"])?;
    git(
        &f.path,
        &["commit", "-q", "--amend", "--allow-empty", "-m", "again"],
    )?;
    let loose = git(&f.path, &["rev-parse", "HEAD"])?;
    fs::write(f.path.join("new"), "x")?;
    git(&f.path, &["add", "new"])?;
    fs::write(f.admin().join("MERGE_HEAD"), format!("{topic}\n"))?;
    fs::remove_dir_all(&f.path)?;

    let shown = f.show()?;
    assert_eq!(shown.place, Place::Gone(f.path.clone()));
    assert_eq!(shown.missing.workspace.branch, None);
    assert_eq!(shown.head.as_deref(), Some(loose.as_str()));
    assert_eq!((shown.only_here, shown.only_logged), (1, 1));
    assert_eq!(shown.staged, ["new"]);
    assert_eq!(shown.unfinished, Some("merge"));

    // Something else changed since: nothing goes.
    fs::remove_file(f.admin().join("MERGE_HEAD"))?;
    let error = f.store.drop_registration(&f.project, &shown).unwrap_err();
    assert!(error.to_string().starts_with("Nothing was dropped"));
    assert!(f.registered()?);

    let shown = f.show()?;
    assert_eq!(f.store.drop_registration(&f.project, &shown)?, None);
    assert!(!f.registered()?);
    assert_eq!(f.missing()?, []);
    assert_eq!(git(&f.project.path, &["rev-parse", "topic"])?, topic);
    for row in fs::read_dir(f.project.path.join(".git"))? {
        assert!(!row?.file_name().to_string_lossy().contains("ruca-dropped"));
    }
    // Its name and place are free again.
    let again = f
        .store
        .create_worktree_on_branch(&f.project, "topic", Some(&f.path), None)?;
    assert_eq!(again.path, f.path);
    Ok(())
}

#[test]
fn a_registration_that_protects_something_stays() -> io::Result<()> {
    let f = fixture()?;
    let stays = |reason: &str| -> io::Result<()> {
        let refusal = f.refusal();
        assert!(refusal.contains(reason), "{refusal}");
        assert!(f.registered()?);
        Ok(())
    };
    let aside = f.dir.path().join("aside");
    fs::rename(&f.path, &aside)?;
    // The mount point of a disk that is away. Git takes a locked worktree for present.
    fs::create_dir(&f.path)?;
    let repo = &f.project.path;
    let topic = f.path.to_str().unwrap();
    git(repo, &["worktree", "lock", "--reason", "on a stick", topic])?;
    stays("it is locked (on a stick)")?;
    git(repo, &["worktree", "unlock", topic])?;
    assert_eq!(f.show()?.place, Place::Empty);
    fs::create_dir_all(f.admin().join("modules/lib"))?;
    stays("submodules")?;
    fs::remove_dir_all(f.admin().join("modules"))?;
    // Git would take the project's own files for it.
    let head = fs::read(f.admin().join("HEAD"))?;
    fs::write(f.admin().join("HEAD"), "broken")?;
    let refusal = f.refusal();
    assert!(
        refusal.contains("what would be lost is not known"),
        "{refusal}"
    );
    fs::write(f.admin().join("HEAD"), head)?;

    // Ruca's own interrupted removal can put it back, so it is not even listed.
    let row = f.missing()?.remove(0);
    let record = f.store.profile_dir().join("worktree-removals/one");
    fs::create_dir_all(&record)?;
    let working = serde_json::json!({ "working": f.path });
    fs::write(record.join("record.json"), working.to_string())?;
    assert_eq!(f.missing()?, []);
    let refusal = f.store.preview_drop(&f.project, &row).unwrap_err();
    assert!(refusal.to_string().contains("can still come back"));
    fs::remove_dir_all(record)?;

    // The folder is back before the confirmation, and then just as Git forgets it.
    let shown = f.show()?;
    fs::remove_dir(&f.path)?;
    fs::rename(&aside, &f.path)?;
    let error = f.store.drop_registration(&f.project, &shown).unwrap_err();
    assert!(error.to_string().contains("not missing any more"));
    fs::rename(&f.path, &aside)?;
    let shown = f.show()?;
    let (from, to) = (aside.clone(), f.path.clone());
    BEFORE_DROP.set(Some(Box::new(move || fs::rename(&from, &to).unwrap())));
    let error = f.store.drop_registration(&f.project, &shown).unwrap_err();
    BEFORE_DROP.set(None);
    assert!(error.to_string().contains("its folder is there again"));
    assert_eq!(git(&f.path, &["branch", "--show-current"])?, "topic");
    Ok(())
}

#[cfg(unix)]
#[test]
fn nothing_is_dropped_while_its_disk_is_away() -> io::Result<()> {
    let f = fixture()?;
    fs::write(f.path.join("new"), "x")?;
    git(&f.path, &["add", "new"])?;
    fs::remove_dir_all(&f.path)?;
    let disk = Path::new("/mnt/ruca-no-such-disk");
    let there = disk.join("work/topic");
    let link = there.join(".git");
    fs::write(f.admin().join("gitdir"), format!("{}\n", link.display()))?;
    let rows = f.missing()?;
    assert_eq!(rows[0].workspace.path, there);
    let shown = f.store.preview_drop(&f.project, &rows[0])?;
    assert_eq!(shown.place, Place::Disk(disk.to_owned()));
    assert_eq!(shown.staged, ["new"]);
    let error = f.store.drop_registration(&f.project, &shown).unwrap_err();
    let error = error.to_string();
    assert!(error.starts_with("Nothing was dropped"), "{error}");
    assert!(
        error.contains("its disk does not seem to be connected"),
        "{error}"
    );
    assert!(f.registered()?);
    assert_eq!(f.store.preview_drop(&f.project, &rows[0])?, shown);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_worktree_that_cannot_be_looked_at_is_not_missing() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture()?;
    let closed = f.dir.path().join("closed");
    fs::create_dir(&closed)?;
    let other = closed.join("other");
    f.store.create_worktree(&f.project, "other", Some(&other))?;
    fs::remove_dir_all(&f.path)?;
    let allow = |mode| fs::set_permissions(&closed, fs::Permissions::from_mode(mode));
    allow(0o000)?;
    let listed = f.store.checkouts(&f.project);
    allow(0o700)?;
    let (_, _, left_out) = listed?;
    let missing: Vec<_> = left_out.missing.iter().map(|m| &m.workspace.path).collect();
    assert_eq!(missing, [&f.path]);
    Ok(())
}

#[test]
fn a_disk_that_is_away_is_told_from_a_folder_that_is_gone() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let place = |path: &Path| {
        let workspace = Workspace {
            path: path.to_owned(),
            branch: None,
            head: None,
            is_main: false,
        };
        Missing {
            workspace,
            locked: None,
            admin: PathBuf::new(),
        }
        .place()
    };
    for disk in [
        "/Volumes/ruca-no-such-disk",
        "/run/media/ruca-nobody/disk",
        "/media/ruca-nobody/disk",
        "/mnt/ruca-no-such-disk",
    ] {
        let disk = Path::new(disk);
        assert_eq!(
            place(&disk.join("work/topic"))?,
            Place::Disk(disk.to_owned())
        );
    }
    let gone = dir.path().join("gone");
    assert_eq!(place(&gone.join("deep/topic"))?, Place::Gone(gone));
    assert_eq!(place(dir.path())?, Place::Empty);
    fs::write(dir.path().join("file"), "x")?;
    assert_eq!(place(dir.path())?, Place::Taken);
    Ok(())
}
