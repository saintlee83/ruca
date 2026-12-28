//! A program of its own, because it sets what every Git of a process gets.
#![cfg(unix)]
use ruca_workspace::{
    accounts::gh_sign_in::use_in_window,
    git_program,
    index::remote::{Operation, transfer},
    set_git_ssh_agent,
};
use std::{ffi::OsString, fs, io};

/// As the window's: it returns once the login shell was read.
fn read(_: &str) -> Option<OsString> {
    set_git_ssh_agent(Some("/shell/agent".into()));
    None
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
    Ok(())
}
