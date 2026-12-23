#![cfg(unix)]

use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

/// Recorded from OpenCode 2.2.7 with a private localhost model returning a fixed reply.
const RECORDING: &str = include_str!("fixtures/opencode-run-2.2.7.jsonl");

#[test]
fn opencode_bots_resume_a_native_session_and_keep_revised_parts_once() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let bin = dir.join("bin");
    fs::create_dir(&bin).unwrap();
    let first: Value = serde_json::from_str(RECORDING.lines().next().unwrap()).unwrap();
    let native = first["sessionID"].as_str().unwrap();
    fs::write(dir.join("recording"), RECORDING).unwrap();
    let exe = bin.join("opencode");
    fs::write(&exe,r#"#!/bin/sh
set -eu
if [ "$1" = api ]; then
    test "$#" = 5 && test "$2 $3 $4 $5" = "--standalone session.get --param sessionID=$NATIVE_TEST_ID"
    if [ -f missing ]; then echo '{"error":"not found"}'; exit 0; fi
    printf '{"data":{"id":"%s"}}\n' "$NATIVE_TEST_ID"
    exit 0
fi
test "$1 $2 $3 $4" = "run --standalone --format json"
prompt=$(cat)
echo run >> invocations
if [ "$#" = 4 ]; then
    case "$prompt" in *"Your name is Archive Bot."*"First question."*) ;; *) exit 15;; esac
    cat recording
else
    if [ -f model ]; then
        test "$7 $8" = "--model $(cat model)"
    else
        test "$#" = 6
    fi
    test "$5 $6" = "--session $NATIVE_TEST_ID"
    case "$prompt" in
      continue)
        sed -n '1p' recording
        sed -n '2s/local answer/local before/p' recording
        sed -n '2,3p' recording
        ;;
      fail)
        printf '{"type":"error","sessionID":"%s","error":{"type":"model.failed","message":"fixture failure"}}\n' "$NATIVE_TEST_ID"
        ;;
      early)
        echo '{"type":"error","sessionID":"","error":{"type":"unknown","message":"fixture transport unavailable"}}'
        ;;
      wrong)
        sed 's/"sessionID":"[^"]*"/"sessionID":"ses_otherfixture"/g' recording
        ;;
      *) exit 16 ;;
    esac
fi
"#).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let run = |args: &[&str], success: bool| {
        let res = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .current_dir(dir)
            .env("RUCA_HOME", dir.join("profile"))
            .env(
                "PATH",
                std::env::join_paths([
                    bin.as_path(),
                    std::path::Path::new("/usr/bin"),
                    std::path::Path::new("/bin"),
                ])
                .unwrap(),
            )
            .env("NATIVE_TEST_ID", native)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            res.status.success(),
            success,
            "{} {}",
            String::from_utf8_lossy(&res.stderr),
            String::from_utf8_lossy(&res.stdout)
        );
        String::from_utf8(res.stdout).unwrap().trim().to_owned()
    };
    let bot = run(
        &[
            "bot",
            "register",
            "--name",
            "Archive Bot",
            "--purpose",
            "Test recordings",
            "--cwd",
            ".",
            "--provider",
            "opencode",
        ],
        true,
    );
    run(
        &[
            "bot",
            "save-prompt",
            &bot,
            "--name",
            "task",
            "--prompt",
            "First question.",
        ],
        true,
    );
    let started: Value = serde_json::from_str(&run(
        &["bot", "run", &bot, "--saved", "task", "--wait"],
        true,
    ))
    .unwrap();
    let chat = started["chat"].as_str().unwrap();
    assert_eq!(started["turn"]["answer"], "local answer");
    let send = |msg, success| -> Value {
        serde_json::from_str(&run(
            &["chat", "send", chat, "--prompt", msg, "--wait"],
            success,
        ))
        .unwrap()
    };
    assert_eq!(send("continue", true)["answer"], "local answer");
    run(&["chat", "options", chat, "--model", "local/next"], true);
    fs::write(dir.join("model"), "local/next").unwrap();
    assert_eq!(send("continue", true)["answer"], "local answer");
    assert_eq!(send("fail", false)["error"], "fixture failure");
    assert_eq!(
        send("early", false)["error"],
        "fixture transport unavailable"
    );
    assert_eq!(
        send("wrong", false)["error"],
        "provider resumed a different conversation"
    );
    fs::write(dir.join("missing"), "").unwrap();
    assert_eq!(
        send("old thread", false)["error"],
        "saved OpenCode session is unavailable"
    );
    assert_eq!(
        fs::read_to_string(dir.join("invocations"))
            .unwrap()
            .lines()
            .count(),
        6
    );
}
