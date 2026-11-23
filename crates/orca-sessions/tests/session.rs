#[cfg(unix)]
mod unix {
    use orca_sessions::{State, Store, Uuid};
    use std::{
        fs,
        path::Path,
        process::Command,
        thread,
        time::{Duration, Instant},
    };

    fn wait(mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready() {
            assert!(Instant::now() < deadline, "session timed out");
            thread::sleep(Duration::from_millis(25))
        }
    }
    #[test]
    fn clients_can_exit_and_reopen_the_same_process_and_transcript() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("profile");
        let binary = Path::new(env!("CARGO_BIN_EXE_orca-session"));
        let command=Command::new(binary).env("ORCA_RUST_HOME",&path).args(["start","--cwd"]).arg(temp.path()).args(["--","/bin/sh","-c",r#"stty -echo; printf 'ready\n'; IFS= read -r line; printf '%s#%s\n' "$1" "$line"; exit 23"#,"sh","literal ; $HOME"]).output().unwrap();
        assert!(
            command.status.success(),
            "{}",
            String::from_utf8_lossy(&command.stderr)
        );
        let id: Uuid = String::from_utf8(command.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let store = Store::at(&path).unwrap();
        let reader = store.open(id).unwrap();
        wait(|| String::from_utf8_lossy(&reader.transcript().unwrap()).contains("ready"));
        assert_eq!(reader.info().unwrap().state, State::Running);
        assert!(reader.screen_since(u64::MAX).unwrap().is_some());
        drop(reader);
        let writer = Command::new(binary)
            .env("ORCA_RUST_HOME", &path)
            .args(["send", &id.to_string(), "after restart", "--enter"])
            .output()
            .unwrap();
        assert!(
            writer.status.success(),
            "{}",
            String::from_utf8_lossy(&writer.stderr)
        );
        let reader = Store::at(&path).unwrap().open(id).unwrap();
        wait(|| reader.info().unwrap().state == State::Exited);
        let info = reader.info().unwrap();
        assert_eq!(info.exit_code, Some(23));
        let transcript = reader.transcript().unwrap();
        assert_eq!(
            reader.output_between(1, 4).unwrap(),
            (1, transcript[1..4].to_owned())
        );
        assert_eq!(store.list().unwrap()[0].id, id);
        assert!(
            String::from_utf8_lossy(&reader.transcript().unwrap())
                .contains("literal ; $HOME#after restart")
        );
        assert!(
            reader
                .screen()
                .unwrap()
                .bytes
                .windows(13)
                .any(|b| b == b"after restart")
        );
    }

    #[test]
    fn stop_waits_for_the_real_shell_to_exit() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("profile");
        let store = Store::at(&profile).unwrap();
        let binary = Path::new(env!("CARGO_BIN_EXE_orca-session"));
        let s = store
            .start(
                tmp.path(),
                &[
                    "/bin/sh".into(),
                    "-c".into(),
                    r#"(trap '' HUP; echo ready > child-ready; sleep 1; echo orphaned > unexpected-output) & echo $$; read ignored"#.into(),
                ],
                binary,
            )
            .unwrap();
        let mut pid = 0;
        wait(|| {
            pid = String::from_utf8_lossy(&s.transcript().unwrap())
                .trim()
                .parse::<i32>()
                .unwrap_or(0);
            pid > 1
        });
        wait(|| tmp.path().join("child-ready").is_file());
        let status = Command::new(binary)
            .env("ORCA_RUST_HOME", &profile)
            .args(["stop", &s.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(s.info().unwrap().state, State::Stopped);
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
        thread::sleep(Duration::from_millis(1200));
        assert!(!tmp.path().join("unexpected-output").exists());
        assert!(!s.transcript().unwrap().is_empty());
    }

    #[test]
    fn rejects_shared_session_directory() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("profile");
        fs::create_dir(&root).unwrap();
        let sessions = root.join("sessions");
        fs::create_dir(&sessions).unwrap();
        fs::set_permissions(&sessions, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(Store::at(&root).is_err());
    }
}

#[cfg(unix)]
#[test]
fn native_chat_turns_resume_provider_thread_across_cli_restarts() {
    use std::{fs, os::unix::fs::PermissionsExt, process::Command};
    let binary = env!("CARGO_BIN_EXE_orca-session");
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let bin = tmp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let codex = bin.join("codex");
    fs::write(&codex,r#"#!/bin/sh
set -eu
msg=$(cat)
tid=014db649-ee55-4971-9bd4-4e8cd2dfcbbd
if [ "$#" = 4 ] && [ "$1" = exec ] && [ "$2" = --json ] && [ "$3" = --skip-git-repo-check ] && [ "$4" = - ]; then
  [ "$msg" = 'What is "$HOME"; literally?' ]
  reply=first
elif [ "$#" = 6 ] && [ "$1" = exec ] && [ "$2" = resume ] && [ "$3" = --json ] && [ "$4" = --skip-git-repo-check ] && [ "$5" = "$tid" ] && [ "$6" = - ]; then
  if [ "$msg" = 'Pause.' ]; then
    trap '' HUP
    : > provider-ready
    sleep 3
    : > uncancelled-provider
    exit 2
  fi
  [ "$msg" = 'Continue.' ]
  reply=second
else
  exit 42
fi
printf '{"type":"thread.started","thread_id":"%s"}\n' "$tid"
printf '{"type":"item.completed","item":{"type":"agent_message","text":"%s"}}\n' "$reply"
printf '{"type":"turn.completed","usage":{}}\n'
"#).unwrap();
    fs::set_permissions(&codex, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let run = |args: &[&str]| {
        let res = Command::new(binary)
            .env("ORCA_RUST_HOME", &profile)
            .env("PATH", &path)
            .current_dir(tmp.path())
            .arg("chat")
            .args(args)
            .output()
            .unwrap();
        assert!(
            res.status.success(),
            "{} {}",
            String::from_utf8_lossy(&res.stderr),
            String::from_utf8_lossy(&res.stdout)
        );
        String::from_utf8(res.stdout).unwrap()
    };
    let chat = run(&["new", "--provider", "codex"]);
    for prompt in [r#"What is "$HOME"; literally?"#, "Continue."] {
        run(&["send", chat.trim(), "--prompt", prompt, "--wait"]);
    }
    let turns: serde_json::Value = serde_json::from_str(&run(&["history", chat.trim()])).unwrap();
    assert_eq!(turns.as_array().unwrap().len(), 2);
    assert_eq!(turns[0]["answer"], "first");
    assert_eq!(turns[1]["answer"], "second");
    assert_eq!(turns[1]["state"], "completed");
    run(&["send", chat.trim(), "--prompt", "Pause."]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !tmp.path().join("provider-ready").is_file() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    let duplicate = Command::new(binary)
        .env("ORCA_RUST_HOME", &profile)
        .env("PATH", &path)
        .args(["chat", "send", chat.trim(), "--prompt", "Other"])
        .output()
        .unwrap();
    assert!(!duplicate.status.success());
    assert!(String::from_utf8_lossy(&duplicate.stderr).contains("running turn"));
    run(&["cancel", chat.trim()]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let turns: serde_json::Value =
            serde_json::from_str(&run(&["history", chat.trim()])).unwrap();
        if turns[2]["state"] == "interrupted" {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert!(!tmp.path().join("uncancelled-provider").exists());
}

#[cfg(unix)]
#[test]
fn reusable_bot_task_runs_in_workspace_with_claude_and_can_be_continued() {
    use serde_json::Value;
    use std::{fs, os::unix::fs::PermissionsExt, process::Command};
    let binary = env!("CARGO_BIN_EXE_orca-session");
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let agent = bin.join("claude");
    fs::write(&agent,r#"#!/bin/sh
set -eu
prompt=$(cat)
tid=b5252e3e-5c3c-47a0-b154-142650a05e12
[ "$1" = --print ] && [ "$2" = --output-format ] && [ "$3" = json ]
[ -f workspace-marker ]
if [ "$#" = 3 ]; then
 case "$prompt" in *'Your name is Test Bot.'*'Summarize the workspace.'*'Review "$HOME"; literally.'*) ;; *) exit 42 ;; esac
 result=initial
elif [ "$#" = 5 ] && [ "$4" = --resume ] && [ "$5" = "$tid" ]; then
 if [ "$prompt" = fail ]; then
  printf '{"type":"result","subtype":"error_during_execution","is_error":true,"result":"provider diagnostic"}\n'
  exit 1
 fi
 [ "$prompt" = 'Continue.' ]
 result=continued
else
 exit 44
fi
printf '{"type":"result","subtype":"success","is_error":false,"session_id":"%s","result":"%s"}\n' "$tid" "$result"
"#).unwrap();
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(tmp.path().join("workspace-marker"), "").unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let run = |args: &[&str], ok: bool| {
        let r = Command::new(binary)
            .env("ORCA_RUST_HOME", tmp.path().join("profile"))
            .env("PATH", &path)
            .current_dir(tmp.path())
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            r.status.success(),
            ok,
            "{args:?}: {} {}",
            String::from_utf8_lossy(&r.stderr),
            String::from_utf8_lossy(&r.stdout)
        );
        String::from_utf8(r.stdout).unwrap()
    };
    let bot = run(
        &[
            "bot",
            "register",
            "--name",
            "Test Bot",
            "--purpose",
            "Summarize the workspace.",
            "--provider",
            "claude",
        ],
        true,
    );
    let bot = bot.trim();
    let prompt = r#"Review "$HOME"; literally."#;
    run(
        &[
            "bot",
            "save-prompt",
            bot,
            "--name",
            "review",
            "--prompt",
            prompt,
        ],
        true,
    );
    assert!(run(&["bot", "prompts", bot], true).contains("review"));
    let r: Value = serde_json::from_str(&run(
        &["bot", "run", bot, "--saved", "review", "--wait"],
        true,
    ))
    .unwrap();
    assert_eq!(r["turn"]["answer"], "initial");
    assert_eq!(r["turn"]["prompt"], prompt);
    let chat = r["chat"].as_str().unwrap();
    let r: Value = serde_json::from_str(&run(
        &["chat", "send", chat, "--prompt", "Continue.", "--wait"],
        true,
    ))
    .unwrap();
    assert_eq!(r["answer"], "continued");
    let r: Value = serde_json::from_str(&run(
        &["chat", "send", chat, "--prompt", "fail", "--wait"],
        false,
    ))
    .unwrap();
    assert_eq!(r["state"], "failed");
    assert!(r["error"].as_str().unwrap().contains("provider diagnostic"));
    let work: Value = serde_json::from_str(&run(&["bot", "work", bot], true)).unwrap();
    assert_eq!(work[0]["chat"], chat);
    assert_eq!(work[0]["state"], "failed");
    let schedule = run(
        &[
            "bot",
            "schedule",
            bot,
            "--saved",
            "review",
            "--every-seconds",
            "3600",
            "--start-now",
        ],
        true,
    );
    run(
        &[
            "bot",
            "save-prompt",
            bot,
            "--name",
            "review",
            "--prompt",
            "modified after scheduling",
        ],
        true,
    );
    let batches = std::thread::scope(|scope| {
        let first = scope.spawn(|| run(&["scheduler", "--once"], true));
        let second = run(&["scheduler", "--once"], true);
        [first.join().unwrap(), second]
    });
    let events: Vec<Value> = batches
        .iter()
        .flat_map(|s| serde_json::from_str::<Vec<Value>>(s).unwrap())
        .collect();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["schedule"], schedule.trim());
    assert!(events[0]["error"].is_null());
    let scheduled_chat = events[0]["chat"].as_str().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
    loop {
        let items: Value =
            serde_json::from_str(&run(&["chat", "history", scheduled_chat], true)).unwrap();
        if items[0]["state"] == "completed" {
            assert_eq!(items[0]["prompt"], prompt);
            assert_eq!(items[0]["answer"], "initial");
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{items}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let schedules: Value =
        serde_json::from_str(&run(&["bot", "schedules", "--bot", bot], true)).unwrap();
    assert_eq!(schedules[0]["last_chat"], scheduled_chat);
    run(&["bot", "disable", schedule.trim()], true);
    let schedules: Value =
        serde_json::from_str(&run(&["bot", "schedules", "--bot", bot], true)).unwrap();
    assert_eq!(schedules[0]["enabled"], false);
    assert_eq!(run(&["scheduler", "--once"], true).trim(), "[]");
}

#[cfg(windows)]
#[test]
fn detached_conpty_returns_output_and_exit_code_to_later_client() {
    use orca_sessions::{State, Store};
    use std::{
        path::Path,
        thread,
        time::{Duration, Instant},
    };
    let tmp = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
    let profile = tmp.path().join("profile");
    let store = Store::at(&profile).unwrap();
    let binary = Path::new(env!("CARGO_BIN_EXE_orca-session"));
    let session = store
        .start(
            tmp.path(),
            &["cmd.exe".into(), "/d".into(), "/q".into()],
            binary,
        )
        .unwrap();
    let id = session.id();
    drop(session);
    let mut later = Store::at(&profile).unwrap().open(id).unwrap();
    later
        .send(b"echo retained-after-reconnect\rexit /b 23\r")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while later.info().unwrap().state == State::Running {
        if Instant::now() >= deadline {
            later.stop().unwrap();
            panic!("command interpreter did not exit");
        }
        thread::sleep(Duration::from_millis(60));
    }
    assert_eq!(later.info().unwrap().exit_code, Some(23));
    assert!(
        orca_sessions::plain_transcript(&later.transcript().unwrap())
            .contains("retained-after-reconnect")
    );
}
