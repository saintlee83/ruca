//! Says where to allow a folder that macOS keeps from Ruca after "Don't Allow". All that a read
//! there gives is "Operation not permitted", or what Git makes of that.
use ruca_workspace::reach;
use std::{
    fmt,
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

/// Whether a read failed in the way that macOS refuses one, also when that is explained already.
/// Permissions of a file say "Permission denied" instead.
pub(crate) fn is(error: &io::Error) -> bool {
    const EPERM: i32 = 1;
    cfg!(target_os = "macos") && error.raw_os_error() == Some(EPERM)
        || error.get_ref().is_some_and(|e| e.is::<Refusal>())
}

#[derive(Debug)]
struct Refusal(String);

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refusal {}

fn refusal(place: &str) -> io::Result<()> {
    let why = format!(
        "macOS does not let Ruca read {place}. Allow it for Ruca in System Settings → Privacy & Security → Files & Folders, then try again. macOS may ask to reopen Ruca first."
    );
    Err(io::Error::new(ErrorKind::PermissionDenied, Refusal(why)))
}

/// The place with a switch of its own there that `folder` is in. Other folders are refused for
/// reasons that Files & Folders does not change.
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

    /// The Mac's folder for temporary files is behind a link.
    fn real(folder: &Path) -> PathBuf {
        ruca_workspace::canonical_path(folder).unwrap_or_else(|_| folder.to_owned())
    }

    pub(crate) fn refuse(folder: &Path) {
        REFUSED.lock().unwrap().push(real(folder));
    }

    pub(crate) fn allow(folder: &Path) {
        let folder = real(folder);
        REFUSED.lock().unwrap().retain(|refused| *refused != folder);
    }

    pub(super) fn has(folder: &Path) -> bool {
        let folder = real(folder);
        let refused = REFUSED.lock().unwrap();
        refused.iter().any(|refused| folder.starts_with(refused))
    }
}

#[cfg(test)]
mod tests;
