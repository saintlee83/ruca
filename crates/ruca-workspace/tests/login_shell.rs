//! A program of its own, because it sets what every Git of a process gets.
#![cfg(unix)]
use ruca_workspace::{
    ProjectKind, Store,
    accounts::gh_sign_in::use_in_window,
    formatter::Formatter,
    git_program,
    index::remote::{Online, Operation, transfer, transfer_online},
    set_git_ssh_agent,
};
use std::{
    ffi::OsString,
    fs, io,
    os::unix::fs::symlink,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

#[path = "../../ruca-sessions/tests/fixtures/program.rs"]
mod program;

static SLOW: AtomicBool = AtomicBool::new(false);

/// As the window's: it returns once the login shell was read.
fn read(name: &str) -> Option<OsString> {
    while SLOW.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(5));
    }
    set_git_ssh_agent(Some("/shell/agent".into()));
    (name == "RUSTUP_HOME").then(|| "/shell/rustup".into())
}

#[test]
fn a_fetch_waits_for_the_ssh_agent_of_the_login_shell() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    // SAFETY: this is the only test of the program, and nothing else reads the environment now.
    unsafe {
        std::env::set_var("GIT_CONFIG_GLOBAL", root.path().join("user"));
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        std::env::set_var("RUCA_HOME", root.path().join("profile"));
        std::env::set_var("HOME", root.path());
        std::env::set_var("SSH_AUTH_SOCK", "/own/agent");
        std::env::remove_var("RUSTUP_HOME");
    }
    let repo = root.path().join("repo");
    fs::create_dir(&repo)?;
    let git = |args: &[&str]| -> io::Result<()> {
        assert!(
            git_program(&repo)
                .arg("-C")
                .arg(&repo)
                .args(args)
                .status()?
                .success()
        );
        Ok(())
    };
    git(&["init", "-q", "-b", "main"])?;
    git(&["remote", "add", "origin", "ssh://git@example.invalid/a.git"])?;
    // In the place of `ssh`: it says which agent it has, and reaches nobody.
    let said = root.path().join("said");
    let ssh = format!("printf %s \"$SSH_AUTH_SOCK\" >'{}'; false", said.display());
    git(&["config", "ssh.variant", "ssh"])?;
    git(&["config", "core.sshCommand", &ssh])?;
    let fetch = || -> io::Result<String> {
        assert!(transfer(&repo, Operation::Fetch, None, None).is_err());
        fs::read_to_string(&said)
    };
    assert_eq!(fetch()?, "/own/agent");
    use_in_window(read);
    assert_eq!(fetch()?, "/shell/agent");

    // `rustup` looks where the profile has put the toolchains.
    let rustup = root.path().join("rustup");
    let toolchain = root.path().join("toolchain-rustfmt");
    let script = format!(
        "#!/bin/sh\n[ \"$RUSTUP_HOME\" = /shell/rustup ] && echo '{}'\n",
        toolchain.display()
    );
    for (path, text) in [(&rustup, &*script), (&toolchain, "")] {
        fs::write(path, text)?;
        program::executable(path)?;
    }
    Command::new(&rustup).stdin(Stdio::null()).output()?;
    let link = root.path().join("rustfmt");
    symlink(&rustup, &link)?;
    let chosen = Formatter::selected(&link, vec![], vec!["*.rs".into()])?;
    assert_eq!(chosen.program, toolchain.canonicalize()?);

    // What waits for a shell that takes its time can be stopped at once, and asks nobody then.
    fs::remove_file(&said)?;
    SLOW.store(true, Ordering::Relaxed);
    let online = Online::default();
    let stopped = thread::scope(|scope| {
        let fetch = || transfer_online(&repo, Operation::Fetch, None, None, Some(&online));
        let fetch = scope.spawn(fetch);
        while online.work().is_none() {
            assert!(!fetch.is_finished());
            thread::sleep(Duration::from_millis(5));
        }
        online.stop();
        fetch.join().unwrap()
    });
    let error = stopped.err().expect("it was stopped");
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    let (store, target) = (
        Store::new(root.path().join("profile")),
        root.path().join("new"),
    );
    let stop = AtomicBool::new(false);
    let source = Some("ssh://git@example.invalid/a.git");
    let stopped = thread::scope(|scope| {
        let clone = || store.provision_until(&target, ProjectKind::Git, source, &stop);
        let clone = scope.spawn(clone);
        thread::sleep(Duration::from_millis(300));
        assert!(!clone.is_finished(), "it waits for the shell");
        stop.store(true, Ordering::Relaxed);
        clone.join().unwrap()
    });
    let error = stopped.expect_err("it was stopped").to_string();
    assert!(error.contains("Interrupted"), "{error}");
    assert!(!said.exists() && !target.exists());
    SLOW.store(false, Ordering::Relaxed);
    Ok(())
}
