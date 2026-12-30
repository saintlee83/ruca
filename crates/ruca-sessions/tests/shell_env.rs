//! A scripted Claude reports what it got from a scripted login shell through the real worker.
#![cfg(unix)]
use ruca_sessions::{
    Store,
    chat::{
        Provider,
        schedule::{
            Options, Precheck,
            local::{Save, Target, Timing},
        },
        shell_env::{self, Status},
    },
};
use std::{
    env, fs, io,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

#[path = "fixtures/program.rs"]
mod program;

const SECRET: &str = "do-not-store-this";

#[test]
fn a_turn_gets_the_chosen_variables_and_nothing_keeps_their_values() -> io::Result<()> {
    if env::var_os("RUCA_SHELL_ENV_FIXTURE").is_some() {
        return exercise();
    }
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    for (name, text) in [
        (
            "claude",
            r#"#!/bin/sh
/bin/cat > /dev/null
{ echo "token=$API_TOKEN other=$OTHER_TOKEN lang=$LANG sock=$SSH_AUTH_SOCK profile=$RUCA_HOME"
/usr/bin/env | /usr/bin/grep -c RUCA_CHAT_SHELL_; } > got
echo '{"type":"result","subtype":"success","is_error":false,"session_id":"11111111-1111-4111-8111-111111111111","result":"ok"}'
"#
            .to_owned(),
        ),
        // It knows its session only in the database that the variable names.
        (
            "opencode2",
            r#"#!/bin/sh
[ "$OTHER_TOKEN" = other ] || exit 1
if [ "$1" = api ]; then echo '{"data":{"id":"ses_df3f4eacdffeClPVXyHyCfall7"}}'; exit; fi
/bin/cat > /dev/null
/bin/cat recording
"#
            .to_owned(),
        ),
        (
            "shell",
            format!(
                "#!/bin/sh\n. \"$HOME/profile.sh\"\nexport PATH=\"$HOME/shell-bin\" API_TOKEN={SECRET} OTHER_TOKEN=other LANG=ko_KR.UTF-8 SSH_AUTH_SOCK=/agent RUCA_HOME=/elsewhere\neval \"$2\"\n"
            ),
        ),
    ] {
        let path = dir.join(name);
        fs::write(&path, text)?;
        program::executable(&path)?;
    }
    fs::write(dir.join("profile.sh"), "")?;
    let recording = include_str!("fixtures/opencode-run-2.2.7.jsonl");
    fs::write(dir.join("recording"), recording)?;
    // macOS checks a new script before its first run, which can take longer than Ruca waits.
    for name in ["shell", "claude", "opencode2"] {
        Command::new(dir.join(name))
            .args(["-ilc", ":"])
            .env("HOME", &dir)
            .current_dir(&dir)
            .stdin(std::process::Stdio::null())
            .output()?;
    }
    for (name, folder) in [("claude", "own-bin"), ("opencode2", "shell-bin")] {
        fs::create_dir(dir.join(folder))?;
        fs::rename(dir.join(name), dir.join(folder).join(name))?;
    }
    let output = Command::new(env::current_exe()?)
        .env_clear()
        .env("RUCA_SHELL_ENV_FIXTURE", "1")
        .env("HOME", &dir)
        .env("SHELL", dir.join("shell"))
        .env("RUCA_HOME", dir.join("state"))
        .env("PATH", dir.join("own-bin"))
        .current_dir(&dir)
        .args([
            "--exact",
            "a_turn_gets_the_chosen_variables_and_nothing_keeps_their_values",
            "--nocapture",
        ])
        .output()?;
    let said = [output.stdout, output.stderr].concat();
    let said = String::from_utf8_lossy(&said);
    assert!(output.status.success(), "{said}");
    assert!(!said.contains(SECRET));
    Ok(())
}

fn settled() -> Status {
    let until = Instant::now() + Duration::from_secs(90);
    while shell_env::status() == Status::Reading {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(20));
    }
    shell_env::status()
}

fn stored(folder: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        let found = if path.is_dir() {
            stored(&path)?
        } else {
            let bytes = fs::read(&path).unwrap_or_default();
            bytes.windows(SECRET.len()).any(|w| w == SECRET.as_bytes())
        };
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

fn exercise() -> io::Result<()> {
    let dir = env::current_dir()?;
    let state = dir.join("state");
    let store = Store::at(&state)?;
    let chats = store.chats()?;
    let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
    let send = |id| -> io::Result<()> {
        chats.send(id, "hi", worker)?;
        let until = Instant::now() + Duration::from_secs(90);
        loop {
            let all = chats.history(id, None, 1)?;
            match all[0].state.as_str() {
                "completed" => return Ok(()),
                "queued" | "running" => assert!(Instant::now() < until, "{all:?}"),
                _ => panic!("{all:?}"),
            }
            thread::sleep(Duration::from_millis(20));
        }
    };
    let turn = |account: Option<&str>| -> io::Result<String> {
        send(match account {
            Some(name) => chats.create_with_account(&dir, Provider::Claude, Some(name))?,
            None => chats.create(&dir, Provider::Claude)?,
        })?;
        fs::read_to_string(dir.join("got"))
    };
    let home = state.display();
    // As in the host and the command line, which never read the shell.
    assert_eq!(shell_env::variable("OTHER_TOKEN"), None);
    let none = format!("token= other= lang= sock= profile={home}\n0\n");
    shell_env::choose(&["API_TOKEN".into(), "RUCA_HOME".into()]);
    assert_eq!(turn(None)?, none);
    assert!(Provider::OpenCode.executable().is_err());

    // The agent that only the shell's PATH has, and the turn, wait for the reading that has
    // just started.
    fs::rename(dir.join("own-bin/claude"), dir.join("shell-bin/claude"))?;
    shell_env::read(|| {});
    assert!(Provider::OpenCode.executable().is_ok());
    let named = format!("token={SECRET} other= lang=ko_KR.UTF-8 sock=/agent profile={home}\n0\n");
    assert_eq!(turn(None)?, named);
    assert_eq!(settled(), Status::Read);
    // The window signs in with one that names a token, whether or not chats get it.
    assert_eq!(
        shell_env::variable("OTHER_TOKEN").as_deref(),
        Some("other".as_ref())
    );
    assert_eq!(shell_env::variable("NOT_SET"), None);
    // Whoever looks where the agents look sees only what they get.
    assert_eq!(
        shell_env::lent("API_TOKEN").as_deref(),
        Some(SECRET.as_ref())
    );
    assert_eq!(shell_env::lent("OTHER_TOKEN"), None);
    chats.add_account(Provider::Claude, "work", None)?;
    let own = turn(Some("work"))?;
    assert!(own.starts_with("token= other= lang=ko_KR.UTF-8 sock= "));

    // A profile that breaks later leaves what was read, and the next turn has the new choice.
    fs::write(dir.join("profile.sh"), "exit 1")?;
    shell_env::choose(&["OTHER_TOKEN".into()]);
    shell_env::read(|| {});
    assert!(matches!(settled(), Status::Failed(_)));
    let other = format!("token= other=other lang=ko_KR.UTF-8 sock=/agent profile={home}\n0\n");
    assert_eq!(turn(None)?, other);

    // The second message looks the session up first.
    let id = chats.create(&dir, Provider::OpenCode)?;
    send(id)?;
    send(id)?;

    // A program in a terminal gets the PATH and nothing else.
    let script = "echo $PATH $OTHER_TOKEN > got.tmp; /bin/mv got.tmp terminal";
    store.start(
        &dir,
        &["/bin/sh".into(), "-c".into(), script.into()],
        worker,
    )?;
    let until = Instant::now() + Duration::from_secs(90);
    while !dir.join("terminal").exists() {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(20));
    }
    let path = format!("{0}/shell-bin:{0}/own-bin\n", dir.display());
    // A build of everything has `ruca` beside the worker, whose folder then comes last.
    let given = |name: &str| -> io::Result<String> {
        let own = format!(":{}/bin", state.display());
        Ok(fs::read_to_string(dir.join(name))?.replace(&own, ""))
    };
    assert_eq!(given("terminal")?, path);

    // The check before an automation finds the user's commands too, and gets nothing private.
    let script = "echo $PATH $LANG $OTHER_TOKEN > check.tmp; /bin/mv check.tmp check; exit 1";
    let job = chats.save_schedule(
        Save::Create { enabled: true },
        Target::Workspace {
            cwd: &dir,
            provider: Provider::Claude,
        },
        "Audit",
        "Audit",
        Timing::Interval(3600),
        Some(Options {
            precheck: Some(Precheck {
                command: script.into(),
                timeout_seconds: 60,
            }),
            ..Default::default()
        }),
    )?;
    let due = |id: ruca_sessions::Uuid| {
        rusqlite::Connection::open(state.join("sessions/chats.sqlite3"))
            .and_then(|db| {
                let due = "UPDATE bot_schedules SET next_ms=1000 WHERE id=?";
                db.execute(due, [id.to_string()])
            })
            .map_err(io::Error::other)
    };
    due(job.id)?;
    chats.dispatch_due(worker)?;
    let until = Instant::now() + Duration::from_secs(90);
    while !dir.join("check").exists() {
        assert!(Instant::now() < until, "the check did not run");
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        given("check")?,
        format!("{} ko_KR.UTF-8\n", path.trim_end())
    );

    // Its terminal has nothing between it and the agent, which gets what a turn's does.
    ruca_sessions::agent_report::set_script(&state, true)?;
    let script = "#!/bin/sh\necho \"token=$API_TOKEN other=$OTHER_TOKEN lang=$LANG sock=$SSH_AUTH_SOCK profile=$RUCA_HOME\" > open.tmp; /bin/mv open.tmp open\n";
    fs::write(dir.join("shell-bin/claude"), script)?;
    shell_env::choose(&["API_TOKEN".into(), "RUCA_HOME".into()]);
    let job = chats.save_schedule(
        Save::Create { enabled: true },
        Target::Workspace {
            cwd: &dir,
            provider: Provider::Claude,
        },
        "Open",
        "Open",
        Timing::Interval(3600),
        Some(Options {
            terminal: true,
            ..Default::default()
        }),
    )?;
    due(job.id)?;
    chats.dispatch_due(worker)?;
    let until = Instant::now() + Duration::from_secs(90);
    while !dir.join("open").exists() {
        assert!(Instant::now() < until, "the terminal did not open");
        thread::sleep(Duration::from_millis(20));
    }
    let named = named.trim_end_matches("0\n");
    assert_eq!(fs::read_to_string(dir.join("open"))?, named);
    assert!(!stored(&state)?);
    Ok(())
}

#[test]
fn a_login_shell_that_says_nothing_leaves_the_usual_folders() -> io::Result<()> {
    if env::var_os("RUCA_SHELL_FALLBACK_FIXTURE").is_some() {
        return without_a_shell();
    }
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    fs::create_dir_all(dir.join(".local/bin"))?;
    let shell = r#"#!/bin/sh
[ -e "$HOME/works" ] || exit 1
export PATH="$HOME/shell-bin" SSH_AUTH_SOCK=/agent
eval "$2"
"#;
    for (path, text) in [
        (dir.join("shell"), shell),
        (dir.join(".local/bin/opencode2"), "#!/bin/sh\n"),
    ] {
        fs::write(&path, text)?;
        program::executable(&path)?;
        // As above, for macOS.
        Command::new(&path).env("HOME", &dir).output()?;
    }
    let output = Command::new(env::current_exe()?)
        .env_clear()
        .env("RUCA_SHELL_FALLBACK_FIXTURE", "1")
        .env("HOME", &dir)
        .env("SHELL", dir.join("shell"))
        .env("RUCA_HOME", dir.join("state"))
        .env("PATH", "bin::/own-bin:/usr/bin")
        .current_dir(&dir)
        .args([
            "--exact",
            "a_login_shell_that_says_nothing_leaves_the_usual_folders",
            "--nocapture",
        ])
        .output()?;
    let said = [output.stdout, output.stderr].concat();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&said)
    );
    Ok(())
}

fn without_a_shell() -> io::Result<()> {
    let dir = env::current_dir()?;
    let path = || -> Vec<_> {
        let search = ruca_terminal::agents::search_path().unwrap();
        env::split_paths(&search).collect()
    };
    let agent = || {
        let git = ruca_workspace::git_program(&dir);
        let mut set = git.get_envs().filter(|(name, _)| *name == "SSH_AUTH_SOCK");
        set.find_map(|(_, value)| value.map(ToOwned::to_owned))
    };
    assert!(Provider::OpenCode.executable().is_err());
    // It waits for the reading, whose failure adds the folder.
    shell_env::read(|| {});
    assert!(Provider::OpenCode.executable().is_ok());
    assert!(matches!(settled(), Status::Failed(_)));
    assert!(shell_env::take_fresh());
    let usual = path();
    // The system's come first, and none that depends on where a program runs.
    assert_eq!(usual[..2], [Path::new("/own-bin"), Path::new("/usr/bin")]);
    for folder in ["/opt/homebrew/bin", "/usr/local/bin"].map(Path::new) {
        assert!(usual.iter().any(|dir| dir == folder), "{usual:?}");
    }
    assert!(usual.contains(&dir.join(".local/bin")));
    assert!(usual.iter().all(|dir| dir.is_absolute()));
    assert_eq!(agent(), None);

    // What the shell says takes the place of that, and stays when it fails later.
    let own = [dir.join("shell-bin"), "/own-bin".into(), "/usr/bin".into()];
    fs::write(dir.join("works"), "")?;
    shell_env::read(|| {});
    assert_eq!(settled(), Status::Read);
    assert_eq!(path(), own);
    assert_eq!(agent().as_deref(), Some("/agent".as_ref()));
    fs::remove_file(dir.join("works"))?;
    shell_env::read(|| {});
    assert!(matches!(settled(), Status::Failed(_)));
    assert_eq!(path(), own);
    assert_eq!(agent().as_deref(), Some("/agent".as_ref()));
    Ok(())
}

/// Exercise the real worker with a synthetic shell in a disposable profile.
/// The script deliberately prints the supplied value like a verbose build.
#[test]
fn project_shell_masks_its_output_before_the_journal_and_declines_paired_control() -> io::Result<()>
{
    const FIXTURE: &str = "RUCA_PROJECT_SHELL_FIXTURE";
    let dir = env::current_dir()?;
    if env::var_os(FIXTURE).as_deref() == Some(dir.as_os_str()) {
        let profile = dir.join("state");
        let store = Store::at(&profile)?;
        let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
        let terminal =
            store.start_project_shell(&dir, &[("SAMPLE_TOKEN".into(), SECRET.into())], worker)?;
        if let Err(e) = terminal.wait_stopped(Instant::now() + Duration::from_secs(30)) {
            terminal.stop()?;
            return Err(e);
        }
        assert_eq!(terminal.info()?.exit_code, Some(0));
        let text = ruca_sessions::plain_transcript(&terminal.transcript()?);
        assert!(text.contains("received [hidden]"));
        assert!(!text.contains(SECRET));
        let root = ruca_sessions::control::open_directory(&dir)?;
        assert_eq!(terminal.launch_directory_matches(&root)?, Some(false));
        drop(terminal);
        drop(store);
        assert!(!stored(&profile)?);
        return Ok(());
    }
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let shell = root.join("project-fixture");
    fs::write(
        &shell,
        "#!/bin/sh\nprintf 'received %s\\n' \"$SAMPLE_TOKEN\"\n",
    )?;
    program::executable(&shell)?;
    let output = Command::new(env::current_exe()?)
        .env_clear()
        .env(FIXTURE, &root)
        .env("HOME", &root)
        .env("SHELL", &shell)
        .env("RUCA_HOME", root.join("state"))
        .env("PATH", "/usr/bin:/bin")
        .current_dir(&root)
        .args([
            "--exact",
            "project_shell_masks_its_output_before_the_journal_and_declines_paired_control",
            "--nocapture",
        ])
        .output()?;
    let combined = [output.stdout, output.stderr].concat();
    let text = String::from_utf8_lossy(&combined);
    assert!(!text.contains(SECRET));
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}"
    );
    Ok(())
}
