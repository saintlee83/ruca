//! One look with the real scheduler and turn worker, and a fake Codex.
#![cfg(unix)]
use ruca_sessions::{
    Store,
    chat::{
        Provider,
        bots::Role,
        schedule::{Options, look_around::Every},
    },
};
use std::{
    fs, io,
    os::unix::fs::PermissionsExt,
    process::Command,
    time::{Duration, Instant},
};

#[test]
fn a_due_look_runs_codex_read_only_and_brings_back_suggestions() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (project, bin, profile) = (root.join("app"), root.join("bin"), root.join("profile"));
    fs::create_dir(&project)?;
    fs::create_dir(&bin)?;
    let agent = bin.join("codex");
    fs::write(
        &agent,
        r#"#!/bin/sh
cat > "$TEST_ROOT/prompt"
printf '%s ' "$@" > "$TEST_ROOT/args"
printf '%s\n' '{"type":"thread.started","thread_id":"2bf93430-f394-4fc1-8769-bb49ee59e99a"}'
printf '%s\n' '{"type":"item.completed","item":{"id":"1","type":"agent_message","text":"I will read the notes."}}'
printf '%s\n' '{"type":"item.completed","item":{"id":"2","type":"agent_message","text":"```json\n{\"suggestions\":[{\"title\":\"Fix the test\",\"why\":\"It fails.\",\"ask\":\"Fix it.\",\"links\":[\"notes\"]}]}\n```"}}'
printf '%s\n' '{"type":"turn.completed","usage":{}}'
"#,
    )?;
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o700))?;
    let chats = Store::at(&profile)?.chats()?;
    let bot = chats.register_bot(
        &project,
        Provider::Codex,
        Role {
            name: "Scout".into(),
            purpose: "Watch this folder.".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    chats.set_look_around(bot, Some(Every::Morning))?;
    chats.set_look_focus(bot, "Failing checks on main")?;
    // The last 8 AM can be longer ago than a late run may start.
    let schedule = chats.look_around(bot)?.schedule.unwrap().id;
    let no_grace = Options {
        grace_minutes: None,
        ..Default::default()
    };
    chats.set_schedule_options(schedule, &no_grace)?;
    rusqlite::Connection::open(profile.join("sessions/chats.sqlite3"))
        .unwrap()
        .execute("UPDATE bot_schedules SET next_ms=1000", [])
        .unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let scheduler = || {
        let out = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .args(["scheduler", "--once"])
            .env("RUCA_HOME", &profile)
            .env("PATH", &path)
            .env("TEST_ROOT", &root)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    scheduler();
    let deadline = Instant::now() + Duration::from_secs(90);
    let look = loop {
        let look = chats.look_around(bot)?;
        if !look.running() {
            break look;
        }
        assert!(Instant::now() < deadline, "the look did not finish");
        std::thread::sleep(Duration::from_millis(30));
    };
    let last = look.last.unwrap();
    assert_eq!(last.state, "completed", "{:?}", last.error);
    assert_eq!(look.suggestions[0].title, "Fix the test");
    assert_eq!(look.suggestions[0].links, ["notes"]);
    assert_eq!(chats.unseen_look_suggestions(bot)?, 1);
    let args = fs::read_to_string(root.join("args"))?;
    for only in [
        "--sandbox read-only",
        "--ignore-user-config",
        "--disable apps --disable plugins",
    ] {
        assert!(args.contains(only), "{args}");
    }
    let prompt = fs::read_to_string(root.join("prompt"))?;
    assert!(
        prompt.contains("Watch this folder.")
            && prompt.contains("Failing checks on main")
            && prompt.contains("```json")
    );
    // Its time has passed: another pass starts nothing.
    scheduler();
    assert_eq!(chats.look_around(bot)?.last.unwrap().id, last.id);
    Ok(())
}
