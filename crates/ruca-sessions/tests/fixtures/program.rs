//! A program that a test writes and then starts.
use std::{fs, io, os::unix::fs::PermissionsExt, path::Path, process::Command};

/// Makes the script at `path` a program, in a new file that this process never opens: what another
/// test starts meanwhile would hold it open for writing, and Linux does not run it then.
pub fn executable(path: impl AsRef<Path>) -> io::Result<()> {
    let path = path.as_ref();
    let written = path.with_added_extension("written");
    fs::rename(path, &written)?;
    fs::set_permissions(&written, fs::Permissions::from_mode(0o700))?;
    let copied = Command::new("/bin/cp").arg(&written).arg(path).status()?;
    assert!(copied.success());
    fs::remove_file(written)
}
