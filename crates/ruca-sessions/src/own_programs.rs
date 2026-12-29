//! Ruca's own commands in the terminals and agents it starts. They get a folder of the profile at
//! the end of their PATH, where nothing of the user's is replaced, and [`VARIABLE`], since a shell's
//! profile can set PATH anew. The folder is the profile's own, so its path holds when the app is
//! updated or moved, or when an AppImage ends and another one runs from another mount.
//!
//! Only `ruca` is in it. `ruca-session` answers permission requests and writes to every chat, and
//! nothing tells a process of the user's from an agent's that wants to pass for one. Leaving it out
//! keeps no agent from it that may run any command: such an agent can find it, and Ruca's files too.
use std::{
    env,
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

/// Names `ruca`, as Orca's ORCA_CLI_COMMAND does.
pub const VARIABLE: &str = "RUCA_CLI_COMMAND";
#[cfg(unix)]
const FOLDER: &str = "bin";

/// What stands beside `program` in every package.
fn beside(program: &Path, name: &str) -> io::Result<PathBuf> {
    let name = format!("{name}{}", env::consts::EXE_SUFFIX);
    let found = ruca_workspace::canonical_path(program)?.with_file_name(name);
    match found.is_file() {
        true => Ok(found),
        false => Err(io::ErrorKind::NotFound.into()),
    }
}

/// Makes `ruca` of `profile` the one beside `program`, for the window that has the profile now. If
/// there is none, that of an earlier window goes.
#[cfg(unix)]
pub fn claim(profile: &Path, program: &Path) -> io::Result<()> {
    match beside(program, "ruca") {
        Ok(ruca) => point(profile, &ruca),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            match std::fs::remove_file(link(profile)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        }
        Err(e) => Err(e),
    }
}

#[cfg(unix)]
fn link(profile: &Path) -> PathBuf {
    profile.join(FOLDER).join("ruca")
}

#[cfg(unix)]
fn point(profile: &Path, ruca: &Path) -> io::Result<()> {
    // Also for a link that is right: in a folder open to others it need not stay so.
    let folder = crate::owner_directory(&profile.join(FOLDER))?;
    let link = link(profile);
    if std::fs::read_link(&link).is_ok_and(|now| now == ruca) {
        return Ok(());
    }
    // Put in place in one step, as a terminal can look for it at any time.
    tempfile::Builder::new()
        .make_in(folder, |path| std::os::unix::fs::symlink(ruca, path))?
        .into_temp_path()
        .persist(link)?;
    Ok(())
}

/// Whether `link` leads to a program of one of `users`, from a folder that is this user's alone. An
/// AppImage leaves a name in `/tmp` that anybody can take once it has ended.
#[cfg(unix)]
fn sound(link: &Path, users: &[u32]) -> bool {
    use std::os::unix::fs::MetadataExt;
    let folder = link.parent().map(crate::private::existing_directory);
    let program = link.metadata();
    folder.is_some_and(|checked| checked.is_ok())
        && program.is_ok_and(|found| found.is_file() && users.contains(&found.uid()))
}

/// The `ruca` for what `program` starts on `profile`.
#[cfg(unix)]
fn ruca(profile: &Path, program: &Path) -> io::Result<PathBuf> {
    let link = link(profile);
    // The window's stays, also for the command line and a scheduler of another version.
    // SAFETY: it only reads this process's user.
    if !sound(&link, &[0, unsafe { libc::geteuid() }]) {
        point(profile, &beside(program, "ruca")?)?;
    }
    Ok(link)
}

/// Links need a right that few have there, so PATH stays as it is.
#[cfg(windows)]
fn ruca(_: &Path, program: &Path) -> io::Result<PathBuf> {
    beside(program, "ruca")
}

/// Gives `command` Ruca's own, for a terminal, an agent or a script that `program` starts on
/// `profile`. Without them it starts all the same.
pub(crate) fn lend(command: &mut Command, profile: &Path, program: &Path) {
    let Ok(ruca) = ruca(profile, program) else {
        command.env_remove(VARIABLE);
        return;
    };
    let set = command.get_envs().find(|(name, _)| *name == "PATH");
    let set = set.and_then(|(_, path)| path.map(ToOwned::to_owned));
    if cfg!(unix)
        && let Some(path) = set.or_else(|| env::var_os("PATH"))
        && let Some(path) = with_last(&path, &ruca)
    {
        command.env("PATH", path);
    }
    command.env(VARIABLE, ruca);
}

/// `path` with the folder of `ruca` at its end, or nowhere if another folder has the same program,
/// as `/usr/bin` of a package. None if that cannot be said, as for an empty one: beside a folder
/// that would mean the working directory.
fn with_last(path: &OsStr, ruca: &Path) -> Option<OsString> {
    let (folder, program) = (ruca.parent()?, ruca.canonicalize().ok()?);
    let mut folders: Vec<_> = env::split_paths(path).filter(|dir| dir != folder).collect();
    let same = |dir: &PathBuf| {
        dir.is_absolute() && (dir.join("ruca").canonicalize()).is_ok_and(|found| found == program)
    };
    if !folders.iter().any(same) {
        folders.push(folder.to_owned());
    }
    (!path.is_empty())
        .then(|| env::join_paths(folders).ok())
        .flatten()
}

/// `path` without what [`lend`] gave this worker, for an agent that gets nothing of the profile.
pub(crate) fn taken_back(path: OsString) -> OsString {
    let ruca = env::var_os(VARIABLE).map(PathBuf::from);
    let mut folders: Vec<_> = env::split_paths(&path).collect();
    if cfg!(windows)
        || folders.last().map(PathBuf::as_path) != ruca.as_deref().and_then(Path::parent)
    {
        return path;
    }
    folders.pop();
    env::join_paths(folders).unwrap_or(path)
}

/// `ruca-session` of this program as a shell takes it, for messages that name a command of it: it
/// is on no PATH, except in Linux packages. None without it, or if no quotes hold its path.
pub fn session_command() -> Option<&'static str> {
    static COMMAND: OnceLock<Option<String>> = OnceLock::new();
    let find = || {
        let program = ruca_workspace::program::path().ok()?;
        quoted(&beside(&program, "ruca-session").ok()?)
    };
    COMMAND.get_or_init(find).as_deref()
}

/// None for a path that no quotes hold in every shell.
fn quoted(path: &Path) -> Option<String> {
    let mut path = path.to_str()?.to_owned();
    if cfg!(windows) {
        // They work in every shell of an agent there.
        path = path.replace('\\', "/");
    }
    if path
        .chars()
        .all(|c| c.is_alphanumeric() || "-_./:".contains(c))
    {
        return Some(path);
    }
    let unsafe_in_quotes = |c: char| c.is_control() || "\"`$!\\".contains(c);
    (!path.contains(unsafe_in_quotes)).then(|| format!("\"{path}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_s_path_is_quoted_where_a_shell_needs_it() {
        let plain = "/opt/ruca/bin/ruca-session";
        assert_eq!(quoted(Path::new(plain)).as_deref(), Some(plain));
        let spaced = "/Applications/My Ruca.app/ruca-session";
        let expected = format!("\"{spaced}\"");
        assert_eq!(quoted(Path::new(spaced)), Some(expected));
        assert_eq!(quoted(Path::new("/a $(b)/ruca-session")), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_folder_is_last_once_and_not_beside_the_same_program() -> io::Result<()> {
        use std::{fs, os::unix::fs::symlink};
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        for folder in ["app", "bin", "package", "theirs"] {
            fs::create_dir(root.join(folder))?;
        }
        for program in ["app/ruca", "theirs/ruca"] {
            fs::write(root.join(program), "")?;
        }
        let ruca = root.join("bin/ruca");
        symlink(root.join("app/ruca"), &ruca)?;
        symlink("../app/ruca", root.join("package/ruca"))?;
        let path = |names: &[&str]| env::join_paths(names.iter().map(|n| root.join(n))).unwrap();
        for (given, made) in [
            (&["x", "y"][..], &["x", "y", "bin"][..]),
            (&["x", "bin", "y"], &["x", "y", "bin"]),
            (&["bin"], &["bin"]),
            (&["x", "package"], &["x", "package"]),
            (&["bin", "package"], &["package"]),
            // Another one stays in front.
            (&["theirs"], &["theirs", "bin"]),
        ] {
            assert_eq!(
                with_last(&path(given), &ruca),
                Some(path(made)),
                "{given:?}"
            );
        }
        assert_eq!(with_last("".as_ref(), &ruca), None);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_others_can_change_or_lead_elsewhere_is_not_given() -> io::Result<()> {
        use std::{fs, os::unix::fs::PermissionsExt};
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let (profile, app) = (root.join("profile"), root.join("app"));
        fs::create_dir(&profile)?;
        fs::create_dir(&app)?;
        fs::write(app.join("ruca"), "")?;
        let program = app.join("ruca-desktop");
        fs::write(&program, "")?;
        let link = ruca(&profile, &program)?;
        // SAFETY: it only reads this process's user.
        let me = unsafe { libc::geteuid() };
        assert!(sound(&link, &[me]));
        assert!(!sound(&link, &[me + 1]), "another user's program");

        let bin = profile.join(FOLDER);
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o777))?;
        assert!(ruca(&profile, &program).is_err());
        assert!(claim(&profile, &program).is_err());
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
        assert_eq!(ruca(&profile, &program)?, link);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_window_takes_the_command_over_and_others_only_a_broken_one() -> io::Result<()> {
        use std::fs;
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let profile = root.join("profile");
        fs::create_dir(&profile)?;
        for app in ["one", "two", "none"] {
            fs::create_dir(root.join(app))?;
            fs::write(root.join(app).join("ruca-desktop"), "")?;
        }
        let program = |app: &str| root.join(app).join("ruca-desktop");
        for app in ["one", "two"] {
            fs::write(root.join(app).join("ruca"), app)?;
        }
        let link = profile.join("bin/ruca");
        let read = || fs::read_to_string(&link).ok();

        assert!(ruca(&profile, &program("none")).is_err());
        assert_eq!(ruca(&profile, &program("one"))?, link);
        assert_eq!(read().as_deref(), Some("one"));
        assert_eq!(ruca(&profile, &program("two"))?, link);
        assert_eq!(read().as_deref(), Some("one"));
        claim(&profile, &program("two"))?;
        assert_eq!(read().as_deref(), Some("two"));

        // As an AppImage's mount that is gone.
        fs::remove_dir_all(root.join("two"))?;
        assert_eq!(read(), None);
        assert_eq!(ruca(&profile, &program("one"))?, link);
        assert_eq!(read().as_deref(), Some("one"));

        // A build without the command does not leave another version's.
        claim(&profile, &program("none"))?;
        assert!(link.symlink_metadata().is_err());
        claim(&profile, &program("none"))?;
        assert_eq!(fs::read_dir(profile.join("bin"))?.count(), 0);
        Ok(())
    }
}
