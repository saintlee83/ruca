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

/// The running window is played by this test: it holds the lock and answers.
#[test]
fn a_second_start_hands_over_its_folder_and_exits_without_a_window() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().join("profile");
    ruca_sessions::Store::at(&profile)?;
    let requests = ruca_sessions::owner_directory(&profile.join("desktop-launches"))?;
    let lock = std::fs::File::create(requests.join("lock"))?;
    lock.lock()?;
    let folder = temp.path().join("folder");
    std::fs::create_dir(&folder)?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_ruca-desktop"))
        .env("RUCA_HOME", &profile)
        .current_dir(&folder)
        .stdin(Stdio::null())
        .arg("inner")
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut open = None;
    let status = loop {
        for entry in std::fs::read_dir(&requests)? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "json") {
                let request: serde_json::Value = serde_json::from_slice(&std::fs::read(&path)?)?;
                open = request["open"].as_str().map(std::path::PathBuf::from);
                std::fs::remove_file(path)?;
            }
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the second start did not exit");
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(status.code(), Some(0));
    let open = open.expect("a request with a folder");
    assert!(open.is_absolute());
    assert_eq!(open.file_name(), Some("inner".as_ref()));
    // The system may spell the temporary folder through a link.
    assert_eq!(
        open.parent().unwrap().canonicalize()?,
        folder.canonicalize()?
    );
    Ok(())
}

/// `ruca open` can race with a start by hand. The window that won keeps its place.
#[test]
fn a_background_start_beside_a_running_window_leaves_it_alone() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let profile = temp.path().join("profile");
    let (requests, lock) = ruca_sessions::desktop::prepare(&profile)?;
    lock.lock()?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_ruca-desktop"))
        .env("RUCA_HOME", &profile)
        .stdin(Stdio::null())
        .arg("--background")
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(90);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the background start did not exit");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(0));
    // Only the lock: no request to come forward.
    assert_eq!(std::fs::read_dir(&requests)?.count(), 1);
    Ok(())
}
