//! Turns of a scripted Claude whose processes die under them, as at a restart or a crash.
#![cfg(unix)]
use ruca_sessions::{Store, Uuid, chat::Provider};
use std::{
    collections::BTreeSet,
    env, fs, io,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

#[test]
fn only_turns_whose_worker_died_are_offered_and_each_only_until_it_is_answered() -> io::Result<()> {
    if env::var_os("RUCA_STOPPED_FIXTURE").is_some() {
        return exercise();
    }
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    let claude = dir.join("claude");
    fs::write(
        &claude,
        r#"#!/bin/sh -f
prompt=$(/bin/cat)
s='"session_id":"11111111-1111-4111-8111-111111111111"'
echo '{"type":"assistant",'$s',"message":{"content":[]}}'
case "$prompt" in
  Your*) echo '{"type":"result","subtype":"success","is_error":false,'$s',"result":"done"}' ;;
  *) echo "$$ $PPID" > "$prompt.new"; /bin/mv "$prompt.new" "$prompt"; printf '{"cut'; exec /bin/sleep 90 ;;
esac
"#,
    )?;
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700))?;
    let output = Command::new(env::current_exe()?)
        .env_clear()
        .env("RUCA_STOPPED_FIXTURE", "1")
        .env("HOME", &dir)
        .env("RUCA_HOME", dir.join("profile"))
        .env("PATH", &dir)
        .current_dir(&dir)
        .args([
            "--exact",
            "only_turns_whose_worker_died_are_offered_and_each_only_until_it_is_answered",
            "--nocapture",
        ])
        .output()?;
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

fn until<T>(mut ready: impl FnMut() -> io::Result<Option<T>>) -> io::Result<T> {
    let end = Instant::now() + Duration::from_secs(90);
    loop {
        if let Some(value) = ready()? {
            return Ok(value);
        }
        assert!(Instant::now() < end, "timed out");
        thread::sleep(Duration::from_millis(30));
    }
}

fn exercise() -> io::Result<()> {
    let dir = env::current_dir()?;
    let store = Store::at(&dir.join("profile"))?;
    let none = BTreeSet::new();
    assert!(store.stopped_chats(&none)?.is_empty());
    assert!(!dir.join("profile/sessions/chats.sqlite3").exists());
    let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
    let start = |name: &str| -> io::Result<(Uuid, [i32; 2])> {
        let chats = store.chats()?;
        let id = chats.create(&dir, Provider::Claude)?;
        chats.send(id, name, worker)?;
        let pids = until(|| Ok(fs::read_to_string(dir.join(name)).ok()))?;
        let mut pids = pids.split_whitespace().map(|p| p.parse().unwrap());
        until(|| store.chats()?.thread(id))?;
        Ok((id, [pids.next().unwrap(), pids.next().unwrap()]))
    };
    let kill = |pid: i32, signal| assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
    let (crashed, pids) = start("crashed")?;
    kill(pids[0], libc::SIGSEGV);
    let (provider, pids) = start("provider")?;
    kill(pids[0], libc::SIGTERM);
    let (killed, pids) = start("killed")?;
    kill(pids[0], libc::SIGKILL);
    let (whole, pids) = start("worker")?;
    kill(pids[1], libc::SIGKILL);
    let (stopped, _) = start("stopped")?;
    store.chats()?.cancel(stopped)?;
    let (running, _) = start("running")?;

    let offered = || -> io::Result<Vec<Uuid>> {
        let rows = store.stopped_chats(&none)?;
        Ok(rows.iter().map(|row| row.chat.id).collect())
    };
    until(|| Ok((offered()?.len() == 4).then_some(())))?;
    until(|| {
        let turn = store.chats()?.history(stopped, None, 1)?.pop().unwrap();
        Ok(turn.was_interrupted().then_some(()))
    })?;
    assert_eq!(offered()?, [whole, killed, provider, crashed]);
    let live = store.chats()?.history(running, None, 1)?.pop().unwrap();
    assert_eq!(live.state, "running");
    store.chats()?.cancel(running)?;
    let archived = BTreeSet::from([dir.clone()]);
    assert!(store.stopped_chats(&archived)?.is_empty());

    let rows = store.stopped_chats(&none)?;
    let chats = store.chats()?;
    chats.dismiss_stopped(&rows[3].cut)?;
    assert_eq!(offered()?, [whole, killed, provider]);
    chats.dismiss_stopped(&rows[2].cut)?;
    chats.dismiss_stopped(&rows[1].cut)?;
    assert_eq!(offered()?, [whole]);
    let waiting = chats.queue_add(whole, "newer".into())?;
    assert!(offered()?.is_empty());
    chats.queue_edit(whole, waiting.id, waiting.revision, None)?;
    assert!(chats.continue_interrupted(&rows[0].cut, worker)?.is_some());
    assert_eq!(chats.continue_interrupted(&rows[0].cut, worker)?, None);
    assert!(offered()?.is_empty());
    until(|| {
        let turn = chats.history(whole, None, 1)?.pop().unwrap();
        Ok((turn.state == "completed").then_some(()))
    })?;
    assert!(offered()?.is_empty());
    // The turn that died earlier says nothing about a later one the user stopped.
    chats.send(whole, "later", worker)?;
    until(|| Ok(dir.join("later").exists().then_some(())))?;
    chats.cancel(whole)?;
    until(|| {
        let turn = chats.history(whole, None, 1)?.pop().unwrap();
        Ok(turn.was_interrupted().then_some(()))
    })?;
    assert!(offered()?.is_empty());
    Ok(())
}
