//! Says where to allow a folder that macOS keeps from Ruca after "Don't Allow". All that a read
//! there gives is "Operation not permitted", or what Git makes of that.
use ruca_workspace::reach;
use std::{
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

/// `error` met in `folder`, or that macOS refuses this folder, if it does.
pub(crate) fn explain(folder: &Path, error: io::Error) -> io::Error {
    // Asking a disk that does not answer would only take as long again.
    if error.kind() == ErrorKind::TimedOut {
        return error;
    }
    check(folder).err().unwrap_or(error)
}

/// Fails only if macOS refuses this folder.
pub(crate) fn check(folder: &Path) -> io::Result<()> {
    #[cfg(test)]
    if stand_in::has(folder) {
        return refusal(&folder.display().to_string());
    }
    if !cfg!(target_os = "macos") {
        return Ok(());
    }
    let looked = folder.to_owned();
    let refused = reach::within(folder, move || {
        let home = std::env::home_dir()?;
        let real = ruca_workspace::canonical_path(&looked).ok();
        let place = place(&looked, &home).or_else(|| place(&real?, &home))?;
        let read = looked.read_dir().map(drop);
        read.is_err_and(|e| is(&e)).then_some(place)
    });
    match refused {
        Ok(Some(place)) => refusal(&place),
        _ => Ok(()),
    }
}

/// Whether a read failed in the way that macOS refuses one. Permissions of a file say "Permission
/// denied" instead.
pub(crate) fn is(error: &io::Error) -> bool {
    const EPERM: i32 = 1;
    cfg!(target_os = "macos") && error.raw_os_error() == Some(EPERM)
}

fn refusal(place: &str) -> io::Result<()> {
    let why = format!(
        "macOS does not let Ruca read {place}. Allow it for Ruca in System Settings → Privacy & Security → Files and Folders, then try again. macOS may ask to reopen Ruca first."
    );
    Err(io::Error::new(ErrorKind::PermissionDenied, why))
}

/// The place with a switch of its own there that `folder` is in. Other folders are refused for
/// reasons that Files and Folders does not change.
fn place(folder: &Path, home: &Path) -> Option<String> {
    for name in ["Documents", "Desktop", "Downloads"] {
        if folder.starts_with(home.join(name)) {
            return Some(format!("your {name} folder"));
        }
    }
    let disk: PathBuf = folder
        .strip_prefix("/Volumes")
        .ok()?
        .iter()
        .take(1)
        .collect();
    (!disk.as_os_str().is_empty()).then(|| format!("the disk {}", disk.display()))
}

/// Folders that count as refused in a test, as only macOS itself can refuse one.
#[cfg(test)]
pub(crate) mod stand_in {
    use super::*;
    use std::sync::Mutex;

    static REFUSED: Mutex<Vec<PathBuf>> = Mutex::new(vec![]);

    pub(crate) fn refuse(folder: &Path) {
        REFUSED.lock().unwrap().push(folder.to_owned());
    }

    pub(super) fn has(folder: &Path) -> bool {
        let real = ruca_workspace::canonical_path(folder).unwrap_or_else(|_| folder.to_owned());
        let refused = REFUSED.lock().unwrap();
        refused
            .iter()
            .any(|r| folder.starts_with(r) || real.starts_with(r))
    }
}

#[cfg(test)]
mod tests;
