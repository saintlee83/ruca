//! A scripted Claude reports what it got from a scripted login shell through the real worker.
#![cfg(unix)]
use ruca_sessions::{
    Store,
    chat::{
        Provider,
        shell_env::{self, Status},
    },
};
use std::{
    env, fs, io,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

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
        (
            "shell",
            format!(
                "#!/bin/sh\n. \"$HOME/profile.sh\"\nexport API_TOKEN={SECRET} OTHER_TOKEN=other LANG=ko_KR.UTF-8 SSH_AUTH_SOCK=/agent RUCA_HOME=/elsewhere\neval \"$2\"\n"
            ),
        ),
    ] {
        let path = dir.join(name);
        fs::write(&path, text)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    }
    fs::write(dir.join("profile.sh"), "")?;
    // macOS checks a new script before its first run, which can take longer than Ruca waits.
    for name in ["shell", "claude"] {
        Command::new(dir.join(name))
            .args(["-ilc", ":"])
            .env("HOME", &dir)
            .current_dir(&dir)
            .stdin(std::process::Stdio::null())
            .output()?;
    }
    let output = Command::new(env::current_exe()?)
        .env_clear()
        .env("RUCA_SHELL_ENV_FIXTURE", "1")
        .env("HOME", &dir)
        .env("SHELL", dir.join("shell"))
        .env("RUCA_HOME", dir.join("state"))
        .env("PATH", &dir)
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
    let turn = |account: Option<&str>| -> io::Result<String> {
        let id = match account {
            Some(name) => chats.create_with_account(&dir, Provider::Claude, Some(name))?,
            None => chats.create(&dir, Provider::Claude)?,
        };
        chats.send(id, "hi", worker)?;
        let until = Instant::now() + Duration::from_secs(90);
        loop {
            let all = chats.history(id, None, 1)?;
            match all[0].state.as_str() {
                "completed" => break,
                "queued" | "running" => assert!(Instant::now() < until, "{all:?}"),
                _ => panic!("{all:?}"),
            }
            thread::sleep(Duration::from_millis(20));
        }
        fs::read_to_string(dir.join("got"))
    };
    let home = state.display();
    // As in the host and the command line, which never read the shell.
    let none = format!("token= other= lang= sock= profile={home}\n0\n");
    shell_env::choose(&["API_TOKEN".into(), "RUCA_HOME".into()]);
    assert_eq!(turn(None)?, none);

    // The turn waits for the reading that has just started.
    shell_env::read();
    let named = format!("token={SECRET} other= lang=ko_KR.UTF-8 sock=/agent profile={home}\n0\n");
    assert_eq!(turn(None)?, named);
    assert_eq!(settled(), Status::Read);
    chats.add_account(Provider::Claude, "work", None)?;
    let own = turn(Some("work"))?;
    assert!(own.starts_with("token= other= lang=ko_KR.UTF-8 sock= "));

    // A profile that breaks later leaves what was read, and the next turn has the new choice.
    fs::write(dir.join("profile.sh"), "exit 1")?;
    shell_env::choose(&["OTHER_TOKEN".into()]);
    shell_env::read();
    assert!(matches!(settled(), Status::Failed(_)));
    let other = format!("token= other=other lang=ko_KR.UTF-8 sock=/agent profile={home}\n0\n");
    assert_eq!(turn(None)?, other);
    assert!(!stored(&state)?);
    Ok(())
}
