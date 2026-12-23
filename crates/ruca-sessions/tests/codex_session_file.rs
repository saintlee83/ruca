#![cfg(unix)]

use ruca_sessions::Store;
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

/// Stands in for `codex exec --json`: it prints the turn, and keeps the session file Codex keeps.
const CODEX: &str = r#"#!/usr/bin/env python3
import datetime, json, os, sys, time, uuid
sys.stdin.read()
resumed = "resume" in sys.argv
if resumed:
    thread = sys.argv[-2]
else:
    ms = int(time.time() * 1000)
    thread = str(uuid.UUID(int=(ms << 80) | (7 << 76) | (2 << 62) | 5))
began = datetime.datetime.fromtimestamp((uuid.UUID(thread).int >> 80) / 1000)
day = os.path.join(os.environ["CODEX_HOME"], "sessions", began.strftime("%Y/%m/%d"))
os.makedirs(day, exist_ok=True)
path = os.path.join(day, "rollout-" + began.strftime("%Y-%m-%dT%H-%M-%S") + "-" + thread + ".jsonl")
def say(event):
    print(json.dumps(event), flush=True)
def keep(payload):
    with open(path, "a") as file:
        file.write(json.dumps({"type": "event_msg", "payload": payload}) + "\n")
def count(used, spent):
    keep({"type": "token_count", "info": {"last_token_usage": {"total_tokens": used},
        "total_token_usage": {"total_tokens": spent}, "model_context_window": 258400}})
say({"type": "thread.started", "thread_id": thread})
if resumed:
    count(9000, 200000)
else:
    count(200000, 200000)
    count(9800, 200000)
    keep({"type": "context_compacted"})
say({"type": "item.completed", "item": {"id": "i", "type": "agent_message", "text": "done"}})
say({"type": "turn.completed", "usage": {}})
if resumed:
    # The last record comes after the turn's last event.
    count(9500, 209500)
"#;

#[test]
fn a_codex_turn_shows_its_compaction_and_how_full_the_window_is() {
    let root = tempfile::tempdir().unwrap();
    let (bin, home) = (root.path().join("bin"), root.path().join("profile"));
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("codex"), CODEX).unwrap();
    fs::set_permissions(bin.join("codex"), fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths([&bin, Path::new("/usr/bin"), Path::new("/bin")]).unwrap();
    let call = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .current_dir(root.path())
            .env("PATH", &path)
            .env("RUCA_HOME", &home)
            .env("CODEX_HOME", root.path().join("codex-home"))
            .arg("chat")
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{args:?}: {result:?}");
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    let chat = call(&["new", "--provider", "codex", "--cwd", "."]);
    let send = |prompt: &str| -> (Value, u64) {
        let turn = call(&["send", &chat, "--prompt", prompt, "--wait"]);
        let chats = Store::at(&home).unwrap().chats().unwrap();
        let usage = chats.context_usage(chat.parse().unwrap()).unwrap().unwrap();
        assert_eq!(usage.window, 258_400);
        (serde_json::from_str(&turn).unwrap(), usage.used)
    };
    let (first, used) = send("one");
    assert_eq!((first["answer"].as_str(), used), (Some("done"), 9_800));
    assert_eq!(first["steps"][0]["action"], "Context compacted");
    assert_eq!(first["steps"][0]["target"], "now 9.8k tokens");
    // The compaction before it is not this turn's.
    let (second, used) = send("two");
    assert_eq!(used, 9_500);
    assert!(
        second["steps"].as_array().is_none_or(Vec::is_empty),
        "{second}"
    );
}
