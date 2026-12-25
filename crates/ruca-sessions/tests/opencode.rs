#![cfg(unix)]

use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

/// Recorded from OpenCode 2.2.7 with a private localhost model returning a fixed reply.
const RECORDING: &str = include_str!("fixtures/opencode-run-2.2.7.jsonl");
/// Recorded from OpenCode 1.19.6 the same way: a command that fails, an edit and a reply.
const RECORDING_1: &str = include_str!("fixtures/opencode-run-1.19.6.jsonl");

fn native(recording: &str) -> String {
    let first: Value = serde_json::from_str(recording.lines().next().unwrap()).unwrap();
    first["sessionID"].as_str().unwrap().to_owned()
}

/// Runs the CLI in `dir` with the stand-in from its `bin`.
fn run(dir: &Path, args: &[&str], success: bool) -> String {
    let path = [&dir.join("bin"), Path::new("/usr/bin"), Path::new("/bin")];
    let res = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
        .current_dir(dir)
        .env("RUCA_HOME", dir.join("profile"))
        .env("PWD", "/")
        .env("ANTHROPIC_API_KEY", "synthetic")
        .env("PATH", std::env::join_paths(path).unwrap())
        .env("NATIVE_TEST_ID", native(RECORDING))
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
}

fn send(dir: &Path, chat: &str, msg: &str, success: bool) -> Value {
    let args = ["chat", "send", chat, "--prompt", msg, "--wait"];
    serde_json::from_str(&run(dir, &args, success)).unwrap()
}

#[test]
fn opencode_bots_resume_a_native_session_and_keep_revised_parts_once() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let bin = dir.join("bin");
    fs::create_dir(&bin).unwrap();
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
        echo '{"level":30,"msg":"A plugin logs"}'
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
    let run = |args: &[&str], success| run(dir, args, success);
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
    let send = |msg, success| send(dir, chat, msg, success);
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

#[test]
fn opencode_1_chats_run_without_the_options_of_version_2() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir(dir.join("bin")).unwrap();
    fs::write(dir.join("recording"), RECORDING_1).unwrap();
    let exe = dir.join("bin/opencode");
    fs::write(&exe, include_bytes!("fixtures/opencode-1.py")).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let chat = run(dir, &["chat", "new", "--provider", "opencode"], true);
    let send = |msg, success| send(dir, &chat, msg, success);

    let store = ruca_sessions::Store::at(&dir.join("profile")).unwrap();
    let chats = store.chats().unwrap();
    let id = chat.parse().unwrap();
    for (number, message) in ["First question.", "continue"].into_iter().enumerate() {
        let turn = send(message, true);
        assert_eq!(turn["answer"], "Let me look. \nlocal answer");
        let kept = chats.history(id, None, 1).unwrap().pop().unwrap();
        let steps: Vec<_> = kept
            .steps
            .iter()
            .map(|s| (&*s.action, &*s.target, s.exit, s.failed))
            .collect();
        let want = [
            ("Edited", "b.txt", None, false),
            ("Ran", "echo built; exit 3", Some(3), true),
        ];
        assert_eq!(steps, want, "turn {number}");
        assert!(kept.steps[0].edit.is_some());
    }
    let model = ["chat", "options", &chat, "--model", "local/m1"];
    run(dir, &model, true);
    send("continue", true);

    assert_eq!(send("fail", false)["error"], "fixture failure");
    let denied = send("denied", false)["error"].to_string();
    assert!(
        denied.contains("permission for external_directory (/etc/*)"),
        "{denied}"
    );
    fs::write(dir.join("missing"), "").unwrap();
    assert_eq!(
        send("old thread", false)["error"],
        "saved OpenCode session is unavailable"
    );
    // The chat keeps its session, and goes on once it is there again.
    fs::remove_file(dir.join("missing")).unwrap();
    send("continue", true);

    let asked = fs::read_to_string(dir.join("asked")).unwrap();
    let asked: Vec<Vec<String>> = asked
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let count = |first: &str| asked.iter().filter(|args| args[0] == first).count();
    assert_eq!((count("run"), count("--version")), (7, 7));
}

#[test]
fn opencode_1_may_open_the_files_of_its_chat_where_the_users_settings_leave_it_open() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir(dir.join("bin")).unwrap();
    fs::write(dir.join("recording"), RECORDING_1).unwrap();
    let exe = dir.join("bin/opencode");
    fs::write(&exe, include_bytes!("fixtures/opencode-1.py")).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let chat = run(dir, &["chat", "new", "--provider", "opencode"], true);
    let store = ruca_sessions::Store::at(&dir.join("profile")).unwrap();
    let chats = store.chats().unwrap();
    let id = chat.parse().unwrap();
    send(dir, &chat, "First question.", true);
    let file = chats.attachment_start(id, "a.pdf", 1, None).unwrap().id;
    chats.attachment_append(id, file, 0, b"a").unwrap();
    chats.attachment_commit(id, file).unwrap();
    let laid = chats.lay_file(id, file).unwrap();
    send(dir, &chat, "continue", true);
    fs::write(dir.join("config"), r#"{"permission":{"*":"ask"}}"#).unwrap();
    send(dir, &chat, "continue", true);
    let rules = fs::read_to_string(dir.join("rules")).unwrap();
    let rules: Vec<Value> = rules
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let folder = Path::new(&laid.path).ancestors().nth(2).unwrap();
    let ours = serde_json::json!({format!("{}/*", folder.display()): "allow"});
    let ours = serde_json::json!({"external_director?": ours});
    let given: Value = serde_json::from_str(rules[1].as_str().unwrap()).unwrap();
    assert_eq!(
        (&rules[0], given, &rules[2]),
        (&Value::Null, ours, &Value::Null)
    );
}

#[test]
fn nothing_opencode_is_asked_in_a_handoff_sees_the_senders_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir(dir.join("bin")).unwrap();
    fs::write(dir.join("recording"), RECORDING_1).unwrap();
    let exe = dir.join("bin/opencode");
    fs::write(&exe, include_bytes!("fixtures/opencode-1.py")).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let bot = |name| {
        let new = ["bot", "register", "--name", name, "--purpose", "Work."];
        let rest = ["--cwd", ".", "--provider", "opencode"];
        run(dir, &[&new[..], &rest].concat(), true)
    };
    let (from, to) = (bot("sender"), bot("target"));
    let prompt = ["--name", "task", "--prompt", "First question."];
    run(
        dir,
        &[&["bot", "save-prompt", &to], &prompt[..]].concat(),
        true,
    );
    let pair = ["--from", &from, "--to", &to];
    run(dir, &[&["bot", "allow-handoff"], &pair[..]].concat(), true);
    let task = ["bot", "run", &from, "--prompt", "First question.", "--wait"];
    let task: Value = serde_json::from_str(&run(dir, &task, true)).unwrap();
    let keys = || {
        let keys = fs::read_to_string(dir.join("keys")).unwrap();
        fs::remove_file(dir.join("keys")).unwrap();
        let mut keys: Vec<_> = keys.lines().map(str::to_owned).collect();
        keys.sort();
        keys
    };
    let asked = |key| ["--version", "export", "models", "run"].map(|what| format!("{what} {key}"));
    assert_eq!(keys(), asked("synthetic"));

    let key = "b0f1c5a4-6a55-4c0e-9d0a-0d3b6a3f8a11";
    let send = ["bot", "send", "--type", "handoff", "--saved", "task"];
    let about = ["--parent", task["chat"].as_str().unwrap()];
    let rest = ["--request-id", key, "--wait"];
    run(dir, &[&send[..], &pair, &about, &rest].concat(), true);
    assert_eq!(keys(), asked("None"));
}
