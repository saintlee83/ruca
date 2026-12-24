use super::*;
use std::process::Command;

fn git(path: &Path, args: &[&str]) -> io::Result<String> {
    let output = Command::new("git")
        .current_dir(path)
        .args(["-c", "user.name=Test"])
        .args(["-c", "user.email=test@example.invalid"])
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

/// A repository on `main` with one commit, and a linked worktree on `topic`.
fn fixture() -> io::Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let repo = dir.path().join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    fs::write(repo.join("kept"), "one")?;
    fs::write(repo.join(".gitignore"), "built\n")?;
    git(&repo, &["add", "."])?;
    git(&repo, &["commit", "-qm", "initial"])?;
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
    fn read(&self) -> io::Result<Evidence> {
        read(
            &self.project,
            &self.path,
            self.store.cleanup_target(&self.project).as_ref(),
            &AtomicBool::new(false),
        )
    }
    fn commit(&self, file: &str, text: &str) -> io::Result<()> {
        fs::write(self.path.join(file), text)?;
        git(&self.path, &["add", "."])?;
        git(&self.path, &["commit", "-qm", file]).map(drop)
    }
}

fn main() -> String {
    "main".into()
}

#[test]
fn every_kind_of_local_work_is_told_apart() -> io::Result<()> {
    let f = fixture()?;
    let clean = f.read()?;
    assert!(
        !clean.local_work() && !clean.locked && !clean.submodules && last_moved(&f.path).is_some()
    );
    assert_eq!(clean.branch.as_deref(), Some("topic"));
    assert_eq!(clean.landed, Landed::Unchanged(main()));

    fs::write(f.path.join("built"), "x")?;
    let row = f.read()?;
    assert!(row.ignored && !row.untracked && row.changed == 0 && row.local_work());
    fs::write(f.path.join("new"), "x")?;
    assert!(f.read()?.untracked);
    git(&f.path, &["update-index", "--assume-unchanged", "kept"])?;
    fs::write(f.path.join("kept"), "hidden from Git")?;
    let row = f.read()?;
    assert_eq!((row.hidden, row.changed), (1, 0));
    git(&f.path, &["update-index", "--no-assume-unchanged", "kept"])?;
    assert_eq!(f.read()?.changed, 1);

    git(
        &f.project.path,
        &["worktree", "lock", f.path.to_str().unwrap()],
    )?;
    assert!(f.read()?.locked);
    let head = git(&f.path, &["rev-parse", "HEAD"])?;
    let link = format!("160000,{head},module");
    git(&f.path, &["update-index", "--add", "--cacheinfo", &link])?;
    assert!(f.read()?.submodules);
    Ok(())
}

#[test]
fn merged_means_the_changes_are_in_the_base_and_never_the_branch_itself() -> io::Result<()> {
    let f = fixture()?;
    let repo = &f.project.path;
    f.commit("a", "a")?;
    f.commit("b", "b")?;
    let row = f.read()?;
    assert_eq!((row.landed, row.only_here), (Landed::No(main()), 2));

    // Squashed into main, which then moved on in another file.
    git(repo, &["merge", "-q", "--squash", "topic"])?;
    git(repo, &["commit", "-qm", "squashed"])?;
    fs::write(repo.join("kept"), "two")?;
    git(repo, &["commit", "-qam", "later"])?;
    let row = f.read()?;
    assert_eq!((row.landed, row.only_here), (Landed::Merged(main()), 2));
    // Taken back there: no longer merged.
    fs::write(repo.join("a"), "other")?;
    git(repo, &["commit", "-qam", "undone"])?;
    assert_eq!(f.read()?.landed, Landed::No(main()));

    // A real merge.
    git(repo, &["merge", "-q", "-X", "ours", "topic"])?;
    let row = f.read()?;
    assert_eq!((row.landed, row.only_here), (Landed::Merged(main()), 0));

    f.store.set_base(repo, Some("topic"))?;
    assert_eq!(f.read()?.landed, Landed::Unknown);
    git(repo, &["branch", "gone"])?;
    f.store.set_base(repo, Some("gone"))?;
    git(repo, &["branch", "-D", "gone"])?;
    assert_eq!(f.read()?.landed, Landed::Unknown);
    Ok(())
}

#[test]
fn nothing_the_repository_names_is_run() -> io::Result<()> {
    let f = fixture()?;
    let ran = f.dir.path().join("ran");
    let command = format!(
        "touch '{}'; cat",
        ran.display().to_string().replace('\\', "/")
    );
    fs::write(f.path.join(".gitattributes"), "* filter=spy\n")?;
    for key in ["filter.spy.clean", "filter.spy.process", "core.fsmonitor"] {
        git(&f.path, &["config", key, &command])?;
    }
    git(&f.path, &["config", "filter.spy.required", "true"])?;
    fs::write(f.path.join("kept"), "two")?;
    assert_eq!(f.read()?.changed, 1);
    assert!(!ran.exists());
    git(&f.path, &["config", "filter.a=b.clean", &command])?;
    assert!(f.read().is_err() && !ran.exists());
    Ok(())
}

#[test]
fn a_stopped_read_ends_with_an_error() -> io::Result<()> {
    let f = fixture()?;
    let stopped = read(&f.project, &f.path, None, &AtomicBool::new(true));
    assert_eq!(
        stopped.err().map(|e| e.kind()),
        Some(io::ErrorKind::Interrupted)
    );
    Ok(())
}
