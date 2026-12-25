#![cfg(unix)]

use ruca_sessions::{Store, chat::Chats};
use serde_json::Value;
use std::{env, ffi::OsString, fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

/// Stands in for `codex exec --json`: it prints the turn, and keeps the session file Codex keeps.
const CODEX: &str = r#"#!/usr/bin/env python3
import base64, datetime, json, os, sys, time, uuid
draws = "draw" in sys.stdin.read()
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
if draws:
    # exec only names the tool. The records are as Codex 0.180.0 writes them, in both its histories.
    say({"type": "item.completed", "item": {"id": "item_1", "type": "tool_call", "tool": "image_generation"}})
    data = base64.b64encode(open("made.png", "rb").read()).decode()
    made = {"status": "completed", "result": data}
    keep({"type": "item_completed", "item": {**made, "type": "Extension", "kind": "image_gen.generation",
        "id": "call_0", "revisedPrompt": "A square", "failure": None, "savedPath": "/codex/call_0.png"}})
    keep({"type": "item_completed", "item": {"type": "ImageView", "id": "call_1", "path": "file:///work/a%20b.png"}})
    keep({"type": "image_generation_end", "call_id": "call_2", **made, "saved_path": "/codex/call_2.png"})
    keep({"type": "image_generation_end", "call_id": "call_3", "status": "failed", "result": ""})
    say({"type": "item.completed", "item": {"id": "item_2", "type": "tool_call", "pad": "x" * (5 << 20)}})
elif resumed:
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

struct Fixture {
    root: tempfile::TempDir,
    path: OsString,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        fs::create_dir(&bin).unwrap();
        fs::write(bin.join("codex"), CODEX).unwrap();
        fs::set_permissions(bin.join("codex"), fs::Permissions::from_mode(0o700)).unwrap();
        let path = env::join_paths([&bin, Path::new("/usr/bin"), Path::new("/bin")]).unwrap();
        Self { root, path }
    }

    fn call(&self, args: &[&str]) -> String {
        let result = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .current_dir(self.root.path())
            .env("PATH", &self.path)
            .env("RUCA_HOME", self.root.path().join("profile"))
            .env("CODEX_HOME", self.root.path().join("codex-home"))
            .arg("chat")
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{args:?}: {result:?}");
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    }

    fn chats(&self) -> Chats {
        let store = Store::at(&self.root.path().join("profile"));
        store.unwrap().chats().unwrap()
    }
}

#[test]
fn a_codex_turn_keeps_the_pictures_it_made_and_names_those_it_opened() {
    let f = Fixture::new();
    let mut noise = 1u32;
    // Too large for the record of a mebibyte that was enough before.
    let made = image::RgbImage::from_fn(700, 700, |_, _| {
        noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        image::Rgb([(noise >> 8) as u8, (noise >> 16) as u8, (noise >> 24) as u8])
    });
    let file = f.root.path().join("made.png");
    made.save(&file).unwrap();
    let bytes = fs::read(&file).unwrap();
    assert!(bytes.len() > 1024 * 1024);
    let chat = f.call(&["new", "--provider", "codex", "--cwd", "."]);
    f.call(&["send", &chat, "--prompt", "draw", "--wait"]);
    fs::remove_file(file).unwrap();

    let (chats, chat) = (f.chats(), chat.parse().unwrap());
    let turn = chats.history(chat, None, 1).unwrap().pop().unwrap();
    assert_eq!((&*turn.state, &*turn.answer), ("completed", "done"));
    let said: Vec<_> = turn
        .steps
        .iter()
        .map(|step| (&*step.action, step.viewed.as_deref(), step.image.is_some()))
        .collect();
    assert_eq!(
        said,
        [
            ("Generated image", None, true),
            ("Viewed image", Some("/work/a b.png"), false),
            ("Generated image", None, true),
            ("Image generation failed", None, false),
        ]
    );
    assert_eq!(turn.steps[0].output.as_deref(), Some("/codex/call_0.png"));
    for index in [0, 2] {
        let id = turn.steps[index].image.unwrap();
        let (name, _, kept) = chats.attachment_preview(chat, id, u64::MAX).unwrap();
        assert_eq!(name, "Generated image.png");
        assert!(kept == bytes);
    }
    assert!(serde_json::to_string(&turn.steps).unwrap().len() < 2000);
}

#[test]
fn a_codex_turn_shows_its_compaction_and_how_full_the_window_is() {
    let f = Fixture::new();
    let chat = f.call(&["new", "--provider", "codex", "--cwd", "."]);
    let send = |prompt: &str| -> (Value, u64) {
        let turn = f.call(&["send", &chat, "--prompt", prompt, "--wait"]);
        let usage = f
            .chats()
            .context_usage(chat.parse().unwrap())
            .unwrap()
            .unwrap();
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
