//! A scripted Claude without a sign-in, through the real worker: the message is kept and goes once
//! after the sign-in, and nothing else is sent to it in the meantime.
#![cfg(unix)]
use ruca_sessions::{
    Store,
    chat::{
        Provider,
        schedule::local::{Save, Target, Timing},
    },
};
use std::{
    env, fs, io,
    path::Path,
    process::Command,
    sync::Barrier,
    thread,
    time::{Duration, Instant},
};

#[path = "fixtures/program.rs"]
mod program;

#[test]
fn a_message_waits_for_the_sign_in_and_goes_once() -> io::Result<()> {
    if env::var_os("RUCA_SIGN_IN_FIXTURE").is_some() {
        return exercise();
    }
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    let claude = dir.join("claude");
    fs::write(
        &claude,
        r#"#!/bin/sh -f
prompt=$(/bin/cat)
printf '%s\n' "$prompt" >> prompts
s='"session_id":"11111111-1111-4111-8111-111111111111"'
if [ ! -e signed-in ]; then
  echo '{"type":"assistant",'$s',"error":"authentication_failed","api_error":"no_credential","message":{"model":"<synthetic>","content":[{"type":"text","text":"Not logged in · Please run /login"}]}}'
  echo '{"type":"result","subtype":"success","is_error":true,"api_error":"no_credential","api_error_status":null,'$s',"result":"Not logged in · Please run /login"}'
  exit 1
fi
echo '{"type":"result","subtype":"success","is_error":false,'$s',"result":"done"}'
"#,
    )?;
    program::executable(&claude)?;
    let output = Command::new(env::current_exe()?)
        .env_clear()
        .env("RUCA_SIGN_IN_FIXTURE", "1")
        .env("HOME", &dir)
        .env("RUCA_HOME", dir.join("profile"))
        .env("PATH", &dir)
        .current_dir(&dir)
        .args(["--exact", "a_message_waits_for_the_sign_in_and_goes_once"])
        .arg("--nocapture")
        .output()?;
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

fn exercise() -> io::Result<()> {
    let dir = env::current_dir()?;
    let store = Store::at(&dir.join("profile"))?;
    let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
    let chats = store.chats()?;
    let id = chats.create(&dir, Provider::Claude)?;
    let settled = |chat, turns: usize| -> io::Result<String> {
        let until = Instant::now() + Duration::from_secs(90);
        loop {
            let all = store.chats()?.history(chat, None, 10)?;
            if all.len() == turns && !matches!(all[turns - 1].state.as_str(), "queued" | "running")
            {
                return Ok(all[turns - 1].state.clone());
            }
            assert!(Instant::now() < until, "{all:?}");
            thread::sleep(Duration::from_millis(20));
        }
    };
    let prompts = || fs::read_to_string(dir.join("prompts")).unwrap();
    chats.send(id, "my message", worker)?;
    assert_eq!(settled(id, 1)?, "failed");
    let turn = chats.history(id, None, 1)?.remove(0);
    let error = turn.error.as_deref().unwrap();
    assert!(error.starts_with("Claude is not signed in. Run `claude auth login`"));
    assert!(error.ends_with("\nNot logged in · Please run /login"));
    let lost = chats.signed_out(id)?.unwrap();
    assert!(lost.resendable && lost.ended(turn.session));

    // The agent's own command, for the login that the chat uses.
    let sign_in = chats.sign_in(id)?;
    let argv = ["claude", "auth", "login"].map(|part| match part {
        "claude" => dir.join(part).into_os_string(),
        part => part.into(),
    });
    assert_eq!((&*sign_in.argv, sign_in.variables), (&argv[..], vec![]));
    let account = chats.add_account(Provider::Claude, "work", None)?;
    let bound = chats.create_with_account(&dir, Provider::Claude, Some("work"))?;
    let home = ("CLAUDE_CONFIG_DIR".into(), account.home.into_os_string());
    assert_eq!(chats.sign_in(bound)?.variables, [home]);

    // What is queued and what starts by itself wait.
    chats.queue_add(id, "queued".into())?;
    let upcoming = chats.queue_upcoming(id, 0)?;
    assert_eq!(
        (upcoming.next, upcoming.held),
        (None, Some("the agent is not signed in"))
    );
    let target = Target::Workspace {
        cwd: &dir,
        provider: Provider::Claude,
    };
    let create = Save::Create { enabled: true };
    let job = chats.save_schedule(
        create,
        target,
        "Audit",
        "audit",
        Timing::Interval(3600),
        None,
    )?;
    let db = rusqlite::Connection::open(dir.join("profile/sessions/chats.sqlite3")).unwrap();
    db.execute("UPDATE bot_schedules SET next_ms=unixepoch()*1000-1", [])
        .unwrap();
    let due = chats.schedule_by_id(job.id)?;
    assert!(chats.dispatch_due(worker)?.is_empty());
    assert_eq!(chats.schedule_by_id(job.id)?, due);
    assert!(chats.schedule_history(job.id, 5)?.is_empty());
    assert_eq!(prompts(), "my message\n");

    // Two windows ask at the same time.
    fs::write(dir.join("signed-in"), "")?;
    let gate = Barrier::new(2);
    let again = || -> io::Result<bool> {
        let chats = store.chats()?;
        gate.wait();
        Ok(chats.send_after_sign_in(&lost, worker)?.is_some())
    };
    let sent = thread::scope(|scope| -> io::Result<_> {
        let other = scope.spawn(again);
        Ok([again()?, other.join().unwrap()?])
    })?;
    assert_ne!(sent[0], sent[1]);
    assert_eq!(settled(id, 2)?, "completed");
    assert_eq!(prompts(), "my message\nmy message\n");
    assert_eq!(chats.signed_out(id)?, None);
    assert!(chats.queue_upcoming(id, 0)?.next.is_some());

    // The agent answered, so the automation goes on too.
    let run = chats.dispatch_due(worker)?.remove(0);
    assert_eq!(settled(run.chat.unwrap(), 1)?, "completed");
    assert!(prompts().ends_with("audit\n"));
    Ok(())
}
