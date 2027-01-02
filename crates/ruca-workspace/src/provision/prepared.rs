//! Prepare only the new project's bytes privately before the destination's exclusive rename.
use super::{INTERRUPTED, initialize_git};
use crate::{ProjectKind, Store, file_import::publish_prepared_directory};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use std::{fs, io};

#[derive(Debug)]
struct GitFailure(&'static str);
impl std::fmt::Display for GitFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for GitFailure {}
pub(super) fn failure(error: io::Error, scoped: bool, commit: bool) -> io::Error {
    if !scoped {
        return error;
    }
    let detail = error.to_string();
    let code = if !commit {
        "gitInitFailed"
    } else if detail.contains("Author identity unknown")
        || detail.contains("unable to auto-detect email")
        || detail.contains("no email was given")
        || detail.contains("empty ident name")
    {
        "gitIdentityMissing"
    } else {
        "initialCommitFailed"
    };
    io::Error::other(GitFailure(code))
}
pub struct PreparedProject {
    scratch: tempfile::TempDir,
}

impl PreparedProject {
    pub fn failure_code(error: &io::Error) -> Option<&'static str> {
        error
            .get_ref()?
            .downcast_ref::<GitFailure>()
            .map(|failed| failed.0)
    }

    pub fn new(store: &Store, kind: ProjectKind) -> io::Result<Self> {
        let scratch = tempfile::Builder::new()
            .prefix(".ruca-project-")
            .tempdir_in(store.profile_dir())?;
        let path = scratch.path().join("project");
        fs::create_dir(&path)?;
        if kind == ProjectKind::Git {
            initialize_git(&path, true, &INTERRUPTED)?;
        }
        Ok(Self { scratch })
    }

    /// Private destination for a checked clone before exclusive publication.
    pub fn staging_path(&self) -> std::path::PathBuf {
        self.scratch.path().join("project")
    }

    /// A supervised transfer may outlive its request. Its owner takes
    /// responsibility for verified, handle-relative cleanup after Git exits.
    pub fn retain_on_drop(&mut self) {
        self.scratch.disable_cleanup(true);
    }

    pub fn directory(&self) -> io::Result<Dir> {
        Dir::open_ambient_dir(self.scratch.path(), cap_std::ambient_authority())?
            .open_dir_nofollow("project")
    }

    /// For an existing empty directory publish only the new .git directory, preserving its inode and ACLs.
    pub fn publish(self, destination: &Dir, name: &str, git_only: bool) -> io::Result<fs::File> {
        let scratch = Dir::open_ambient_dir(self.scratch.path(), cap_std::ambient_authority())?;
        if git_only {
            publish_prepared_directory(
                &scratch.open_dir_nofollow("project")?,
                ".git",
                destination,
                ".git",
            )
        } else {
            publish_prepared_directory(&scratch, "project", destination, name)
        }
    }
}
