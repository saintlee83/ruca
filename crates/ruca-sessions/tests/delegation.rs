#![cfg(unix)]

use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};
use uuid::Uuid;

fn check(output: Output, expect_success: bool) -> String {
    assert_eq!(
        output.status.success(),
        expect_success,
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(if expect_success {
        output.stdout
    } else {
        output.stderr
    })
    .unwrap()
    .trim()
    .to_owned()
}

fn handoff<'a>(
    from: &'a str,
    to: &'a str,
    parent: &'a str,
    saved: &'a str,
    key: &'a str,
) -> Vec<&'a str> {
    vec![
        "bot",
        "send",
        "--type",
        "handoff",
        "--from",
        from,
        "--to",
        to,
        "--parent",
        parent,
        "--saved",
        saved,
        "--request-id",
        key,
    ]
}

#[test]
fn concurrent_handoffs_run_once_in_target_context_and_survive_grant_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in ["bin", "home", "sender", "target", "third"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    let cli = root.join("bin/claude");
    // Child commands get a synthetic profile, synthetic credentials and a local-only provider.
    fs::write(&cli, r#"#!/bin/sh
set -eu
cat > prompt
printf '%s\n' "$@" > args
echo called >> calls
case "$PWD" in
  */sender) answer='private sender result'; id='e518e93e-8598-42f3-91aa-8a04f1b490f7' ;;
  */target)
    case "$*" in
      *--resume*) answer='a later answer' ;;
      *)
        test -z "${ORCA_TEST_REQUEST_TOKEN-}${ANTHROPIC_API_KEY-}${SSH_AUTH_SOCK-}${ORCA_RUST_HOME-}${RUCA_HOME-}"
        if grep -qx 'WAIT_FOR_STOP' prompt; then
          touch started
          exec sleep 6
        fi
        sleep 0.2
        answer='target answer'
        ;;
    esac
    id='e518e93e-8598-42f3-91aa-8a04f1b490f8'
    ;;
  *) exit 21 ;;
esac
printf '{"type":"result","subtype":"success","is_error":false,"session_id":"%s","result":"%s"}\n' "$id" "$answer"
"#).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths([
        root.join("bin").as_path(),
        Path::new("/usr/bin"),
        Path::new("/bin"),
    ])
    .unwrap();
    let command = |args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-session"));
        cmd.current_dir(root)
            .env_clear()
            .env("HOME", root.join("home"))
            .env("PATH", &path)
            .env("RUCA_HOME", root.join("home/profile"))
            .env("ORCA_TEST_REQUEST_TOKEN", "synthetic-request-token")
            .env("ANTHROPIC_API_KEY", "synthetic-key")
            .env("SSH_AUTH_SOCK", "synthetic-socket")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .args(args);
        cmd
    };
    let run = |args: &[&str]| check(command(args).output().unwrap(), true);
    let fail = |args: &[&str]| check(command(args).output().unwrap(), false);
    let json = |args: &[&str]| serde_json::from_str::<Value>(&run(args)).unwrap();
    let register = |name: &str| {
        run(&[
            "bot",
            "register",
            "--name",
            name,
            "--purpose",
            "Local work.",
            "--cwd",
            name,
            "--provider",
            "claude",
        ])
    };
    let from = register("sender");
    let to = register("target");
    let third = register("third");
    let root_task = json(&[
        "bot",
        "run",
        &from,
        "--prompt",
        "SOURCE_PRIVATE_BODY",
        "--wait",
    ]);
    let parent = root_task["chat"].as_str().unwrap();
    run(&[
        "bot",
        "save-prompt",
        &to,
        "--name",
        "brief",
        "--prompt",
        "OWNER_SAVED_BRIEF",
    ]);
    let key = Uuid::new_v4().to_string();
    let mut send = handoff(&from, &to, parent, "brief", &key);
    send.push("--wait");
    assert!(fail(&send).contains("not granted"));
    let allow = ["bot", "allow-handoff", "--from", &from, "--to", &to];
    run(&allow);
    run(&allow);
    assert_eq!(
        json(&["bot", "handoff-targets", &from]),
        serde_json::json!([&to])
    );
    run(&["bot", "allow-handoff", "--from", &to, "--to", &third]);
    for blocked in [&from, &to, &third] {
        assert!(
            fail(&["bot", "allow-handoff", "--from", &third, "--to", blocked]).contains("cycle")
        );
    }
    assert!(fail(&handoff(&from, &to, &third, "brief", &key)).contains("own the parent"));
    assert!(
        fail(&handoff(&from, &to, parent, "SOURCE_PRIVATE_BODY", &key)).contains("unknown saved")
    );
    assert!(json(&["bot", "work", &to]).as_array().unwrap().is_empty());

    let processes: Vec<_> = (0..8).map(|_| command(&send).spawn().unwrap()).collect();
    let receipts: Vec<Value> = processes
        .into_iter()
        .map(|p| serde_json::from_str(&check(p.wait_with_output().unwrap(), true)).unwrap())
        .collect();
    let receipt = &receipts[0];
    assert!(receipts.iter().all(|r| r == receipt));
    assert_eq!(receipt["answer"], "target answer");
    assert_eq!(receipt["parent_chat"], parent);
    assert_eq!(receipt["from_bot"], from);
    assert_eq!(receipt["to_bot"], to);
    assert_eq!(receipt["state"], "completed");
    let child = receipt["child_chat"].as_str().unwrap();
    assert_ne!(child, parent);
    let child_prompt = fs::read_to_string(root.join("target/prompt")).unwrap();
    assert_eq!(
        child_prompt,
        "Your name is target.\n\nLocal work.\n\n\nOwner's current task:\nOWNER_SAVED_BRIEF"
    );
    assert!(
        !fs::read_to_string(root.join("target/args"))
            .unwrap()
            .contains("resume")
    );
    assert_eq!(
        fs::read_to_string(root.join("target/calls")).unwrap(),
        "called\n"
    );
    let work = json(&["bot", "work", &to]);
    assert_eq!(work.as_array().unwrap().len(), 1);
    assert_eq!(work[0]["request_id"], key);
    assert_eq!(work[0]["parent_chat"], parent);
    let requests = json(&["bot", "requests", "--parent", parent]);
    assert_eq!(requests[0]["child_chat"], child);
    assert!(requests[0].get("answer").is_none());
    assert_eq!(
        json(&["chat", "history", parent]).as_array().unwrap().len(),
        1
    );
    assert_eq!(
        json(&["chat", "history", child]).as_array().unwrap().len(),
        1
    );
    assert!(!receipt.to_string().contains("e518e93e"));
    let second_key = Uuid::new_v4().to_string();
    assert!(
        fail(&handoff(&to, &third, child, "brief", &second_key)).contains("cannot hand off again")
    );
    assert!(fail(&handoff(&from, &to, parent, "other", &key)).contains("different handoff"));
    run(&[
        "bot",
        "save-prompt",
        &to,
        "--name",
        "brief",
        "--prompt",
        "CHANGED",
    ]);
    assert_eq!(json(&send), *receipt);
    run(&[
        "chat",
        "send",
        child,
        "--prompt",
        "owner follow-up",
        "--wait",
    ]);
    assert_eq!(json(&["bot", "request", &key]), *receipt);
    run(&["bot", "revoke-handoff", "--from", &from, "--to", &to]);
    assert!(fail(&send).contains("not granted"));
    assert_eq!(json(&["bot", "request", &key]), *receipt);
    run(&allow);
    assert!(fail(&send).contains("different handoff or grant"));
    assert_eq!(
        fs::read_to_string(root.join("target/calls")).unwrap(),
        "called\ncalled\n"
    );
    run(&[
        "bot",
        "save-prompt",
        &to,
        "--name",
        "stop",
        "--prompt",
        "WAIT_FOR_STOP",
    ]);
    let stopped_key = Uuid::new_v4().to_string();
    let interrupted = handoff(&from, &to, parent, "stop", &stopped_key);
    let started = json(&interrupted);
    let stopped_chat = started["child_chat"].as_str().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !root.join("target/started").is_file() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    run(&["chat", "cancel", stopped_chat]);
    let mut waited = interrupted.clone();
    waited.push("--wait");
    assert!(fail(&waited).contains("did not complete"));
    let stopped = json(&interrupted);
    assert_eq!(stopped["child_chat"], stopped_chat);
    assert!(matches!(
        stopped["state"].as_str(),
        Some("interrupted" | "failed")
    ));
    assert!(stopped.get("answer").is_none());
    assert_eq!(
        fs::read_to_string(root.join("target/calls")).unwrap(),
        "called\ncalled\ncalled\n"
    );

    // Restore the durable boundary after the receipt was committed and before its worker started.
    // A fresh SID has no PTY or provider. Revoking now must beat a late worker's claim.
    let pending_sid = Uuid::new_v4().to_string();
    let db = rusqlite::Connection::open(root.join("home/profile/sessions/chats.sqlite3")).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE turns SET state='queued', error=NULL, session=? WHERE number=?",
            rusqlite::params![pending_sid, stopped["turn"].as_u64().unwrap()]
        )
        .unwrap(),
        1
    );
    drop(db);
    run(&["bot", "revoke-handoff", "--from", &from, "--to", &to]);
    let revoked = json(&["bot", "request", &stopped_key]);
    assert_eq!(revoked["state"], "interrupted");
    assert_eq!(revoked["error"], "handoff grant revoked before start");
    assert!(fail(&["__orca_chat_turn_v1", &pending_sid]).contains("turn already started"));
    assert_eq!(
        fs::read_to_string(root.join("target/calls")).unwrap(),
        "called\ncalled\ncalled\n"
    );
}

#[test]
fn a_task_handed_to_gemini_does_not_get_the_whole_environment() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in ["bin", "home", "sender", "target"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    let cli = root.join("bin/gemini");
    fs::write(&cli, include_bytes!("fixtures/gemini.py")).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(root.join("bin"))
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let run = |args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-session"));
        cmd.current_dir(root)
            .env("HOME", root.join("home"))
            .env("PATH", &path)
            .env("RUCA_HOME", root.join("home/profile"))
            .env("ANTHROPIC_API_KEY", "synthetic-key")
            .env("GEMINI_CLI_HOME", root.join("elsewhere"))
            .args(args);
        check(cmd.output().unwrap(), true)
    };
    let register = |name: &str| {
        run(&[
            "bot",
            "register",
            "--name",
            name,
            "--purpose",
            "Work.",
            "--cwd",
            name,
            "--provider",
            "gemini",
        ])
    };
    let (from, to) = (register("sender"), register("target"));
    let task: Value =
        serde_json::from_str(&run(&["bot", "run", &from, "--prompt", "Go", "--wait"])).unwrap();
    let parent = task["chat"].as_str().unwrap();
    run(&[
        "bot",
        "save-prompt",
        &to,
        "--name",
        "brief",
        "--prompt",
        "Go",
    ]);
    run(&["bot", "allow-handoff", "--from", &from, "--to", &to]);
    let key = Uuid::new_v4().to_string();
    let mut send = handoff(&from, &to, parent, "brief", &key);
    send.push("--wait");
    let receipt: Value = serde_json::from_str(&run(&send)).unwrap();
    assert_eq!(receipt["answer"], "new answer", "{receipt}");
    for (bot, secret) in [
        ("sender", Value::from("synthetic-key")),
        ("target", Value::Null),
    ] {
        let started = fs::read_to_string(root.join(bot).join("started")).unwrap();
        let started: Value = serde_json::from_str(started.trim()).unwrap();
        assert_eq!(started["args"][0], "--acp");
        assert_eq!(started["secret"], secret, "{bot}");
    }

    // So it works with the guard in the usual home, which the sender does not have.
    fs::create_dir(root.join("home/.gemini")).unwrap();
    let guard = r#"{"hooks":{"BeforeTool":[{"hooks":[{"type":"command","command":"guard"}]}]}}"#;
    fs::write(root.join("home/.gemini/settings.json"), guard).unwrap();
    let key = Uuid::new_v4().to_string();
    let mut send = handoff(&from, &to, parent, "brief", &key);
    send.push("--wait");
    let receipt: Value = serde_json::from_str(&run(&send)).unwrap();
    assert_eq!(receipt["answer"], "old way", "{receipt}");
}
