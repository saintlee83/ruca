#[cfg(unix)]
#[path = "fixtures/program.rs"]
mod program;

#[cfg(unix)]
mod unix {
    use ruca_sessions::{State, Store, Uuid};
    use std::{
        fs,
        path::Path,
        process::Command,
        thread,
        time::{Duration, Instant},
    };

    fn wait(mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !ready() {
            assert!(Instant::now() < deadline, "session timed out");
            thread::sleep(Duration::from_millis(25))
        }
    }
    #[test]
    fn clients_can_exit_and_reopen_the_same_process_and_transcript() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("profile");
        let binary = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
        let command=Command::new(binary).env("RUCA_HOME",&path).args(["start","--cwd"]).arg(temp.path()).args(["--","/bin/sh","-c",r#"stty -echo; printf 'ready\n'; IFS= read -r line; printf '%s#%s\n' "$1" "$line"; exit 23"#,"sh","literal ; $HOME"]).output().unwrap();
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
            .env("RUCA_HOME", &path)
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
        let binary = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
        let gate = tmp.path().join("allow-child-output");
        assert!(
            Command::new("mkfifo")
                .arg(&gate)
                .status()
                .unwrap()
                .success()
        );
        let s = store
            .start(
                tmp.path(),
                &[
                    "/bin/sh".into(),
                    "-c".into(),
                    r#"(trap '' HUP; exec 3<>allow-child-output; echo ready > child-ready; read -r go <&3 && echo orphaned > unexpected-output) & echo $$; read ignored"#.into(),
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
            .env("RUCA_HOME", &profile)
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
        // The child cannot produce output before the stop, even on a heavily loaded runner.
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&gate)
            {
                Err(e) if e.raw_os_error() == Some(libc::ENXIO) => break,
                Ok(mut pipe) if Instant::now() >= deadline => {
                    let _ = pipe.write_all(b"release\n");
                    panic!("stopped terminal left its child holding the FIFO");
                }
                Ok(_) => thread::sleep(Duration::from_millis(20)),
                Err(e) => panic!("failed to inspect the stopped child's FIFO: {e}"),
            }
        }
        assert!(!tmp.path().join("unexpected-output").exists());
        assert!(!s.transcript().unwrap().is_empty());
    }

    #[test]
    fn exact_stop_requires_a_verifiable_singleton_with_legacy_workers() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("profile");
        let cwd = tmp.path().canonicalize().unwrap();
        let directory = ruca_sessions::control::open_directory(&cwd).unwrap();
        let store = Store::at(&profile).unwrap();
        let start = || {
            store
                .start(
                    &cwd,
                    &["/bin/sleep".into(), "25".into()],
                    Path::new(env!("CARGO_BIN_EXE_ruca-session")),
                )
                .unwrap()
        };
        let current = start();
        let legacy = start();
        let path = profile
            .join("sessions")
            .join(legacy.id().to_string())
            .join("session.sqlite3");
        rusqlite::Connection::open(path)
            .unwrap()
            .execute_batch("DROP TABLE control_workspace")
            .unwrap();
        assert!(
            store
                .stop_exact(&cwd, &directory, current.id(), false)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock)
        );
        assert_eq!(current.info().unwrap().state, State::Running);
        assert!(
            store
                .stop_exact(&cwd, &directory, current.id(), true)
                .unwrap()
                .post_stop_verified
        );
        assert_eq!(legacy.info().unwrap().state, State::Running);
        legacy.stop().unwrap();
        legacy
            .wait_stopped(Instant::now() + Duration::from_secs(5))
            .unwrap();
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
    use std::{fs, process::Command};
    let binary = env!("CARGO_BIN_EXE_ruca-session");
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join("profile");
    let bin = tmp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let codex = bin.join("codex");
    fs::write(&codex,r#"#!/bin/sh
set -eu
test "$NO_COLOR" = 1
test "$TERM_PROGRAM" = fixture-parent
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
    program::executable(&codex).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let run = |args: &[&str]| {
        let res = Command::new(binary)
            .env("RUCA_HOME", &profile)
            // A structured provider is not an interactive workspace terminal.
            .env("NO_COLOR", "1")
            .env("TERM_PROGRAM", "fixture-parent")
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
    let workers = ruca_sessions::chat::ReferenceWorkers::open(&profile).unwrap();
    let cwd = tmp.path().canonicalize().unwrap();
    let id = chat.trim().parse().unwrap();
    assert_eq!(workers.liveness(&cwd, id, "codex"), "live");
    assert_eq!(workers.liveness(&cwd, id, "claude"), "unverifiable");
    assert_eq!(workers.liveness(&profile, id, "codex"), "unverifiable");
    let duplicate = Command::new(binary)
        .env("RUCA_HOME", &profile)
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
    assert_eq!(workers.liveness(&cwd, id, "codex"), "exited");
}

#[cfg(unix)]
#[test]
fn gemini_streams_assistant_deltas_and_resumes_the_same_thread() {
    use std::{fs, process::Command};
    let tmp = tempfile::tempdir().unwrap();
    let gemini = tmp.path().join("gemini");
    fs::write(
        &gemini,
        r#"#!/bin/sh
set -eu
test "$NO_BROWSER" = true
test "$1 $2 $3 $4" = "--output-format stream-json --approval-mode default"
id=06bfdde7-a6b2-4dff-8f25-afb7eae5ca80
prompt=$(cat)
if [ "$prompt" = first ]; then
  test "$#" = 4
elif [ "$prompt" = chosen ]; then
  test "$#" = 8
  test "$5 $6 $7 $8" = "--resume $id --model gemini-2.5-pro"
else
  test "$#" = 6
  test "$5 $6" = "--resume $id"
fi
printf '{"type":"init","session_id":"%s"}\n' "$id"
if [ "$prompt" = fail ]; then
  echo '{"type":"result","status":"error","error":{"message":"test diagnostic"}}'
  exit 1
fi
echo '{"type":"message","role":"user","content":"ignored"}'
echo '{"type":"message","role":"assistant","content":"first ","delta":true}'
echo '{"type":"message","role":"assistant","content":"line","delta":true}'
echo '{"type":"result","status":"success"}'
"#,
    )
    .unwrap();
    program::executable(&gemini).unwrap();
    let path = std::env::join_paths(
        std::iter::once(tmp.path().to_owned())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .current_dir(tmp.path())
            .env("RUCA_HOME", tmp.path().join("profile"))
            .env("HOME", tmp.path())
            .env("PATH", &path)
            .arg("chat")
            .args(args)
            .output()
            .unwrap()
    };
    let chat = run(&["new", "--provider", "gemini"]);
    assert!(chat.status.success());
    let id = std::str::from_utf8(&chat.stdout).unwrap().trim();
    for prompt in ["first", "second", "chosen", "fail"] {
        if prompt == "chosen" {
            let chosen = run(&["options", id, "--model", "gemini-2.5-pro"]);
            assert!(chosen.status.success());
        } else if prompt == "fail" {
            assert!(run(&["options", id, "--clear-model"]).status.success());
        }
        let output = run(&["send", id, "--prompt", prompt, "--wait"]);
        assert_eq!(output.status.success(), prompt != "fail");
        let turn: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        if prompt == "fail" {
            assert_eq!(turn["error"], "test diagnostic");
        } else {
            assert_eq!(turn["answer"], "first line");
        }
    }
}

#[cfg(unix)]
#[test]
fn reusable_bot_task_runs_in_workspace_with_claude_and_can_be_continued() {
    use serde_json::Value;
    use std::{fs, process::Command};
    let binary = env!("CARGO_BIN_EXE_ruca-session");
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let agent = bin.join("claude");
    fs::write(&agent,r#"#!/bin/sh
set -eu
prompt=$(cat)
tid=b5252e3e-5c3c-47a0-b154-142650a05e12
# Each turn may read the files of its chat.
[ "$1" = --allowedTools ]
shift 2
[ "$1" = --print ] && [ "$2" = --output-format ] && [ "$3" = stream-json ] && [ "$4" = --verbose ]
[ "$5" = --include-partial-messages ]
[ -f workspace-marker ]
if [ "$#" = 5 ]; then
 case "$prompt" in
  *'Your name is Test Bot.'*'Summarize the workspace.'*'Review "$HOME"; literally.'*) result=initial ;;
  *'Your name is Test Bot.'*'Summarize the workspace.'*'modified after scheduling'*) result=calendar ;;
  *) exit 42 ;;
 esac
elif [ "$#" = 7 ] && [ "$6" = --resume ] && [ "$7" = "$tid" ]; then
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
    program::executable(&agent).unwrap();
    fs::write(tmp.path().join("workspace-marker"), "").unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let run = |args: &[&str], ok: bool| {
        let r = Command::new(binary)
            .env("RUCA_HOME", tmp.path().join("profile"))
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
    let approve = |id: &str| {
        use ruca_sessions::{Store, chat::schedule::local::BotTarget};
        let chats = Store::at(&tmp.path().join("profile"))
            .unwrap()
            .chats()
            .unwrap();
        let job = chats.schedule_by_id(id.trim().parse().unwrap()).unwrap();
        assert!(!job.enabled && job.proposed.is_some());
        let target = BotTarget::capture(&chats.bot(job.bot).unwrap()).unwrap();
        chats.switch_on_proposed(&job, &target).unwrap();
    };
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
    assert_eq!(run(&["scheduler", "--once"], true).trim(), "[]");
    approve(&schedule);
    // The first interval starts at approval, even with the old --start-now flag.
    let db = rusqlite::Connection::open(tmp.path().join("profile/sessions/chats.sqlite3")).unwrap();
    db.execute(
        "UPDATE bot_schedules SET next_ms=unixepoch()*1000 WHERE id=?",
        [schedule.trim()],
    )
    .unwrap();
    drop(db);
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

    // Persist the calendar at a due minute, as if both scheduler processes were offline.
    let latest_slot = (jiff::Timestamp::now().as_millisecond() / 60_000 - 5) * 60_000;
    let expression = format!("{} * * * *", latest_slot / 60_000 % 60);
    let calendar = run(
        &[
            "bot",
            "schedule",
            bot,
            "--saved",
            "review",
            "--schedule",
            &expression,
            "--timezone",
            "Asia/Seoul",
            "--disabled",
        ],
        true,
    );
    let calendar = calendar.trim();
    approve(calendar);
    let db = rusqlite::Connection::open(tmp.path().join("profile/sessions/chats.sqlite3")).unwrap();
    let earlier = latest_slot - 3 * 3_600_000;
    db.execute(
        "UPDATE bot_schedules SET next_ms=?1,created=?1 WHERE id=?2",
        rusqlite::params![earlier, calendar],
    )
    .unwrap();
    drop(db);
    let batches = std::thread::scope(|threads| {
        let other = threads.spawn(|| run(&["scheduler", "--once"], true));
        [run(&["scheduler", "--once"], true), other.join().unwrap()]
    });
    let events: Vec<Value> = batches
        .iter()
        .flat_map(|r| serde_json::from_str::<Vec<Value>>(r).unwrap())
        .collect();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["schedule"], calendar);
    assert!(events[0]["error"].is_null());
    let slot = events[0]["slot_ms"].as_i64().unwrap();
    assert_eq!(slot, latest_slot);
    let jobs: Value =
        serde_json::from_str(&run(&["bot", "schedules", "--bot", bot], true)).unwrap();
    let row = jobs
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == calendar)
        .unwrap();
    assert_eq!(row["schedule"], expression);
    assert_eq!(row["timezone"], "Asia/Seoul");
    assert!(row.get("every_seconds").is_none());
    assert_eq!(row["next_ms"], slot + 3_600_000);
    assert_eq!(row["last_chat"], events[0]["chat"]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
    loop {
        let turns: Value = serde_json::from_str(&run(
            &["chat", "history", events[0]["chat"].as_str().unwrap()],
            true,
        ))
        .unwrap();
        if turns[0]["state"] == "completed" {
            assert_eq!(turns[0]["prompt"], "modified after scheduling");
            assert_eq!(turns[0]["answer"], "calendar");
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{turns}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let weekly = run(
        &[
            "bot",
            "schedule",
            bot,
            "--saved",
            "review",
            "--trigger",
            "weekly",
            "--day",
            "0",
            "--time",
            "18:15",
            "--timezone",
            "UTC",
        ],
        true,
    );
    let jobs: Value =
        serde_json::from_str(&run(&["bot", "schedules", "--bot", bot], true)).unwrap();
    let row = jobs
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == weekly.trim())
        .unwrap();
    assert_eq!(
        row["schedule"],
        "FREQ=WEEKLY;BYDAY=SU;BYHOUR=18;BYMINUTE=15"
    );
    for options in [
        vec!["--schedule", "hourly", "--time", "12:00"],
        vec!["--schedule", "daily", "--start-now"],
        vec!["--every-seconds", "10", "--timezone", "UTC"],
        vec!["--rrule", "FREQ=DAILY;COUNT=2"],
        vec!["--schedule", "* * * * *", "--day", "2"],
    ] {
        let mut args = vec!["bot", "schedule", bot, "--saved", "review"];
        args.extend(options);
        run(&args, false);
    }
}

#[cfg(windows)]
#[test]
fn detached_conpty_returns_output_and_exit_code_to_later_client() {
    use ruca_sessions::{State, Store};
    use std::{
        path::Path,
        thread,
        time::{Duration, Instant},
    };
    let tmp = tempfile::tempdir_in(dirs::home_dir().unwrap()).unwrap();
    let profile = tmp.path().join("profile");
    let store = Store::at(&profile).unwrap();
    let binary = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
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
        ruca_sessions::plain_transcript(&later.transcript().unwrap())
            .contains("retained-after-reconnect")
    );
}

#[cfg(unix)]
#[test]
fn saved_capacity_serializes_concurrent_start_and_releases_after_exit() {
    use ruca_sessions::{State, Store};
    use std::{
        ffi::OsString,
        path::Path,
        sync::{Arc, Barrier},
        thread,
        time::{Duration, Instant},
    };
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path().join("limited");
    let store = Store::at(&profile).unwrap();
    assert_eq!(store.capacity(Some(Some(1))).unwrap().available, Some(1));
    let barrier = Arc::new(Barrier::new(2));
    let results = thread::scope(|scope| {
        let jobs: Vec<_> = (0..2)
            .map(|_| {
                let gate = barrier.clone();
                let root = temp.path();
                let profile = &profile;
                scope.spawn(move || {
                    let store = Store::at(profile).unwrap();
                    gate.wait();
                    store
                        .start(
                            root,
                            &[OsString::from("/bin/sleep"), OsString::from("30")],
                            Path::new(env!("CARGO_BIN_EXE_ruca-session")),
                        )
                        .map(|s| s.info().unwrap().id)
                })
            })
            .collect();
        jobs.into_iter()
            .map(|j| j.join().unwrap())
            .collect::<Vec<_>>()
    });
    let id = results.iter().find_map(|r| r.as_ref().ok()).unwrap();
    let reader = store.open(*id).unwrap();
    reader.stop().unwrap();
    let until = Instant::now() + Duration::from_secs(12);
    while matches!(
        reader.info().unwrap().state,
        State::Running | State::Starting
    ) {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(results.iter().filter(|r| r.is_err()).count(), 1);
    assert_eq!(store.capacity(None).unwrap().available, Some(1));
    assert_eq!(store.capacity(Some(None)).unwrap().max_terminals, None);
    // It died before it started, and the clock moved back since.
    let file = profile
        .join("sessions")
        .join(id.to_string())
        .join("session.sqlite3");
    let db = rusqlite::Connection::open(file).unwrap();
    db.execute("UPDATE session SET state='starting',created=1<<50", [])
        .unwrap();
    assert_eq!(reader.info().unwrap().state, State::Lost);
}

#[test]
fn nothing_starts_in_a_folder_that_is_being_deleted() {
    use ruca_sessions::Store;
    use ruca_workspace::index::activity;
    use std::path::Path;
    let temp = tempfile::tempdir().unwrap();
    let (profile, gone) = (temp.path().join("profile"), temp.path().join("gone"));
    let (inside, beside) = (gone.join("inside"), temp.path().join("gone-too"));
    std::fs::create_dir_all(&inside).unwrap();
    std::fs::create_dir(&beside).unwrap();
    let store = Store::at(&profile).unwrap();
    let closed = activity::close(&profile, &gone).unwrap();
    for folder in [&gone, &inside] {
        let binary = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
        let started = store.start(folder, &["program".into()], binary);
        let refused = started.err().unwrap().to_string();
        assert!(refused.contains("being deleted"), "{refused}");
    }
    assert!(!activity::closed(&profile, &beside).unwrap());
    drop(closed);
    assert!(!activity::closed(&profile, &inside).unwrap());
}
