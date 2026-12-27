#![cfg(unix)]
use serde_json::Value;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

#[path = "fixtures/program.rs"]
mod program;

struct Fixture(TempDir);
impl Fixture {
    fn new() -> Self {
        let f = Self(tempfile::tempdir().unwrap());
        for name in ["bin", "work", "home", "ambient", "existing"] {
            let dir = f.path(name);
            fs::create_dir(&dir).unwrap();
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        for provider in ["codex", "claude"] {
            let exe = f.path("bin").join(provider);
            fs::write(&exe, r#"#!/bin/sh
set -eu
cat >/dev/null
case "$0" in
  */codex) store=$CODEX_HOME; other=${CLAUDE_CONFIG_DIR-unset};;
  */claude) store=$CLAUDE_CONFIG_DIR; other=${CODEX_HOME-unset};;
esac
if test -e "$store/thread"; then
  test "$(cat "$store/thread")" = "baead968-8269-43ff-971d-cb2db98a4c1b"
  case "$*" in *resume*baead968-8269-43ff-971d-cb2db98a4c1b*) ;; *) exit 23;; esac
  mode=resumed
else
  case "$*" in *resume*) exit 24;; esac
  echo baead968-8269-43ff-971d-cb2db98a4c1b > "$store/thread"
  mode=fresh
fi
label=$(cat "$store/label")
answer="$label:$mode"
if test "$label" = ambient; then
  test "${OPENAI_API_KEY-}" = synthetic-only
else
  test "${OPENAI_API_KEY-unset}" = unset
  test "${ANTHROPIC_API_KEY-unset}" = unset
  test "${CLAUDE_CODE_OAUTH_TOKEN-unset}" = unset
  test "$other" = unset
fi
case "$0" in
  */codex)
    echo '{"type":"thread.started","thread_id":"baead968-8269-43ff-971d-cb2db98a4c1b"}'
    printf '{"type":"item.completed","item":{"type":"agent_message","text":"%s"}}\n' "$answer"
    echo '{"type":"turn.completed"}';;
  */claude)
    printf '{"type":"result","subtype":"success","is_error":false,"session_id":"baead968-8269-43ff-971d-cb2db98a4c1b","result":"%s"}\n' "$answer";;
esac
"#).unwrap();
            program::executable(&exe).unwrap();
        }
        fs::write(f.path("ambient/label"), "ambient").unwrap();
        f
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_ruca-session"));
        c.env_clear()
            .env("HOME", self.path("home"))
            .env("RUCA_HOME", self.path("home/profile"))
            .env(
                "PATH",
                std::env::join_paths([
                    self.path("bin"),
                    PathBuf::from("/usr/bin"),
                    PathBuf::from("/bin"),
                ])
                .unwrap(),
            )
            .env("CODEX_HOME", self.path("ambient"))
            .env("CLAUDE_CONFIG_DIR", self.path("ambient"))
            .env("OPENAI_API_KEY", "synthetic-only")
            .env("ANTHROPIC_API_KEY", "synthetic-only")
            .env("CLAUDE_CODE_OAUTH_TOKEN", "synthetic-only")
            .current_dir(self.0.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .args(args);
        c
    }
    fn ok(&self, args: &[&str]) -> String {
        let output = self.cmd(args).output().unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }
    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.ok(args)).unwrap()
    }
    fn fail(&self, args: &[&str]) -> Output {
        let o = self.cmd(args).output().unwrap();
        assert!(!o.status.success(), "{args:?}");
        o
    }
    fn send(&self, chat: &str) -> Value {
        self.json(&["chat", "send", chat, "--prompt", "fixture", "--wait"])
    }
}

#[test]
fn actual_provider_launch_and_resume_use_the_conversations_private_home() {
    let f = Fixture::new();
    let default = f.ok(&["chat", "new", "--provider", "codex", "--cwd", "work"]);
    for (provider, name, external) in [
        ("codex", "personal", false),
        ("claude", "personal", true),
        ("codex", "work", false),
    ] {
        let mut add = vec!["account", "add", "--provider", provider, name];
        if external {
            add.extend(["--home", "existing"]);
        }
        let registered = f.json(&add);
        let home = Path::new(registered["home"].as_str().unwrap());
        assert_eq!(home.metadata().unwrap().permissions().mode() & 0o077, 0);
        let label = format!("{provider}-{name}");
        fs::write(home.join("label"), &label).unwrap();
        let chat = f.ok(&[
            "chat",
            "new",
            "--provider",
            provider,
            "--account",
            name,
            "--cwd",
            "work",
        ]);
        assert_eq!(f.send(&chat)["answer"], format!("{label}:fresh"));
        assert_eq!(f.send(&chat)["answer"], format!("{label}:resumed"));
        let all = f.json(&["chat", "list"]);
        let summary = all
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == chat)
            .unwrap();
        assert_eq!(
            summary["account"],
            serde_json::json!({"name":name,"active":true})
        );
        assert!(
            !summary
                .to_string()
                .contains(registered["home"].as_str().unwrap())
        );
        if provider == "codex" && name == "personal" {
            f.ok(&["account", "remove", "--provider", provider, name]);
            assert!(home.join("thread").is_file());
            let replacement = f.json(&add);
            assert_ne!(registered["home"], replacement["home"]);
            let denied = f.fail(&["chat", "send", &chat, "--prompt", "blocked", "--wait"]);
            assert!(String::from_utf8_lossy(&denied.stderr).contains("removed"));
            let history = f.json(&["chat", "history", &chat]);
            assert_eq!(history.as_array().unwrap().len(), 2);
            let all = f.json(&["chat", "list"]);
            assert_eq!(
                all.as_array()
                    .unwrap()
                    .iter()
                    .find(|c| c["id"] == chat)
                    .unwrap()["account"]["active"],
                false
            );
        }
    }
    assert_eq!(f.json(&["account", "list"]).as_array().unwrap().len(), 3);
    assert_eq!(f.send(&default)["answer"], "ambient:fresh");
    assert_eq!(f.send(&default)["answer"], "ambient:resumed");
}

#[test]
fn homes_are_private_disjoint_and_account_changes_are_atomic() {
    let f = Fixture::new();
    let mut first = f
        .cmd(&["account", "add", "--provider", "codex", "team"])
        .spawn()
        .unwrap();
    let second = f
        .cmd(&["account", "add", "--provider", "codex", "team"])
        .output()
        .unwrap();
    assert_ne!(first.wait().unwrap().success(), second.status.success());
    let accounts = f.json(&["account", "list"]);
    assert_eq!(accounts.as_array().unwrap().len(), 1);
    let root = Path::new(accounts[0]["home"].as_str().unwrap());
    symlink(root, f.path("link")).unwrap();
    f.fail(&[
        "account",
        "add",
        "--provider",
        "claude",
        "shared",
        "--home",
        "link",
    ]);
    f.ok(&[
        "account",
        "add",
        "--provider",
        "claude",
        "office",
        "--home",
        "existing",
    ]);
    fs::create_dir(f.path("existing/sub")).unwrap();
    fs::set_permissions(f.path("existing/sub"), fs::Permissions::from_mode(0o700)).unwrap();
    f.fail(&[
        "account",
        "add",
        "--provider",
        "codex",
        "nested",
        "--home",
        "existing/sub",
    ]);
    f.fail(&["account", "add", "--provider", "gemini", "team"]);
    f.fail(&["chat", "new", "--provider", "claude", "--account", "team"]);
    assert_eq!(f.json(&["chat", "list"]), serde_json::json!([]));
    let id = f.ok(&["chat", "new", "--provider", "claude", "--account", "office"]);
    fs::set_permissions(f.path("existing"), fs::Permissions::from_mode(0o755)).unwrap();
    f.fail(&[
        "account",
        "add",
        "--provider",
        "codex",
        "public",
        "--home",
        "existing",
    ]);
    f.fail(&["chat", "send", &id, "--prompt", "fixture", "--wait"]);
    assert!(!f.path("existing/thread").exists());
    fs::rename(f.path("existing"), f.path("moved")).unwrap();
    symlink(f.path("ambient"), f.path("existing")).unwrap();
    f.fail(&["chat", "send", &id, "--prompt", "fixture", "--wait"]);
    assert!(!f.path("ambient/thread").exists());
}

#[test]
fn composio_tool_selections_persist_atomically_per_registered_bot_and_named_user() {
    let f = Fixture::new();
    let register = |name| {
        f.ok(&[
            "bot",
            "register",
            "--name",
            name,
            "--purpose",
            "testing",
            "--provider",
            "codex",
            "--cwd",
            "work",
        ])
    };
    let a = register("one");
    let b = register("two");
    let run = |bot: &str, user_id: &str, command: &[&str], success: bool| {
        let mut args = vec!["bot", "composio-tools", "--bot", bot, "--user-id", user_id];
        args.extend(command);
        if success {
            f.json(&args)
        } else {
            f.fail(&args);
            Value::Null
        }
    };
    let empty = serde_json::json!([]);
    let expected = serde_json::json!(["MAIL_LIST", "MAIL_READ"]);
    assert_eq!(run(&a, "user+one", &["list"], true), empty);
    assert_eq!(
        run(
            &a,
            "user+one",
            &["set", "MAIL_READ", "MAIL_LIST", "MAIL_READ"],
            true
        ),
        expected
    );
    assert_eq!(run(&a, "user+two", &["list"], true), empty);
    assert_eq!(run(&b, "user+one", &["list"], true), empty);
    run(&a, "user+two", &["set", "OTHER"], true);
    run(&b, "user+one", &["set", "SECOND"], true);
    run(&a, "user+one", &["set", "GOOD", "invalid/slug"], false);
    run(&a, "user+one", &["set"], false);
    run(
        &a,
        "user+one",
        &[vec!["set"], vec!["MAIL_READ"; 101]].concat(),
        false,
    );
    run(&a, "user+one,user+two", &["clear"], false);
    run(
        "88888888-8888-4888-a888-888888888888",
        "user+one",
        &["set", "MAIL_READ"],
        false,
    );
    assert_eq!(run(&a, "user+one", &["list"], true), expected);
    assert_eq!(
        run(&a, "user+one", &["set", "CALENDAR_READ"], true),
        serde_json::json!(["CALENDAR_READ"])
    );
    assert_eq!(run(&a, "user+one", &["clear"], true), empty);
    assert_eq!(run(&a, "user+one", &["clear"], true), empty);
    assert_eq!(
        run(&b, "user+one", &["list"], true),
        serde_json::json!(["SECOND"])
    );
    assert_eq!(
        run(&a, "user+two", &["list"], true),
        serde_json::json!(["OTHER"])
    );
}
