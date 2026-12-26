//! A pane can start at another project's root without changing which
//! desktop tab owns it or the directory used by session control.
use ruca_sessions::{State, Store};
use std::{
    ffi::OsString,
    fs, io,
    path::Path,
    time::{Duration, Instant},
};

#[test]
fn desktop_placement_and_the_actual_start_directory_survive_independently() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("profile");
    let workspace = temp.path().join("one");
    let folder = temp.path().join("two words");
    fs::create_dir(&workspace)?;
    fs::create_dir(&folder)?;
    let workspace = workspace.canonicalize()?;
    fs::write(workspace.join("where.txt"), "owner-only\n")?;
    fs::write(folder.join("where.txt"), "actual-folder\n")?;
    let store = Store::at(&home)?;
    #[cfg(unix)]
    let args = ["/bin/sh", "-c", "cat where.txt; echo $GIVEN"].map(OsString::from);
    #[cfg(windows)]
    let args = ["cmd.exe", "/D", "/Q", "/C", "type where.txt & echo %GIVEN%"].map(OsString::from);
    let session = store.start_for_desktop(
        &workspace,
        &folder,
        &args,
        &[("GIVEN".into(), "for-the-command".into())],
        Path::new(env!("CARGO_BIN_EXE_ruca-session")),
    )?;
    if let Err(error) = session.wait_stopped(Instant::now() + Duration::from_secs(20)) {
        session.stop()?;
        return Err(error);
    }
    let info = session.info()?;
    assert_eq!(info.state, State::Exited);
    assert_eq!(info.exit_code, Some(0));
    let text = ruca_sessions::plain_transcript(&session.transcript()?);
    assert!(text.contains("actual-folder"), "{text:?}");
    assert!(text.contains("for-the-command"), "{text:?}");
    assert!(!text.contains("owner-only"));
    drop(session);
    let reopened = Store::at(&home)?;
    let entries = reopened.list_for_desktop(|_| true)?;
    assert_eq!(entries.len(), 1);
    let (desktop, owner) = &entries[0];
    assert_eq!(desktop.id, info.id);
    assert_eq!(
        owner.as_ref(),
        Some(&ruca_workspace::canonical_path(&workspace)?)
    );
    assert_eq!(desktop.cwd, folder.canonicalize()?);
    assert_eq!(reopened.list()?[0].cwd, desktop.cwd);
    // A placement that cannot be read costs only the placement.
    let file = home.join(format!("sessions/{}/session.sqlite3", info.id));
    rusqlite::Connection::open(file)
        .and_then(|db| db.execute("UPDATE session SET desktop_workspace=x'7b'", []))
        .unwrap();
    let store = Store::at(&home)?;
    assert_eq!(store.list()?[0].cwd, desktop.cwd);
    assert!(store.list_for_desktop(|_| true)?[0].1.is_none());
    Ok(())
}
