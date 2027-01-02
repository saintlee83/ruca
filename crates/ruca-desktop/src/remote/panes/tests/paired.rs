//! Drive the desktop harness against the matching local host and one
//! disposable PTY. Only the owner advances the fixture, using marker files.
use super::*;
use crate::remote::tests::paired::pane_host;
use std::{fs, io};

const WAIT: Duration = Duration::from_secs(60);

struct Worker(ruca_sessions::Session);
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.stop();
        let _ = self.0.wait_stopped(Instant::now() + WAIT);
    }
}

fn wait(h: &mut Window, step: &str, done: impl Fn(&Window) -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done(h) {
        let error = h.state().reply.as_ref().and_then(|r| r.as_ref().err());
        assert!(
            Instant::now() < deadline,
            "Timed out waiting for {step}: {error:?}"
        );
        std::thread::sleep(Duration::from_millis(15));
        h.run_steps(1);
    }
    h.run_steps(2);
}

#[test]
#[ignore = "requires the matching ruca-host binary from cargo build --workspace"]
fn recover_the_original_screen_without_input_replay_or_reusing_a_replacement_journal()
-> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let profile = root.join("profile");
    let cwd = root.join("workspace");
    let link = root.join("runtime.link");
    fs::create_dir(&cwd)?;
    let store = ruca_workspace::Store::new(profile.clone());
    let project = store.add_as(&cwd, ruca_workspace::ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&profile)?;
    let binary = std::env::current_exe()?
        .parent()
        .and_then(Path::parent)
        .unwrap()
        .join("ruca-host");
    assert!(binary.symlink_metadata()?.is_file());
    let script = r#"
        test -t 0 || exit 7
        echo once >> launches
        echo before-clear
        while test ! -f continue; do sleep 0.05; done
        echo visible-after-clear
        while test ! -f resized; do sleep 0.05; done
        printf '\033[2J\033[1;1Hresize:\033[1;90HZ\r\n'
        while test ! -f finish; do sleep 0.05; done
        echo final-output
    "#;
    let owner = Worker(sessions.start_for_desktop(
        &cwd,
        &cwd,
        &["/bin/sh".into(), "-c".into(), script.into()],
        &[
            ("HOME".into(), root.as_os_str().into()),
            (
                "XDG_CONFIG_HOME".into(),
                root.join("config").into_os_string(),
            ),
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("GIT_ALLOW_PROTOCOL".into(), "file".into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ],
        &binary,
    )?);
    let terminal = owner.0.id();
    let mut h = remote_window();
    wait(&mut h, "worker output", |_| {
        owner
            .0
            .screen()
            .is_ok_and(|s| String::from_utf8_lossy(&s.bytes).contains("before-clear"))
    });
    let _host = pane_host(&root, &profile, &cwd, &link, terminal)?;
    h.state_mut().destination(link, None);
    h.run_steps(4);
    press(&mut h, "Worktrees");
    wait(&mut h, "worktrees", |h| {
        h.query_by_label("Terminals…").is_some()
    });
    press(&mut h, "Terminals…");
    wait(&mut h, "terminal list", |h| {
        h.query_by_label("Recover pane").is_some()
    });
    h.get_by_label(&terminal.to_string());
    assert!(h.query_by_label_contains("before-clear").is_none());
    press(&mut h, "Recover pane");
    wait(&mut h, "live screen", |h| {
        h.query_by_label_contains("before-clear").is_some()
    });
    h.get_by_label("Live · Read only");
    // This is an owner-side clear. No client command may send it.
    assert!(owner.0.request_clear()?);
    wait(&mut h, "clear", |h| {
        owner.0.cleared_at().is_ok_and(|n| n > 0)
            && h.query_by_label_contains("before-clear").is_none()
            && h.query_by_label("Live · Read only").is_some()
    });
    press(&mut h, "Disconnect");
    assert_eq!(owner.0.info()?.state, ruca_sessions::State::Running);
    fs::write(cwd.join("continue"), "")?;
    press(&mut h, "Retry");
    wait(&mut h, "resumed screen", |h| {
        h.query_by_label_contains("visible-after-clear").is_some()
    });
    assert!(h.query_by_label_contains("before-clear").is_none());
    // The owner narrows the PTY while the shell is quiet. Absolute
    // cursor positioning must then stop at the new right edge.
    let cols = if owner.0.screen()?.cols == 32 { 40 } else { 32 };
    owner.0.resize(20, cols)?;
    wait(&mut h, "owner size", |_| {
        owner
            .0
            .screen()
            .is_ok_and(|s| (s.rows, s.cols) == (20, cols))
    });
    fs::write(cwd.join("resized"), "")?;
    let marker = format!("resize:{}Z", " ".repeat(usize::from(cols) - 8));
    wait(&mut h, "resized terminal output", |h| {
        h.query_by_label_contains(marker.as_str()).is_some()
    });
    fs::write(cwd.join("finish"), "")?;
    wait(&mut h, "history", |h| {
        h.query_by_label("Saved history · Read only").is_some()
    });
    h.get_by_label("Exited");
    h.get_by_label_contains("final-output");
    assert!(h.query_by_label_contains("before-clear").is_none());
    assert_eq!(fs::read_to_string(cwd.join("launches"))?, "once\n");
    assert_eq!(sessions.list()?.len(), 1);
    let journal = profile.join("sessions").join(terminal.to_string());
    press(&mut h, "Close history");
    drop(owner);
    // Snapshot committed WAL data too. The replacement is a valid, readable
    // history with the same UUID, but the running host never approved it.
    let replacement = profile.join("replacement");
    ruca_sessions::owner_directory(&replacement)?;
    let copy = replacement.join("session.sqlite3");
    rusqlite::Connection::open(journal.join("session.sqlite3"))
        .and_then(|db| db.execute("VACUUM INTO ?", [copy.to_str().unwrap()]))
        .map_err(io::Error::other)?;
    fs::File::create_new(replacement.join("owner.lock"))?;
    fs::rename(&journal, profile.join("original"))?;
    fs::rename(replacement, &journal)?;
    let copy = ruca_sessions::terminal_recovery::Target::capture(&store, &project, &cwd, terminal)?
        .into_pane(&store)?;
    assert_eq!(
        copy.describe(&store)?.unwrap().0,
        ruca_sessions::State::Exited
    );
    press(&mut h, "Retry");
    wait(&mut h, "replaced journal refusal", |h| {
        matches!(h.state().reply, Some(Err(_)))
    });
    assert!(h.query_by_label_contains("final-output").is_none());
    assert_eq!(fs::read_to_string(cwd.join("launches"))?, "once\n");
    Ok(())
}
