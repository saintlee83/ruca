use ruca_sessions::{Store, chat::attachments::CHUNK};
use serde_json::Value;
use std::{fs, process::Command};
#[test]
fn durable_chunk_uploads_are_chat_scoped_and_retries_preserve_bytes() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("profile");
    let store = Store::at(&root).unwrap();
    let chats = store.chats().unwrap();
    let create = || {
        let result = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .env("RUCA_HOME", &root)
            .current_dir(t.path())
            .args(["chat", "new", "--provider", "codex"])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout)
            .unwrap()
            .trim()
            .parse::<ruca_sessions::Uuid>()
            .unwrap()
    };
    let a = create();
    let b = create();
    let payload = "A가B".as_bytes();
    let expected = hex::encode(ring::digest::digest(&ring::digest::SHA256, payload));
    let item = chats
        .attachment_start(a, "notes.txt", payload.len() as u64, Some(&expected))
        .unwrap();
    assert!(
        chats
            .attachment_append(b, item.id, 0, &payload[..2])
            .is_err()
    );
    chats
        .attachment_append(a, item.id, 0, &payload[..2])
        .unwrap();
    assert!(chats.attachment_commit(a, item.id).is_err());
    drop(chats);
    let chats = store.chats().unwrap();
    assert_eq!(
        chats
            .attachment_append(a, item.id, 0, &payload[..2])
            .unwrap()
            .received,
        2
    );
    assert!(chats.attachment_append(a, item.id, 0, b"XX").is_err());
    chats
        .attachment_append(a, item.id, 2, &payload[2..])
        .unwrap();
    assert!(chats.attachment_commit(a, item.id).unwrap().ready);
    assert_eq!(
        chats
            .attachment_commit(a, item.id)
            .unwrap()
            .sha256
            .as_deref(),
        Some(expected.as_str())
    );
    assert_eq!(
        chats.read_attachment(a, item.id, 1, 3).unwrap().1,
        "가".as_bytes()
    );
    assert!(chats.read_attachment(b, item.id, 0, CHUNK).is_err());
    assert!(chats.remove_attachment(a, item.id, true).is_err());
    let result = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
        .env("RUCA_HOME", &root)
        .args([
            "chat",
            "attachment",
            "read",
            &a.to_string(),
            &item.id.to_string(),
            "--length",
            "3",
            "--text",
        ])
        .output()
        .unwrap();
    assert!(result.status.success());
    let page: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(page["text"], "A");
    assert_eq!(page["nextOffset"], 1);
    chats.remove_attachment(a, item.id, false).unwrap();
    let wrong = chats
        .attachment_start(a, "wrong", 0, Some(&"0".repeat(64)))
        .unwrap();
    assert!(chats.attachment_commit(a, wrong.id).is_err());
    chats.remove_attachment(a, wrong.id, true).unwrap();
    assert!(chats.attachments(a).unwrap().is_empty());
    let path = t.path().join("real.txt");
    fs::write(&path, b"payload from disk").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
        .env("RUCA_HOME", &root)
        .args(["chat", "attachment", "upload", &a.to_string()])
        .arg(path)
        .output()
        .unwrap();
    assert!(result.status.success());
    let attached = chats.attachments(a).unwrap();
    assert_eq!(attached.len(), 1);
    assert_eq!(
        chats
            .read_attachment(a, attached[0].id, 0, CHUNK)
            .unwrap()
            .1,
        b"payload from disk"
    );
}

#[cfg(unix)]
#[test]
fn selected_text_attachment_reaches_the_actual_provider_worker() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    let bin = root.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let provider = bin.join("codex");
    fs::write(&provider,r#"#!/bin/sh
set -eu
printf '%s\n' "$@" > supplied-args
cat > supplied-prompt
printf '%s\n' '{"type":"thread.started","thread_id":"a09d1b0d-1f5b-4fe4-81e7-007fc9397e0e"}' '{"type":"item.completed","item":{"type":"agent_message","text":"accepted"}}' '{"type":"turn.completed","usage":{}}'
"#).unwrap();
    fs::set_permissions(&provider, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let call = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .current_dir(root.path())
            .env("RUCA_HOME", &profile)
            .env("PATH", &path)
            .arg("chat")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let id = call(&["new", "--provider", "codex"]);
    let id = id.trim();
    call(&[
        "options",
        id,
        "--model",
        "test-model",
        "--goal",
        "Keep the API stable",
    ]);
    // The name can neither close a code span nor turn the text behind it.
    let name = "no`tes\u{202e}.txt";
    fs::write(root.path().join(name), "UTF-8 한글").unwrap();
    let item: Value = serde_json::from_str(&call(&["attachment", "upload", id, name])).unwrap();
    call(&[
        "send",
        id,
        "--prompt",
        "Read this",
        "--attach-text",
        item["id"].as_str().unwrap(),
        "--wait",
    ]);
    assert_eq!(
        fs::read_to_string(root.path().join("supplied-prompt")).unwrap(),
        "Conversation goal:\nKeep the API stable\n\nMessage:\nRead this\n\nAttachment: no_tes_.txt\nUTF-8 한글"
    );
    let args = || fs::read_to_string(root.path().join("supplied-args")).unwrap();
    assert!(args().contains("--model\ntest-model\n"));
    call(&["options", id, "--clear-model", "--clear-goal"]);
    call(&["send", id, "--prompt", "next", "--wait"]);
    assert!(!args().contains("--model"));
    assert!(args().lines().any(|s| s == "resume"));
    assert_eq!(
        fs::read_to_string(root.path().join("supplied-prompt")).unwrap(),
        "next"
    );
}

#[cfg(unix)]
#[test]
fn queued_prompt_edits_are_revision_bound_and_two_senders_receive_one_turn() {
    use std::{os::unix::fs::PermissionsExt, sync::Barrier, thread};
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("profile");
    let bin = root.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let provider = bin.join("codex");
    fs::write(&provider,r#"#!/bin/sh
set -eu
cat >> queue-input
printf '%s\n' '{"type":"thread.started","thread_id":"00ed62ff-353e-4c07-8257-c80d7623e7c9"}' '{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}' '{"type":"turn.completed","usage":{}}'
"#).unwrap();
    fs::set_permissions(&provider, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let call = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .current_dir(root.path())
            .env("RUCA_HOME", &profile)
            .env("PATH", &path)
            .arg("chat")
            .args(args)
            .output()
            .unwrap()
    };
    let id = String::from_utf8(call(&["new", "--provider", "codex"]).stdout).unwrap();
    let id = id.trim();
    let out = call(&["queue", "add", id, "--prompt", "draft"]);
    assert!(out.status.success());
    let item: Value = serde_json::from_slice(&out.stdout).unwrap();
    let key = item["id"].as_str().unwrap();
    assert!(
        call(&[
            "queue",
            "edit",
            id,
            key,
            "--revision",
            "1",
            "--prompt",
            "final-text"
        ])
        .status
        .success()
    );
    assert!(
        !call(&["queue", "remove", id, key, "--revision", "1"])
            .status
            .success()
    );
    let gate = Barrier::new(2);
    let receipts = thread::scope(|scope| {
        let handles: Vec<_> = (0..2)
            .map(|_| {
                scope.spawn(|| {
                    gate.wait();
                    let out = call(&["queue", "send", id, key, "--revision", "2"]);
                    assert!(
                        out.status.success(),
                        "{}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                    serde_json::from_slice::<Value>(&out.stdout).unwrap()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(receipts[0], receipts[1]);
    let store = Store::at(&profile).unwrap();
    let chats = store.chats().unwrap();
    let cid = id.parse().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let turns = chats.history(cid, None, 10).unwrap();
        assert_eq!(turns.len(), 1);
        if turns[0].state == "completed" {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{}", turns[0].state);
        thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(
        fs::read_to_string(root.path().join("queue-input")).unwrap(),
        "final-text"
    );
    assert!(chats.queue_list(cid).unwrap().is_empty());
}
