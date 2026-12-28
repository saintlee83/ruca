//! A program of its own, because it gives Git another configuration of the user.
use ruca_workspace::{
    commit_staged,
    comparison::{
        file::status,
        numstat::{Against, Counted, changed as changed_lines},
    },
    stage_paths,
};
use std::{
    fs, io,
    path::Path,
    process::Command,
    time::{Duration, SystemTime},
};

fn git(path: &Path, args: &[&str]) {
    let who = ["-c", "user.name=Test", "-c", "user.email=t@example.invalid"];
    let mut git = Command::new("git");
    let done = git.arg("-C").arg(path).args(who).args(args).output();
    let done = done.unwrap();
    assert!(done.status.success(), "{args:?}: {done:?}");
}

#[test]
fn a_filter_of_the_user_s_own_works_and_the_repository_cannot_put_another_in_its_place()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    // SAFETY: this is the only test of the program, and nothing else reads the environment now.
    unsafe {
        std::env::set_var("GIT_CONFIG_GLOBAL", root.path().join("user"));
        // The computer may have the real Git LFS set up for everybody, as GitHub's runners do.
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
    }
    let repo = root.path().join("repo");
    fs::create_dir(&repo)?;
    let set = |scope: &str, name: &str, value: &str| {
        let name = format!("filter.{name}");
        git(&repo, &["config", scope, &name, value]);
    };
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "--global", "user.name", "Test"]);
    git(
        &repo,
        &["config", "--global", "user.email", "t@example.invalid"],
    );
    set("--global", "mine.clean", "tr a-z A-Z");
    set("--global", "mine.required", "true");
    set("--local", "own.clean", "tr a-z A-Z");
    let attributes = "*.mine filter=mine\n*.own filter=own\n";
    fs::write(repo.join(".gitattributes"), attributes)?;
    let write = || -> io::Result<()> {
        fs::write(repo.join("a.mine"), "text\n")?;
        fs::write(repo.join("a.own"), "text\n")
    };
    write()?;
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "first"]);
    let changed = || -> io::Result<Vec<String>> {
        // Written again, so that Git compares what is in them.
        write()?;
        let listed = status(&repo)?.text;
        Ok(listed
            .split_terminator('\0')
            .skip(1)
            .map(str::to_owned)
            .collect())
    };
    assert_eq!(changed()?, [" M a.own"]);
    let ran = root.path().join("ran");
    let shown = ran.display().to_string().replace('\\', "/");
    set("--local", "mine.clean", &format!("echo >'{shown}'; cat"));
    set("--local", "mine.process", &format!("echo >'{shown}'; cat"));
    // Line totals would count the file too, so there are none.
    let totals = || changed_lines(&repo, &Against::Head, &[], &mut Counted::default());
    assert!(totals()?.is_none());
    // Without a program of the user under that name, none is started.
    assert_eq!(changed()?, [" M a.mine", " M a.own"]);
    git(&repo, &["config", "--unset", "filter.mine.process"]);
    assert_eq!(changed()?, [" M a.own"]);
    assert!(!ran.exists());

    // Git starts it as ever for what is staged, so that no commit goes without the filter.
    git(&repo, &["config", "--unset", "filter.mine.clean"]);
    // Otherwise Git compares a file that is as new as its index again.
    let earlier = SystemTime::now() - Duration::from_secs(60);
    let file = fs::File::options().write(true).open(repo.join("a.own"))?;
    file.set_modified(earlier)?;
    stage_paths(&repo, &["a.own".into()], true)?;
    assert_eq!(status(&repo)?.text, "## main\0");
    fs::write(repo.join("a.own"), "more\n")?;
    stage_paths(&repo, &["a.own".into()], true)?;
    commit_staged(&repo, "Second")?;
    let mut stored = Command::new("git");
    stored.arg("-C").arg(&repo);
    let stored = stored.args(["cat-file", "blob", "HEAD:a.own"]).output()?;
    assert_eq!(stored.stdout, b"MORE\n");
    #[cfg(unix)]
    a_local_git_lfs_works(root.path())?;
    #[cfg(unix)]
    a_filter_on_the_path_of_the_login_shell_works(root.path())?;
    Ok(())
}

/// As with Homebrew's `git-lfs` in an app that was started from the Finder.
#[cfg(unix)]
fn a_filter_on_the_path_of_the_login_shell_works(root: &Path) -> io::Result<()> {
    use ruca_workspace::{git_program, set_git_search_path};
    use std::os::unix::fs::PermissionsExt;
    let (repo, bin) = (root.join("shell"), root.join("shell-bin"));
    let planted = repo.join("bin");
    let helper = |dir: &Path, text: &str| -> io::Result<()> {
        let helper = dir.join("ruca-test-helper");
        fs::write(&helper, format!("#!/bin/sh\n{text}\n"))?;
        fs::set_permissions(helper, fs::Permissions::from_mode(0o755))
    };
    for dir in [&repo, &bin, &planted] {
        fs::create_dir(dir)?;
    }
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join(".gitattributes"), "*.up filter=up\n")?;
    fs::write(repo.join("a.up"), "TEXT\n")?;
    git(&repo, &["add", ".gitattributes", "a.up"]);
    git(&repo, &["commit", "-qm", "first"]);
    let set = |name: &str, value| git(&repo, &["config", "--global", name, value]);
    set("filter.up.clean", "ruca-test-helper %f");
    set("filter.up.required", "true");
    let ran = root.join("planted-ran");
    helper(&planted, &format!("echo >'{}'; cat", ran.display()))?;
    helper(&bin, "tr a-z A-Z")?;
    let read = || -> io::Result<String> {
        fs::write(repo.join("a.up"), "text\n")?;
        Ok(status(&repo)?.text)
    };
    assert!(read().is_err());
    let own = std::env::var_os("PATH").unwrap_or_default();
    let with = |first: &[&Path]| {
        let dirs = first.iter().map(|dir| dir.to_path_buf());
        std::env::join_paths(dirs.chain(std::env::split_paths(&own))).unwrap()
    };
    // Git itself is still found where the repository holds every folder, as one at `/` does.
    set_git_search_path(planted.clone().into());
    let version = git_program(&repo).arg("--version").output()?;
    assert!(version.status.success());
    // Neither a folder of the repository nor a relative one counts.
    set_git_search_path(with(&[&planted, Path::new("bin"), Path::new("")]));
    assert!(read().is_err());
    set_git_search_path(with(&[&planted, Path::new("bin"), &bin]));
    assert_eq!(read()?, "## main\0?? bin/ruca-test-helper\0");
    // Nor does one of the checkout that a linked worktree belongs to.
    let linked = root.join("shell-linked");
    let add = ["worktree", "add", "-q", "--no-checkout"];
    git(&repo, &[&add[..], &[linked.to_str().unwrap()]].concat());
    git(&linked, &["reset", "-q"]);
    fs::write(linked.join(".gitattributes"), "*.up filter=up\n")?;
    fs::write(linked.join("a.up"), "text\n")?;
    assert_eq!(status(&linked)?.text, "## shell-linked\0");
    // Nor one of another worktree, here or of the repository that this one belongs to.
    helper(&linked, &format!("echo >'{}'; cat", ran.display()))?;
    set_git_search_path(with(&[&linked]));
    assert!(read().is_err());
    let bare = root.join("shell.git");
    git(root, &["clone", "-q", "--bare", "shell", "shell.git"]);
    // Without it Git writes no file of a filter that is required.
    set("filter.up.smudge", "cat");
    let (one, two) = (root.join("shell-one"), root.join("shell-two"));
    for (path, name) in [(&one, "one"), (&two, "two")] {
        git(
            &bare,
            &["worktree", "add", "-q", "-b", name, path.to_str().unwrap()],
        );
    }
    helper(&two, &format!("echo >'{}'; cat", ran.display()))?;
    set_git_search_path(with(&[&two]));
    fs::write(one.join("a.up"), "text\n")?;
    assert!(status(&one).is_err());
    assert!(!ran.exists());
    // Started from the Finder, Ruca itself is at the top of the disk, and its own PATH can lack Git.
    std::env::set_current_dir("/")?;
    // SAFETY: as above.
    unsafe { std::env::set_var("PATH", &planted) };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(90);
    ruca_workspace::file_snapshots::Snapshots::open(&root.join("profile"), &repo, until)?;
    Ok(())
}

/// As `git lfs install --local` sets it up, with a stand-in for the program on the PATH.
#[cfg(unix)]
fn a_local_git_lfs_works(root: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (repo, bin) = (root.join("local"), root.join("bin"));
    for dir in [&repo, &bin] {
        fs::create_dir(dir)?;
    }
    fs::write(bin.join("git-lfs"), "#!/bin/sh\ntr a-z A-Z\n")?;
    fs::set_permissions(bin.join("git-lfs"), fs::Permissions::from_mode(0o755))?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = [bin].into_iter().chain(std::env::split_paths(&path));
    // SAFETY: as above.
    unsafe { std::env::set_var("PATH", std::env::join_paths(dirs).unwrap()) };
    git(&repo, &["init", "-q", "-b", "main"]);
    git(
        &repo,
        &["config", "filter.lfs.clean", "git-lfs clean -- %f"],
    );
    git(&repo, &["config", "filter.lfs.required", "true"]);
    fs::write(repo.join(".gitattributes"), "*.bin filter=lfs\n")?;
    fs::write(repo.join("a.bin"), "text\n")?;
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "first"]);
    fs::write(repo.join("a.bin"), "text\n")?;
    assert_eq!(status(&repo)?.text, "## main\0");
    fs::write(repo.join("a.bin"), "next\n")?;
    assert_eq!(status(&repo)?.text, "## main\0 M a.bin\0");
    let totals = changed_lines(&repo, &Against::Head, &[], &mut Counted::default())?
        .unwrap()
        .all();
    assert_eq!((totals.added, totals.removed), (1, 1));
    Ok(())
}
