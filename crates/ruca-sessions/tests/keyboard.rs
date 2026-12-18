//! Probe a detached terminal with no GUI or attached client.
#![cfg(unix)]

use ruca_sessions::{Session, State, Store};
use std::{
    io,
    path::Path,
    thread,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(15);

/// The guard must drop before the temporary profile, including on a test panic.
struct Probe(Session);

impl Drop for Probe {
    fn drop(&mut self) {
        if let Err(err) = self
            .0
            .stop()
            .and_then(|()| self.0.wait_stopped(Instant::now() + Duration::from_secs(5)))
        {
            eprintln!("failed to stop keyboard probe: {err}");
        }
    }
}

#[derive(Debug)]
enum Target {
    Flags(u8),
    CleanExit,
}

impl Probe {
    fn wait(&self, target: Target, deadline: Instant) -> io::Result<()> {
        loop {
            let info = self.0.info()?;
            match info.state {
                State::Running | State::Starting => {
                    if let Target::Flags(flags) = target
                        && self.0.screen()?.keyboard_flags == Some(flags)
                    {
                        return Ok(());
                    }
                }
                State::Exited
                    if matches!(target, Target::CleanExit) && info.exit_code == Some(0) =>
                {
                    return Ok(());
                }
                state => {
                    return Err(io::Error::other(format!(
                        "keyboard probe reached {state:?} waiting for {target:?}, exit {:?}, error {:?}",
                        info.exit_code, info.error
                    )));
                }
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("keyboard probe timed out waiting for {target:?}"),
                ));
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn hidden_terminal_answers_each_live_query_before_device_attributes() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store::at(&tmp.path().join("state"))?;
    let exe = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
    // Query after RIS and on both screens, then append DA, the support check used by
    // terminal libraries. Printing the answers back to the PTY turns CSI ?0u into
    // a new query and races the resulting write against the shell's exit.
    let queries = "\x1b[>31u\x1bc\x1b[?u\x1b[>1u\x1b[?u\x1b[?1049h\x1b[>8u\x1b[=2;2u\x1b[?u\x1b[?1049l\x1b[?u\x1b[c";
    let expected = b"\x1b[?0u\x1b[?1u\x1b[?10u\x1b[?1u\x1b[?1;2c";
    // A one-byte block works with BSD and GNU dd even when reads are split.
    // Wait for the full response under the parent deadline. Only the trailing
    // check for an unexpected extra byte uses the terminal's decisecond timer.
    let script = r#"set -e
stty raw -echo min 1 time 0
printf '%s' "$1"
dd bs=1 count="$2" of=reply 2>counts
stty min 0 time 1
exec dd bs=1 count=1 >>reply 2>>counts"#;
    let probe = Probe(store.start(
        tmp.path(),
        &[
            "/bin/sh".into(),
            "-c".into(),
            script.into(),
            "probe".into(),
            queries.into(),
            expected.len().to_string().into(),
        ],
        exe,
    )?);
    probe.wait(Target::CleanExit, Instant::now() + LIMIT)?;
    assert_eq!(std::fs::read(tmp.path().join("reply"))?, expected);
    assert_eq!(probe.0.transcript()?, queries.as_bytes());
    assert_eq!(store.open(probe.0.id())?.screen()?.keyboard_flags, Some(1));
    Ok(())
}

#[test]
fn live_owner_releases_both_stacks_on_reset() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store::at(&tmp.path().join("state"))?;
    let exe = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
    let script = r#"stty -echo
printf '\033[>8u\033[?1049h\033[>3u'
IFS= read -r answer
printf '\033[?1049hbar\033[?1049l'"#;
    let mut probe = Probe(store.start(
        tmp.path(),
        &["/bin/sh".into(), "-c".into(), script.into()],
        exe,
    )?);
    let deadline = Instant::now() + LIMIT;
    probe.wait(Target::Flags(3), deadline)?;
    assert!(probe.0.request_input_mode_reset()?);
    probe.wait(Target::Flags(0), deadline)?;
    probe.0.send(b"done\r")?;
    probe.wait(Target::CleanExit, deadline)?;
    assert_eq!(probe.0.screen()?.keyboard_flags, Some(0));
    Ok(())
}

#[test]
fn a_timed_out_probe_stops_its_waiting_child_before_the_profile_disappears() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store::at(&tmp.path().join("state"))?;
    let exe = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
    let probe = Probe(store.start(
        tmp.path(),
        &[
            "/bin/sh".into(),
            "-c".into(),
            "stty raw -echo min 1 time 0 && exec dd bs=1 count=1 of=reply 2>counts".into(),
        ],
        exe,
    )?);
    let view = store.open(probe.0.id())?;
    let err = probe.wait(Target::CleanExit, Instant::now()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    drop(probe);
    assert_eq!(view.info()?.state, State::Stopped);
    Ok(())
}
