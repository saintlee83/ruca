//! A program of its own, because it gives Git another configuration of the user.
use ruca_workspace::comparison::file::status;
use std::{fs, io, path::Path, process::Command};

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
    unsafe { std::env::set_var("GIT_CONFIG_GLOBAL", root.path().join("user")) };
    let repo = root.path().join("repo");
    fs::create_dir(&repo)?;
    let set = |scope: &str, name: &str, value: &str| {
        let name = format!("filter.{name}");
        git(&repo, &["config", scope, &name, value]);
    };
    git(&repo, &["init", "-q", "-b", "main"]);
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
    // Without a program of the user under that name, none is started.
    assert_eq!(changed()?, [" M a.mine", " M a.own"]);
    git(&repo, &["config", "--unset", "filter.mine.process"]);
    assert_eq!(changed()?, [" M a.own"]);
    assert!(!ran.exists());
    Ok(())
}
