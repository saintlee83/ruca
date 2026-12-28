//! Where Ruca looks for the programs it starts for the user, and what these get as their PATH: the
//! one of the login shell, since an app started from the Dock has only the system's folders. The
//! waiting is not for the thread that draws.
use ruca_sessions::chat::shell_env;
use ruca_workspace::{diagnostics, outside_repository};
use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
};

/// The PATH as it is known now, for a program that works in `folder`. The folders of a repository
/// there do not count, whose files are not the user's own.
fn search(folder: &Path) -> Option<OsString> {
    let search = ruca_terminal::agents::search_path()?;
    // Without that a repository of the whole home folder would take the user's programs away.
    let whole = |home: PathBuf| outside_repository(home.as_os_str(), folder).is_none();
    let home = env::home_dir().filter(|home| home.is_absolute() && home.is_dir());
    if cfg!(windows) || home.is_some_and(whole) {
        return diagnostics::absolute(&search).ok();
    }
    outside_repository(&search, folder)
}

/// The program `name` for `folder`, by what is known of the PATH now.
pub(crate) fn find(name: &str, folder: &Path) -> Option<PathBuf> {
    diagnostics::locate(name, &search(folder)?)
}

/// Gives `command` that PATH. On Windows, where no shell is read, it keeps Ruca's own.
pub(crate) fn lend(command: &mut Command, folder: &Path) {
    if cfg!(not(windows))
        && let Some(path) = search(folder)
    {
        command.env("PATH", path);
    }
}

/// Whether the login shell is being read, so that what is missing may still be found.
pub(crate) fn is_read_now() -> bool {
    shell_env::status() == shell_env::Status::Reading
}

/// The argument vector of the user's shell, whose program may be a name: then it is looked for
/// once the login shell was read.
pub(crate) fn shell(mut argv: Vec<OsString>, folder: &Path) -> std::io::Result<Vec<OsString>> {
    if let Some(name) = argv
        .first_mut()
        .filter(|name| !Path::new(name).is_absolute())
    {
        shell_env::settle();
        let known = name.to_string_lossy().into_owned();
        *name = find(&known, folder)
            .ok_or_else(|| std::io::Error::other(format!("Shell not found: {known}")))?
            .into();
    }
    Ok(argv)
}

#[cfg(all(test, unix))]
pub(crate) mod tests;
