mod clone_target;
mod prepared;
pub(crate) mod progress;
pub use prepared::PreparedProject;
pub use progress::CloneProgress;
mod saved_clone;
use crate::{Project, ProjectKind, Store, canonical_path, directory, git, invalid, project_index};
pub use clone_target::{CloneTargetCheck, CloneTargetNames};
use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read, Seek},
    path::{Path, PathBuf},
    process::{Child, Command, Output},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// Set when the process is asked to end: a project under preparation then stops its Git, removes
/// its private folder and fails. So does a new worktree, and a fetch for it. A signal handler can
/// set it.
pub static INTERRUPTED: AtomicBool = AtomicBool::new(false);

const POLL: Duration = Duration::from_millis(20);

fn uninterrupted(stop: &AtomicBool) -> io::Result<()> {
    if stop.load(Ordering::Relaxed) {
        return Err(io::Error::other("Interrupted. No project was created."));
    }
    Ok(())
}

/// Runs Git to its end, or until `stop` is set.
fn run(git: &mut Command, stop: &AtomicBool) -> io::Result<Vec<u8>> {
    watch(git, stop, &mut |_| {}).and_then(git::checked)
}

/// The same for any end of it. `heard` gets what Git said last on standard error whenever there is
/// more of it.
fn watch(git: &mut Command, stop: &AtomicBool, heard: &mut dyn FnMut(&[u8])) -> io::Result<Output> {
    watch_with_grace(git, stop, heard, Duration::ZERO)
}

/// At the terminal Ctrl+C reaches Git too. Let it take back an unfinished
/// checkout before sending another signal that could interrupt that cleanup.
pub(crate) fn terminal_checkout(git: &mut Command, stop: &AtomicBool) -> io::Result<Output> {
    watch_with_grace(git, stop, &mut |_| {}, crate::index::remote::GRACE)
}

fn watch_with_grace(
    git: &mut Command,
    stop: &AtomicBool,
    heard: &mut dyn FnMut(&[u8]),
    grace: Duration,
) -> io::Result<Output> {
    // A server can send any amount of text along.
    const KEPT: usize = 64 * 1024;
    // Files, so that a helper that outlives Git cannot hold up the end as it would with pipes.
    let mut stdout = tempfile::tempfile()?;
    let said = tempfile::NamedTempFile::new()?;
    // Opened again, to read from a place of its own.
    let mut reader = said.reopen()?;
    let mut child = git
        .stdout(stdout.try_clone()?)
        // This takes its name away: Git can say an address with a login in it.
        .stderr(said.into_file())
        .spawn()?;
    let mut stderr = Vec::new();
    let mut listen = || {
        let known = stderr.len();
        let read = reader.read_to_end(&mut stderr);
        if stderr.len() > known {
            stderr.drain(..stderr.len().saturating_sub(KEPT));
            heard(&stderr);
        }
        read
    };
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if stop.load(Ordering::Acquire) {
            break end_after(&mut child, grace)?;
        }
        // One that fails is said below, once Git has ended.
        let _ = listen();
        std::thread::sleep(POLL);
    };
    listen()?;
    // Ctrl+C reaches Git as well, which can end first.
    uninterrupted(stop)?;
    let mut said = Vec::new();
    stdout.rewind()?;
    stdout.read_to_end(&mut said)?;
    Ok(Output {
        status,
        stdout: said,
        stderr,
    })
}

/// Ends a Git that has no process group of its own.
#[cfg(unix)]
pub(crate) fn end(child: &mut Child) -> io::Result<std::process::ExitStatus> {
    end_after(child, Duration::ZERO)
}

#[cfg_attr(not(unix), allow(unused_variables))]
fn end_after(child: &mut Child, grace: Duration) -> io::Result<std::process::ExitStatus> {
    #[cfg(unix)]
    {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        if !grace.is_zero() && crate::interrupt::was_sigint() {
            // A direct signal to Ruca must stop Git promptly too. Forward
            // SIGINT to the child alone. Git may already be handling it,
            // in which case SIGTERM could interrupt its checkout cleanup.
            unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGINT) };
            if let Some(status) = crate::index::remote::ended_within(child, grace)? {
                return Ok(status);
            }
        }
        // Ask a remaining Git process to stop its helpers and remove its
        // files within the same overall deadline.
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
        while std::time::Instant::now() < deadline {
            if let Some(status) = child.try_wait()? {
                return Ok(status);
            }
            std::thread::sleep(POLL);
        }
    }
    child.kill()?;
    child.wait()
}

/// Removes the private folder of a project that failed with `error`.
fn discard(temp: tempfile::TempDir, error: io::Error) -> io::Error {
    // A helper of a stopped Git can write for a moment longer.
    for _ in 0..100 {
        match fs::remove_dir_all(temp.path()) {
            Ok(()) => return error,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return error,
            Err(_) => std::thread::sleep(POLL),
        }
    }
    io::Error::new(
        error.kind(),
        format!(
            "{error}\nCould not remove {}. Delete this folder yourself.",
            temp.path().display()
        ),
    )
}

impl Store {
    /// The host's suggested directory for new projects. Reading it never creates a folder.
    pub fn default_create_parent(&self) -> io::Result<PathBuf> {
        if let Some(path) = self.catalog()?.default_create_parent {
            if !path.is_absolute() {
                return Err(invalid("Saved project parent must be absolute"));
            }
            return Ok(path);
        }
        let home = dirs::home_dir()
            .filter(|p| p.is_absolute())
            .ok_or_else(|| invalid("Set an absolute default project parent"))?;
        Ok(home.join("ruca").join("projects"))
    }

    pub fn set_default_create_parent(&self, parent: Option<PathBuf>) -> io::Result<()> {
        if parent.as_ref().is_some_and(|p| !p.is_absolute()) {
            return Err(invalid("Choose an absolute project parent"));
        }
        self.change_catalog_if(|catalog| {
            let changed = catalog.default_create_parent != parent;
            catalog.default_create_parent = parent;
            Ok(((), changed))
        })
    }

    pub fn create_named_project(&self, name: &str, kind: ProjectKind) -> io::Result<Project> {
        let name = name.trim();
        if Path::new(name).file_name() != Some(std::ffi::OsStr::new(name))
            || name.contains(['/', '\\'])
            || name.chars().any(char::is_control)
            || crate::spelling::is_git(name.as_ref())
        {
            return Err(invalid("Choose a single project directory name"));
        }
        let parent = self.default_create_parent()?;
        fs::create_dir_all(&parent)?;
        self.provision(&parent.join(name), kind, None)
    }

    /// Resolve the parent only. A dangling symlink at the destination still owns that name.
    pub fn new_project_target(&self, path: &Path) -> io::Result<PathBuf> {
        self.plan_project_target(path, None).map(|(path, _)| path)
    }

    fn plan_project_target(
        &self,
        path: &Path,
        source: Option<&OsStr>,
    ) -> io::Result<(PathBuf, Option<Project>)> {
        let target = resolved_target(path)?;
        // Hold registration steady while probing a previously completed clone. Do not hold it during network I/O.
        let lock = source.map(|_| self.catalog_lock()).transpose()?;
        if let Some(guard) = &lock {
            crate::reach::lock_catalog(guard, true)?;
        }
        let projects = self.list()?;
        let saved = match occupancy(&target, &projects)? {
            Occupancy::Missing => None,
            Occupancy::Registered(project) => Some(saved_clone::verify(project, source)?),
            Occupancy::Exists => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Destination already exists",
                ));
            }
        };
        Ok((target, saved))
    }

    pub fn provision(
        &self,
        target: &Path,
        kind: ProjectKind,
        source: Option<&str>,
    ) -> io::Result<Project> {
        self.provision_until(target, kind, source, &INTERRUPTED)
    }

    /// The same, until `stop` is set, which ends only this one as [`INTERRUPTED`] ends all others.
    pub fn provision_until(
        &self,
        target: &Path,
        kind: ProjectKind,
        source: Option<&str>,
        stop: &AtomicBool,
    ) -> io::Result<Project> {
        let source = source.map(|s| clone_source(s, kind)).transpose()?;
        self.provision_from(target, kind, source, stop, &mut |_| {})
    }

    fn provision_from(
        &self,
        target: &Path,
        kind: ProjectKind,
        source: Option<OsString>,
        stop: &AtomicBool,
        progress: &mut dyn FnMut(CloneProgress),
    ) -> io::Result<Project> {
        let (target, saved) = self.plan_project_target(target, source.as_deref())?;
        if let Some(project) = saved {
            return Ok(project);
        }
        let parent = target.parent().expect("validated project parent");
        let temp = tempfile::Builder::new()
            .prefix(".ruca-project-")
            .tempdir_in(parent)?;
        let prepared = if let Some(source) = &source {
            progress::clone(parent, source, temp.path(), stop, progress)
        } else if kind == ProjectKind::Git {
            initialize_git(temp.path(), false, stop)
        } else {
            Ok(())
        };
        if let Err(e) = prepared {
            return Err(discard(temp, e));
        }
        // Publish a complete checkout without replacing a destination created by a racing process.
        let mut published = false;
        self.change_catalog_if(|catalog| {
            if let Some(saved) = catalog.projects.iter().find(|p| p.path == target) {
                return Ok((saved_clone::verify(saved, source.as_deref())?,false));
            }
            let project = Project::local(target.clone(), kind)?;
            // It can have waited for the catalog.
            uninterrupted(stop)?;
            rename_new(temp.path(), &target)?;
            let _ = temp.keep();
            published = true;
            // The disk can spell a name in another way than it was typed, such as a Hangul one.
            let project = canonical_path(&target)
                .and_then(|path| Project::local(path, kind))
                .unwrap_or(project);
            catalog.register(project.clone())?;
            Ok((project,true))
        })
        .map_err(|e| {
            io::Error::new(
                e.kind(),
                if published { format!("Created {}, but registration failed: {e}. Register it using ruca repo add --path with this path.",target.display()) } else { format!("Could not finish provisioning {}: {e}",target.display()) },
            )
        })
    }

    pub fn rename_project(&self, selector: &Path, name: &str) -> io::Result<Project> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 128 || name.chars().any(char::is_control) {
            return Err(invalid("Expected a display name of 1 to 128 characters"));
        }
        self.update(|projects| {
            let i = project_index(projects, selector)?;
            projects[i].name = name.to_owned();
            Ok(projects[i].clone())
        })
    }
}

fn initialize_git(path: &Path, paired: bool, stop: &AtomicBool) -> io::Result<()> {
    let command = || {
        let mut git = git::git(path);
        if paired {
            // Registering a paired project must not launch host Git hooks, signing agents or filesystem monitors.
            let hooks = if cfg!(windows) {
                "core.hooksPath=NUL"
            } else {
                "core.hooksPath=/dev/null"
            };
            git.args([
                "-c",
                hooks,
                "-c",
                "commit.gpgSign=false",
                "-c",
                "core.fsmonitor=false",
            ]);
        }
        git
    };
    let mut init = command();
    init.arg("init");
    if paired {
        init.arg("--template=");
    }
    run(&mut init, stop).map_err(|e| prepared::failure(e, paired, false))?;
    run(
        command().args(["commit", "--allow-empty", "-m", "Initial commit"]),
        stop,
    )
    .map_err(|e| prepared::failure(e, paired, true))?;
    Ok(())
}

enum Occupancy<'a> {
    Missing,
    Registered(&'a Project),
    Exists,
}

fn occupancy<'a>(target: &Path, projects: &'a [Project]) -> io::Result<Occupancy<'a>> {
    let registered = |path: &Path| projects.iter().find(|p| p.path == path);
    if let Some(project) = registered(target) {
        return Ok(Occupancy::Registered(project));
    }
    match fs::symlink_metadata(target) {
        // The disk can spell its name in another way than it was typed.
        Ok(there) if !there.is_symlink() => Ok(canonical_path(target)
            .ok()
            .and_then(|path| registered(&path))
            .map_or(Occupancy::Exists, Occupancy::Registered)),
        Ok(_) => Ok(Occupancy::Exists),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Occupancy::Missing),
        Err(e) => Err(e),
    }
}

fn resolved_target(path: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let parent = directory(
        absolute
            .parent()
            .ok_or_else(|| invalid("Expected a project directory"))?,
    )?;
    let target = parent.join(
        absolute
            .file_name()
            .ok_or_else(|| invalid("Expected a project name"))?,
    );
    if target
        .components()
        .any(|part| crate::spelling::is_git(part.as_os_str()))
    {
        return Err(invalid("Destination is reserved"));
    }
    Ok(target)
}

fn clone_source(source: &str, kind: ProjectKind) -> io::Result<OsString> {
    if kind != ProjectKind::Git
        || source.is_empty()
        || source.starts_with('-')
        || source.chars().any(char::is_control)
    {
        return Err(invalid("Expected a Git repository URL or checkout path"));
    }
    let local = Path::new(source);
    Ok(if local.exists() {
        canonical_path(local)?.into_os_string()
    } else if source.starts_with("https://")
        || source.starts_with("ssh://")
        || !source.contains("://")
            && source.split_once(':').is_some_and(|(host, path)| {
                // On Windows one letter is a drive, for Git too.
                host.len() > usize::from(cfg!(windows))
                    && host
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".@-_".contains(&b))
                    && !path.is_empty()
                    && !path.starts_with(':')
            })
    {
        source.into()
    } else {
        return Err(invalid(
            "Expected an existing local path or an HTTPS or SSH Git remote",
        ));
    })
}

/// Renames an entry within one file system, and fails if `to` exists.
#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios"
))]
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    Ok(renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?)
}
/// The same into an open folder, whatever stands at that folder's path by now.
#[cfg(unix)]
pub fn rename_into(from: &Path, folder: &cap_std::fs::Dir, name: &OsStr) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    Ok(renameat_with(
        CWD,
        from,
        folder,
        name,
        RenameFlags::NOREPLACE,
    )?)
}
/// The way back: out of an open folder, whatever stands at that folder's path by now.
#[cfg(unix)]
pub fn rename_out(folder: &cap_std::fs::Dir, name: &OsStr, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    Ok(renameat_with(
        folder,
        name,
        CWD,
        to,
        RenameFlags::NOREPLACE,
    )?)
}
/// Renames an entry within one file system, and fails if `to` exists.
#[cfg(windows)]
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let wide = |p: &Path| {
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    let (from, to) = (wide(from), wide(to));
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    windows
)))]
pub fn rename_new(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Renaming without replacing is unavailable on this platform",
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_git_that_deletes_for_long_what_it_wrote_is_let_finish() {
        let deletes = "trap 'sleep 7; exit 3' TERM; echo; while :; do sleep 0.1; done";
        let mut child = Command::new("sh")
            .args(["-c", deletes])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = [0];
        let mut out = child.stdout.take().unwrap();
        out.read_exact(&mut ready).unwrap();
        assert_eq!(end(&mut child).unwrap().code(), Some(3));
    }
}
