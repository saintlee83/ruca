//! Probe a detached terminal with no GUI or attached client.
#![cfg(unix)]

use ruca_sessions::{State, Store};
use std::{
    io,
    path::Path,
    thread,
    time::{Duration, Instant},
};

fn wait(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready() {
        assert!(Instant::now() < deadline, "keyboard probe timed out");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn hidden_terminal_answers_each_live_query_before_device_attributes() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store::at(&tmp.path().join("state"))?;
    let exe = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
    // Query after RIS and on both screens, then append DA, the support check used by
    // terminal libraries. Bound the raw read so failed probes can also exit.
    let script = r#"stty raw -echo min 0 time 12
printf '\033[>31u\033c\033[?u\033[>1u\033[?u\033[?1049h\033[>8u\033[=2;2u\033[?u\033[?1049l\033[?u\033[c'
reply=$(dd bs=1 count=28 2>/dev/null)
printf 'REPLY<%s>END' "$reply""#;
    let session = store.start(
        tmp.path(),
        &["/bin/sh".into(), "-c".into(), script.into()],
        exe,
    )?;
    wait(|| session.info().unwrap().state == State::Exited);
    let raw = session.transcript()?;
    let expected = b"REPLY<\x1b[?0u\x1b[?1u\x1b[?10u\x1b[?1u\x1b[?1;2c>END";
    assert!(raw.ends_with(expected));
    assert_eq!(store.open(session.id())?.screen()?.keyboard_flags, Some(1));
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
    let mut session = store.start(
        tmp.path(),
        &["/bin/sh".into(), "-c".into(), script.into()],
        exe,
    )?;
    wait(|| session.screen().unwrap().keyboard_flags == Some(3));
    assert!(session.request_input_mode_reset()?);
    wait(|| session.screen().unwrap().keyboard_flags == Some(0));
    session.send(b"done\r")?;
    wait(|| session.info().unwrap().state == State::Exited);
    assert_eq!(session.screen()?.keyboard_flags, Some(0));
    Ok(())
}
