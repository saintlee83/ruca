//! The running window is played by these tests: they hold the lock and answer.
use ruca_sessions::{
    Uuid,
    desktop::{self, Command, Done, Pane, Reply},
};
use std::{
    fs, io,
    path::Path,
    process::{self, Output, Stdio},
    time::Duration,
};

fn ruca(profile: &Path, cwd: &Path, args: &[&str]) -> process::Command {
    let mut command = process::Command::new(env!("CARGO_BIN_EXE_ruca"));
    command
        .env("RUCA_HOME", profile)
        .current_dir(cwd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// Run the command and answer it once. Tells what it asked for.
fn asked(mut command: process::Command, requests: &Path, reply: Reply) -> (Command, Output) {
    let mut child = command.spawn().unwrap();
    let mut heard = None;
    while child.try_wait().unwrap().is_none() {
        if let Some((id, command)) = desktop::accept(requests) {
            assert!(heard.replace(command.unwrap()).is_none(), "asked twice");
            desktop::answer(requests, id, &reply).unwrap();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let output = child.wait_with_output().unwrap();
    let heard = heard.unwrap_or_else(|| panic!("{output:?}"));
    (heard, output)
}

fn done(message: &str) -> Reply {
    Ok(Done {
        message: message.into(),
        terminal: None,
    })
}

#[test]
fn commands_reach_the_window_of_their_profile() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let folder = root.path().join("work");
    fs::create_dir_all(folder.join("src"))?;
    fs::write(folder.join("src/a.rs"), "")?;
    let work = ruca_workspace::Store::new(profile.clone())
        .add(&folder)?
        .path;
    let (requests, lock) = desktop::prepare(&profile)?;
    lock.lock()?;
    let src = folder.join("src");
    let id = Uuid::nil();
    let path = Path::new("src").join("a.rs");
    let cases: [(&[&str], Command); 7] = [
        (
            &["file", "open", "./a.rs", "--line", "3", "--column", "2"],
            Command::OpenFile {
                worktree: work.clone(),
                path: path.clone(),
                line: Some(3),
                column: Some(2),
                focus: false,
            },
        ),
        (
            &["file", "diff", "--path", "src/a.rs", "--staged", "--focus"],
            Command::OpenDiff {
                worktree: work.clone(),
                path,
                staged: true,
                focus: true,
            },
        ),
        (
            &["terminal", "send", "--text", "-n hi", "--enter"],
            Command::Send {
                pane: Pane::ActiveIn(work.clone()),
                text: "-n hi".into(),
                enter: true,
                interrupt: false,
            },
        ),
        (
            &["terminal", "close", "--terminal", &id.to_string(), "--tab"],
            Command::Close {
                pane: Pane::Terminal(id),
                tab: true,
            },
        ),
        (
            &["terminal", "close", "--worktree", "active", "--all"],
            Command::CloseAll { worktree: work },
        ),
        (
            &["terminal", "set-pane-title", "--title", ""],
            Command::SetPaneTitle {
                pane: Pane::ActiveIn(ruca_workspace::canonical_path(&folder)?),
                title: String::new(),
            },
        ),
        // It runs, so nothing is started.
        (&["open"], Command::Show),
    ];
    for (args, expected) in cases {
        let (heard, output) = asked(ruca(&profile, &src, args), &requests, done("Did it."));
        assert_eq!(heard, expected);
        assert!(output.status.success(), "{output:?}");
        let said = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(said.contains("Did it.") || args == ["open"], "{said}");
    }
    let title = ruca(
        &profile,
        &src,
        &["terminal", "set-pane-title", "--title", "x"],
    );
    let (_, output) = asked(title, &requests, Err("No such pane.".into()));
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("No such pane."));
    Ok(())
}

#[test]
fn wrong_use_and_a_closed_app_fail_with_a_reason() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let folder = root.path().join("work");
    fs::create_dir(&folder)?;
    fs::write(folder.join("a"), "")?;
    ruca_workspace::Store::new(profile.clone()).add(&folder)?;
    let cases: [(&[&str], &str); 9] = [
        (&["file", "open", "a"], "not running"),
        (&["terminal", "send", "--text", "x"], "not running"),
        (&["terminal", "send", "--text", ""], "--text"),
        (&["terminal", "send"], "--text"),
        (&["terminal", "close", "--all"], "--worktree"),
        (&["file", "open", "a", "--column", "2"], "--line"),
        (&["file", "open", "a", "--line", "0"], "--line"),
        (&["file", "open", "../other"], "not in the workspace"),
        (&["file", "open", "."], "is a directory"),
    ];
    for (args, reason) in cases {
        let output = ruca(&profile, &folder, args).output()?;
        assert!(!output.status.success(), "{args:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains(reason), "{args:?}: {said}");
    }
    Ok(())
}
