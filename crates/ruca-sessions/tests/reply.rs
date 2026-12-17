#![cfg(unix)]

use ruca_sessions::chat::{Provider, reply::Quote};
use serde_json::Value;
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    process::Command,
    time::{Duration, Instant},
};

#[test]
fn direct_and_queued_replies_reach_the_provider_once_and_survive_a_restart() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let cwd = root.path();
    let provider = cwd.join("codex");
    fs::write(
        &provider,
        r#"#!/bin/sh
set -eu
cat > received
echo '{"type":"thread.started","thread_id":"014db649-ee55-4971-9bd4-4e8cd2dfcbbd"}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"Saved response"}}'
echo '{"type":"turn.completed","usage":{}}'
"#,
    )?;
    fs::set_permissions(&provider, fs::Permissions::from_mode(0o700))?;
    let run = |args: &[&str]| -> io::Result<String> {
        let output = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .env("RUCA_HOME", cwd.join("profile"))
            .env("PATH", format!("{}:/usr/bin:/bin", cwd.display()))
            .current_dir(cwd)
            .arg("chat")
            .args(args)
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout).unwrap())
    };
    let chat = run(&["new", "--provider", "codex"])?;
    let id = chat.trim();
    run(&["send", id, "--prompt", "Original", "--wait"])?;
    let direct = Quote::from_message("Saved response", Some(Provider::Codex))
        .unwrap()
        .wrap("Why?");
    run(&["send", id, "--prompt", &direct, "--wait"])?;
    assert_eq!(fs::read_to_string(cwd.join("received"))?, direct);
    let queued = Quote::from_message(&direct, None)
        .unwrap()
        .wrap("Another thought.");
    let item: Value = serde_json::from_str(&run(&["queue", "add", id, "--prompt", &queued])?)?;
    let item_id = item["id"].as_str().unwrap();
    run(&["queue", "send", id, item_id, "--revision", "1"])?;
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let history: Value = serde_json::from_str(&run(&["history", id])?)?;
        if history[2]["state"] == "completed" {
            assert_eq!(history[0]["prompt"], "Original");
            assert_eq!(history[1]["prompt"], direct);
            assert_eq!(history[2]["prompt"], queued);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "queued reply did not complete: {history}"
        );
        std::thread::sleep(Duration::from_millis(30));
    }
    assert_eq!(
        fs::read_to_string(cwd.join("received"))?,
        "> Replying to my earlier message:\n> Why?\n\nAnother thought."
    );
    assert_eq!(run(&["queue", "list", id])?.trim(), "[]");
    Ok(())
}
