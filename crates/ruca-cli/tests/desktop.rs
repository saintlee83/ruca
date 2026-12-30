//! The running window is played by these tests: they hold the lock and answer.
use ruca_sessions::{
    Uuid,
    desktop::{self, Command, Done, Listed, Pane, Reply},
};
use std::{
    fs, io,
    path::Path,
    process::{self, Output, Stdio},
    time::Duration,
};

const NOBODY: &str = "00000000-0000-0000-0000-000000000000";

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
        ..Default::default()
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
    let cases: [(&[&str], Command); 8] = [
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
            &["terminal", "switch", "--terminal", NOBODY],
            Command::Switch {
                worktree: work.clone(),
                terminal: id,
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
    let (heard, out) = asked(
        ruca(
            &profile,
            &src,
            &[
                "terminal",
                "split",
                "--terminal",
                NOBODY,
                "--direction",
                "down",
                "--",
                "echo",
                "hello",
            ],
        ),
        &requests,
        Ok(Done {
            terminal: Some(id),
            ..Default::default()
        }),
    );
    assert_eq!(
        heard,
        Command::Split {
            worktree: ruca_workspace::canonical_path(&folder)?,
            terminal: id,
            down: true,
            title: None,
            argv: vec!["echo".into(), "hello".into()]
        }
    );
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), NOBODY);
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
    let cases: [(&[&str], &str); 14] = [
        (&["file", "open", "a"], "not running"),
        (&["terminal", "send", "--text", "x"], "not running"),
        (&["terminal", "send", "--text", ""], "--text"),
        (&["terminal", "send"], "--text"),
        (&["terminal", "close", "--all"], "--worktree"),
        (&["terminal", "create", "--", "x"], "not running"),
        (&["terminal", "create", "x"], "unexpected argument"),
        (&["terminal", "list"], "not running"),
        (&["terminal", "wait", "--terminal", NOBODY], "--exit"),
        (&["terminal", "read", "--terminal", NOBODY], "no terminal"),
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

#[test]
fn a_command_goes_to_the_window_word_by_word_and_its_id_comes_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let folder = root.path().join("work");
    fs::create_dir(&folder)?;
    let work = ruca_workspace::Store::new(profile.clone())
        .add(&folder)?
        .path;
    let (requests, lock) = desktop::prepare(&profile)?;
    lock.lock()?;
    let id = Uuid::new_v4();
    let words = ["npm", "run", "a b; $HOME", "--title", ""];
    let mut args = vec!["terminal", "create", "--title", "Dev server", "--"];
    args.extend(words);
    let reply = Ok(Done {
        message: "Started.".into(),
        terminal: Some(id),
        ..Default::default()
    });
    let (heard, output) = asked(ruca(&profile, &folder, &args), &requests, reply);
    let expected = Command::Create {
        worktree: work,
        title: Some("Dev server".into()),
        argv: words.map(Into::into).into(),
    };
    assert_eq!(heard, expected);
    assert_eq!(String::from_utf8_lossy(&output.stdout), format!("{id}\n"));
    // A folder of no project is refused before the window hears of it.
    let other = root.path().join("other");
    fs::create_dir(&other)?;
    let refused = ruca(&profile, &other, &["terminal", "create"]).output()?;
    assert_eq!(refused.status.code(), Some(1));
    assert!(!desktop::waiting(&requests));
    Ok(())
}

/// A record of a terminal that nothing runs in, for the test to play its worker.
fn recorded(profile: &Path, cwd: &Path) -> io::Result<(Uuid, rusqlite::Connection)> {
    let sessions = ruca_sessions::Store::at(profile)?;
    assert!(sessions.start(cwd, &["npm".into()], cwd).is_err());
    let id = sessions.list()?[0].id;
    let file = profile.join(format!("sessions/{id}/session.sqlite3"));
    let db = rusqlite::Connection::open(file).map_err(io::Error::other)?;
    Ok((id, db))
}

#[test]
fn what_a_terminal_printed_comes_without_control_sequences() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let folder = root.path().join("work");
    fs::create_dir(&folder)?;
    ruca_workspace::Store::new(profile.clone()).add(&folder)?;
    let (id, db) = recorded(&profile, &folder)?;
    let named = id.to_string();
    // The saved screen is still empty, as if the worker was a moment behind.
    let mut output = b"gone\r\n".to_vec();
    output.extend(b"x\r\n".repeat(30));
    output.extend(
        b"one\r\n\x1b[31mtwo\x1b[0m\x1b]0;evil\x07\r\n\x1b]52;c;eA==\x07thr\xc2\x9b2Jee\x07\r\n",
    );
    db.execute(
        "INSERT INTO output VALUES(?,?)",
        (output.len() as i64, &output[..]),
    )
    .map_err(io::Error::other)?;
    let set = |sql: &str| db.execute(sql, []).map_err(io::Error::other);
    set("UPDATE session SET state='exited',code=3,error=NULL")?;
    let call = |args: &[&str]| ruca(&profile, &folder, args).output();
    let read = call(&["terminal", "read", "--terminal", &named, "--lines", "2"])?;
    let read = String::from_utf8(read.stdout).unwrap();
    assert!(read.starts_with("two\nthr"), "{read:?}");
    assert!(
        !read.chars().any(|c| c.is_control() && c != '\n'),
        "{read:?}"
    );

    let ended = call(&["terminal", "wait", "--terminal", &named, "--exit"])?;
    assert_eq!(String::from_utf8_lossy(&ended.stdout), "3\n");
    let shown = call(&["terminal", "wait", "--terminal", &named, "--text", "tw"])?;
    assert_eq!(String::from_utf8_lossy(&shown.stdout), "two\n");
    // Neither what never came nor what had scrolled away before.
    for text in ["four", "gone"] {
        let never = call(&["terminal", "wait", "--terminal", &named, "--text", text])?;
        assert_eq!(never.status.code(), Some(1));
        let said = String::from_utf8_lossy(&never.stderr);
        assert!(said.contains("exited 3"), "{said}");
    }

    // It runs while its worker holds the lock.
    set("UPDATE session SET state='running',code=NULL")?;
    let lock = fs::File::options()
        .write(true)
        .open(profile.join(format!("sessions/{id}/owner.lock")))?;
    lock.lock()?;
    let wait = ["terminal", "wait", "--terminal", &named, "--timeout", "1"];
    for (last, why) in [
        (&["--exit"][..], "still runs"),
        (&["--text", "four"], "did not appear"),
    ] {
        let up = call(&[&wait[..], last].concat())?;
        assert_eq!(up.status.code(), Some(124), "{up:?}");
        let said = String::from_utf8_lossy(&up.stderr);
        assert!(said.contains(why), "{said}");
    }

    // One whose record is damaged does not hide the others.
    let (damaged, open) = recorded(&profile, &folder)?;
    assert_ne!(damaged, id);
    drop(open);
    let file = profile.join(format!("sessions/{damaged}/session.sqlite3"));
    fs::write(file, "no database")?;
    // A program names its tab as it likes.
    let (requests, owner) = desktop::prepare(&profile)?;
    owner.lock()?;
    let reply = Ok(Done {
        terminals: vec![
            Listed {
                id,
                title: Some("a\u{1b}[2J\u{202e}\u{9b}2Jb\tc".into()),
            },
            Listed {
                id: Uuid::nil(),
                title: None,
            },
            Listed {
                id: damaged,
                title: Some("Server".into()),
            },
        ],
        ..Default::default()
    });
    let list = ruca(&profile, &folder, &["terminal", "list"]);
    let (_, listed) = asked(list, &requests, reply);
    let listed = String::from_utf8(listed.stdout).unwrap();
    assert_eq!(
        listed.lines().count(),
        2,
        "one whose record is gone is left out"
    );
    assert!(
        listed.starts_with(&format!("{id}\trunning\tnpm\ta")),
        "{listed:?}"
    );
    assert!(listed.lines().all(|line| line.split('\t').count() == 5));
    assert!(listed.contains(&format!("{damaged}\tunreadable\t\tServer\t")));
    assert!(
        !listed.contains(['\u{1b}', '\u{9b}', '\u{202e}']),
        "{listed:?}"
    );
    Ok(())
}

#[test]
fn orchestration_send_only_proposes_plain_text_to_the_running_profile() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let profile = dir.path().join("profile");
    let other = dir.path().join("other");
    let (requests, lock) = desktop::prepare(&profile)?;
    lock.lock()?;
    let to = Uuid::new_v4();
    let address = to.to_string();
    let text = "Review the result\nLeave this verbatim: @notes and $(printf none)";
    let args = [
        "orchestration",
        "send",
        "--to",
        &address,
        "--message",
        text,
        "--json",
    ];
    let (got, out) = asked(
        ruca(&profile, dir.path(), &args),
        &requests,
        done("Submitted for review."),
    );
    assert_eq!(
        got,
        Command::ProposeDraft {
            to,
            message: text.into()
        }
    );
    assert!(out.status.success(), "{out:?}");
    let json: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(json["result"]["draft"]["reviewRequested"], true, "{json}");
    assert!(!String::from_utf8_lossy(&out.stdout).contains("printf"));
    assert!(!ruca(&other, dir.path(), &args).output()?.status.success());
    assert!(desktop::accept(&requests).is_none());
    for text in ["", "  ", "hidden\u{1b}", "a\rb"] {
        let bad = ["orchestration", "send", "--to", &address, "--message", text];
        assert!(!ruca(&profile, dir.path(), &bad).output()?.status.success());
        assert!(desktop::accept(&requests).is_none());
    }
    Ok(())
}
