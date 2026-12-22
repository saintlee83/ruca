//! Exercise the desktop executable with a fresh, empty profile. A CLI
//! probe must return without starting the event loop or writing state.
use std::{
    io,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[test]
fn informational_and_unknown_options_leave_the_profile_unopened() -> io::Result<()> {
    for (option, code) in [
        ("--help", 0),
        ("-V", 0),
        ("--version", 0),
        ("--list", 2),
        ("--unknown", 2),
    ] {
        let temp = tempfile::tempdir()?;
        let profile = temp.path().join("profile");
        let mut child = Command::new(env!("CARGO_BIN_EXE_ruca-desktop"))
            .env("RUCA_HOME", &profile)
            .current_dir(temp.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .arg(option)
            .spawn()?;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = child.try_wait()? {
                assert_eq!(status.code(), Some(code), "{option}");
                break;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("Desktop did not exit for {option}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!profile.exists(), "desktop opened a profile for {option}");
    }
    Ok(())
}
