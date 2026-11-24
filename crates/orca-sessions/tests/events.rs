#![cfg(unix)]

use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

#[test]
fn local_event_receipts_survive_restart_and_two_dispatchers_start_one_saved_task() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let provider = bin.join("claude");
    fs::write(&provider,r#"#!/bin/sh
set -eu
prompt=$(cat)
case "$prompt" in *"owner's snapshot") ;; *) exit 12 ;; esac
case "$prompt" in *SOURCE_METADATA*) exit 13;; esac
echo start >> calls
echo '{"type":"result","subtype":"success","is_error":false,"session_id":"b5252e3e-5c3c-47a0-b154-142650a05e12","result":"ran saved task"}'
"#).unwrap();
    fs::set_permissions(&provider, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let run = |args: &[&str], ok: bool| {
        let out = Command::new(Path::new(env!("CARGO_BIN_EXE_ruca-session")))
            .env("RUCA_HOME", tmp.path().join("profile"))
            .env("PATH", &path)
            .current_dir(tmp.path())
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            out.status.success(),
            ok,
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let options: Value = serde_json::from_str(&run(&["bot", "trigger-options"], true)).unwrap();
    assert_eq!(options.as_object().unwrap().len(), 6);
    let bot = run(
        &[
            "bot",
            "register",
            "--name",
            "Review",
            "--purpose",
            "Check the workspace.",
            "--provider",
            "claude",
        ],
        true,
    );
    run(
        &[
            "bot",
            "save-prompt",
            &bot,
            "--name",
            "review",
            "--prompt",
            "owner's snapshot",
        ],
        true,
    );
    let trigger = run(
        &[
            "bot",
            "trigger",
            &bot,
            "--saved",
            "review",
            "--on",
            "github.pr_opened",
            "--subject",
            "SOURCE_METADATA#123",
        ],
        true,
    );
    run(
        &[
            "bot",
            "save-prompt",
            &bot,
            "--name",
            "review",
            "--prompt",
            "changed later",
        ],
        true,
    );
    let listing: Value =
        serde_json::from_str(&run(&["bot", "triggers", "--bot", &bot], true)).unwrap();
    assert_eq!(listing[0]["id"], trigger);
    assert_eq!(listing[0]["source"], "github");
    let emit = |key: &str, subject: &str, ok| {
        let s = run(
            &[
                "bot",
                "event",
                &trigger,
                "--source",
                "github",
                "--event",
                "pr_opened",
                "--key",
                key,
                "--subject",
                subject,
            ],
            ok,
        );
        if ok {
            serde_json::from_str(&s).unwrap()
        } else {
            Value::Null
        }
    };
    run(
        &[
            "bot",
            "event",
            &trigger,
            "--source",
            "slack",
            "--event",
            "pr_opened",
            "--key",
            "x",
            "--subject",
            "SOURCE_METADATA#123",
        ],
        false,
    );
    run(
        &[
            "bot",
            "event",
            &trigger,
            "--source",
            "github",
            "--event",
            "pr_opened",
            "--key",
            "x",
            "--subject",
            "SOURCE_METADATA#123",
            "--occurred-at-ms",
            "1",
        ],
        false,
    );
    emit("a", "other", false);
    let submissions = std::thread::scope(|threads| {
        let other = threads.spawn(|| emit("a", "SOURCE_METADATA#123", true));
        [
            emit("a", "SOURCE_METADATA#123", true),
            other.join().unwrap(),
        ]
    });
    assert_eq!(submissions[0]["chat"], submissions[1]["chat"]);
    let chat = submissions[0]["chat"].as_str().unwrap();
    assert!(submissions.iter().any(|s| s["status"] == "queued"));
    assert!(submissions.iter().any(|s| s["status"] == "duplicate"));
    let folded = emit("another-key", "SOURCE_METADATA#123", true);
    assert_eq!(folded["status"], "folded");
    assert_eq!(folded["chat"], chat);
    let work: Value = serde_json::from_str(&run(&["bot", "work", &bot], true)).unwrap();
    assert_eq!(work[0]["state"], "queued");
    assert_eq!(work[0]["event"]["triggerId"], trigger);
    let paused = run(&["scheduler", "pause"], true);
    assert_eq!(run(&["scheduler", "status"], true), paused);
    assert_eq!(run(&["scheduler", "pause"], true), paused);
    assert!(serde_json::from_str::<Value>(&paused).unwrap()["pausedSinceMs"].is_u64());
    assert_eq!(run(&["scheduler", "--once"], true), "[]");
    let resumed = run(&["scheduler", "resume"], true);
    assert_eq!(resumed, r#"{"pausedSinceMs":null}"#);
    assert_eq!(run(&["scheduler", "status"], true), resumed);
    let batches = std::thread::scope(|threads| {
        let other = threads.spawn(|| run(&["scheduler", "--once"], true));
        [run(&["scheduler", "--once"], true), other.join().unwrap()]
    });
    let dispatched: Vec<Value> = batches
        .iter()
        .flat_map(|s| serde_json::from_str::<Vec<Value>>(s).unwrap())
        .collect();
    assert_eq!(dispatched.len(), 1);
    assert_eq!(dispatched[0]["chat"], chat);
    assert_eq!(dispatched[0]["event"]["source"], "github");
    assert!(dispatched[0]["error"].is_null());
    let end = Instant::now() + Duration::from_secs(8);
    loop {
        let history: Value = serde_json::from_str(&run(&["chat", "history", chat], true)).unwrap();
        assert_eq!(history.as_array().unwrap().len(), 1);
        if history[0]["state"] == "completed" {
            assert_eq!(history[0]["prompt"], "owner's snapshot");
            assert_eq!(history[0]["answer"], "ran saved task");
            break;
        }
        assert!(Instant::now() < end, "{history}");
        std::thread::sleep(Duration::from_millis(40));
    }
    assert_eq!(
        emit("a", "SOURCE_METADATA#123", true)["status"],
        "duplicate"
    );
    assert_eq!(run(&["scheduler", "--once"], true), "[]");
    let next = emit("later", "SOURCE_METADATA#123", true);
    assert_ne!(next["chat"], chat);
    assert_eq!(next["status"], "queued");
    run(&["bot", "disable", &trigger], true);
    emit("disabled", "SOURCE_METADATA#123", false);
    run(&["bot", "enable", &trigger], true);
    assert_eq!(
        emit("later", "SOURCE_METADATA#123", true)["status"],
        "duplicate"
    );
    assert_eq!(run(&["scheduler", "--once"], true), "[]");
    assert_eq!(
        fs::read_to_string(tmp.path().join("calls")).unwrap(),
        "start\n"
    );
}
