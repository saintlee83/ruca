//! The real headless worker invokes only the private fixture on its PATH.
#![cfg(unix)]
use ruca_sessions::{
    Store,
    chat::{Provider, codex::Selection},
};
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    process::Command,
    time::{Duration, Instant},
};

#[test]
fn opening_queued_and_resumed_prompts_use_the_created_pair_until_explicitly_reassigned()
-> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let cwd = tmp.path();
    let profile = cwd.join("profile");
    let cli = cwd.join("codex");
    fs::write(
        &cli,
        r#"#!/bin/sh -f
set -eu
printf '%s\n' "$@" > arguments
/bin/cat > prompt
echo '{"type":"thread.started","thread_id":"e0245fbc-40f2-4dfe-b5ea-88f1cfe291c8"}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"Received"}}'
echo '{"type":"turn.completed","usage":{}}'
"#,
    )?;
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700))?;
    let run = |args: &[&str]| -> io::Result<()> {
        let out = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .env_clear()
            .env("HOME", cwd)
            .env("RUCA_HOME", &profile)
            .env("PATH", cwd)
            .current_dir(cwd)
            .arg("chat")
            .args(args)
            .output()?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    };
    let store = Store::at(&profile)?;
    let chats = store.chats()?;
    let sol = Selection {
        model: Some("gpt-5.6-sol".into()),
        effort: Some("ultra".into()),
        fast: false,
    };
    let small = Selection {
        model: Some("gpt-5.2-codex".into()),
        effort: Some("medium".into()),
        fast: false,
    };
    chats.pick_codex(None, &sol)?;
    let id = chats.create_interactive_codex(cwd, None, None)?;
    chats.pick_codex(None, &small)?;
    let name = id.to_string();
    let assert_call = |prompt: &str, selection: &Selection, resumed: bool| -> io::Result<()> {
        let args = fs::read_to_string(cwd.join("arguments"))?;
        let mut expected = vec!["exec".to_owned()];
        if let Some(level) = &selection.effort {
            expected.extend([
                "--config".into(),
                format!(r#"model_reasoning_effort="{level}""#),
            ]);
        }
        if resumed {
            expected.push("resume".into());
        }
        expected.extend(["--json".into(), "--skip-git-repo-check".into()]);
        if let Some(model) = &selection.model {
            expected.extend(["--model".into(), model.clone()]);
        }
        if resumed {
            expected.push("e0245fbc-40f2-4dfe-b5ea-88f1cfe291c8".into());
        }
        expected.push("-".into());
        assert_eq!(args.lines().collect::<Vec<_>>(), expected);
        assert_eq!(fs::read_to_string(cwd.join("prompt"))?, prompt);
        Ok(())
    };
    run(&["send", &name, "--prompt", "first", "--wait"])?;
    assert_call("first", &sol, false)?;
    let queued = chats.queue_add(id, "second".to_owned())?;
    run(&[
        "queue",
        "send",
        &name,
        &queued.id.to_string(),
        "--revision",
        "1",
    ])?;
    let until = Instant::now() + Duration::from_secs(12);
    while !chats
        .history(id, None, 1)?
        .last()
        .is_some_and(|turn| turn.prompt == "second" && turn.state == "completed")
    {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(30));
    }
    assert_call("second", &sol, true)?;
    store.chats()?.pick_codex(Some(id), &small)?;
    run(&["send", &name, "--prompt", "third", "--wait"])?;
    assert_call("third", &small, true)?;
    chats.options(id, Some(None), None)?;
    run(&["send", &name, "--prompt", "reset", "--wait"])?;
    assert_call("reset", &Selection::default(), true)?;
    let plain = chats.create(cwd, Provider::Codex)?;
    run(&["send", &plain.to_string(), "--prompt", "headless", "--wait"])?;
    assert_call("headless", &Selection::default(), false)?;
    Ok(())
}
