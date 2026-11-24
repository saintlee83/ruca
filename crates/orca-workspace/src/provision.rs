use crate::{Project, ProjectKind, Store, canonical_path, directory, git, invalid, project_index};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

impl Store {
    /// Resolve the parent only. A dangling symlink at the destination still owns that name.
    pub fn new_project_target(&self, path: &Path) -> io::Result<PathBuf> {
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
            .any(|part| part.as_os_str().eq_ignore_ascii_case(".git"))
            || self.list()?.iter().any(|p| p.path == target)
        {
            return Err(invalid("Destination is reserved or already registered"));
        }
        match fs::symlink_metadata(&target) {
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Destination already exists",
            )),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(target),
            Err(e) => Err(e),
        }
    }

    pub fn provision(
        &self,
        target: &Path,
        kind: ProjectKind,
        source: Option<&str>,
    ) -> io::Result<Project> {
        let target = self.new_project_target(target)?;
        let parent = target.parent().expect("validated project parent");
        let temp = tempfile::Builder::new()
            .prefix(".ruca-project-")
            .tempdir_in(parent)?;
        if let Some(source) = source {
            if kind != ProjectKind::Git
                || source.is_empty()
                || source.starts_with('-')
                || source.chars().any(char::is_control)
            {
                return Err(invalid("Expected a Git repository URL or checkout path"));
            }
            let local = Path::new(source);
            let source = if local.exists() {
                canonical_path(local)?.into_os_string()
            } else if source.starts_with("https://")
                || source.starts_with("ssh://")
                || !source.contains("://")
                    && source.split_once(':').is_some_and(|(host, path)| {
                        !host.is_empty()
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
            };
            git::checked(
                git::git(parent)
                    .env("GIT_ALLOW_PROTOCOL", "https:ssh:file")
                    .env("GIT_TERMINAL_PROMPT", "0")
                    .args(["clone", "--no-local", "--"])
                    .arg(source)
                    .arg(temp.path())
                    .output()?,
            )?;
        } else if kind == ProjectKind::Git {
            git::checked(git::git(temp.path()).arg("init").output()?)?;
            git::checked(
                git::git(temp.path())
                    .args(["commit", "--allow-empty", "-m", "Initial commit"])
                    .output()?,
            )?;
        }
        // Publish a complete checkout without replacing a destination created by a racing process.
        let mut published = false;
        self.change_catalog(|catalog| {
            if catalog.projects.iter().any(|p| p.path == target) {
                return Err(invalid("Destination is already registered"));
            }
            let project = Project::local(target.clone(), kind)?;
            publish(temp.path(), &target)?;
            let _ = temp.keep();
            published = true;
            catalog.projects.push(project.clone());
            Ok(project)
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

#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios"
))]
fn publish(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    Ok(renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?)
}
#[cfg(windows)]
fn publish(from: &Path, to: &Path) -> io::Result<()> {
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
fn publish(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Atomic project creation is unavailable on this platform",
    ))
}
