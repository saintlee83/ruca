//! Reuse a registered primary checkout only when Git can confirm its origin and completion.
use crate::{Project, ProjectKind, canonical_path, git, index::scoped::root, invalid};
use cap_fs_ext::{DirExt, MetadataExt};
use std::{ffi::OsStr, io, path::Path};

fn config(path: &Path, key: &str) -> io::Result<String> {
    let data = git::checked(
        git::git(path)
            .args(["config", "--null", "--get-all", key])
            .output()?,
    )?;
    std::str::from_utf8(data.strip_suffix(&[0]).unwrap_or(&data))
        .ok()
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
        .map(str::to_owned)
        .ok_or_else(|| invalid("Expected one Git configuration value"))
}

pub(super) fn verify(project: &Project, source: Option<&OsStr>) -> io::Result<Project> {
    let source = source
        .filter(|_| project.kind == ProjectKind::Git)
        .ok_or_else(|| invalid("Destination is already registered"))?;
    let path = &project.path;
    let dir = root(path)?;
    let admin = dir.open_dir_nofollow(".git")?;
    if git::root(path)?.as_ref() != Some(path) {
        return Err(invalid(
            "Expected a top-level Git checkout at the saved destination",
        ));
    }
    let head = git::git(path)
        .args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .output()?;
    if !head.status.success() {
        // An empty clone has no commit, but Git writes the origin tracking pair before it returns.
        let branch = git::checked(
            git::git(path)
                .args(["symbolic-ref", "-q", "HEAD"])
                .output()?,
        )?;
        let branch = git::git_line(&branch)?
            .strip_prefix("refs/heads/")
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
            .ok_or_else(|| invalid("Expected a local branch in the empty clone"))?;
        let reference = format!("refs/heads/{branch}");
        if head.status.code() != Some(1)
            || git::git(path)
                .args(["show-ref", "--verify", "--quiet", &reference])
                .output()?
                .status
                .code()
                != Some(1)
            || config(path, &format!("branch.{branch}.remote"))? != "origin"
            || config(path, &format!("branch.{branch}.merge"))? != reference
        {
            return Err(invalid("Could not confirm the empty clone has finished"));
        }
    }
    let origin = config(path, "remote.origin.url")?;
    let local = Path::new(&origin);
    let matches = OsStr::new(&origin) == source
        || local.is_absolute()
            && Path::new(source).is_absolute()
            && canonical_path(local).is_ok_and(|actual| actual.as_os_str() == source);
    let same = |a: &cap_std::fs::Dir, b: &cap_std::fs::Dir| -> io::Result<bool> {
        let (a, b) = (a.dir_metadata()?, b.dir_metadata()?);
        Ok(a.dev() == b.dev() && a.ino() == b.ino())
    };
    let now = root(path)?;
    if !matches || !same(&dir, &now)? || !same(&admin, &now.open_dir_nofollow(".git")?)? {
        return Err(invalid(
            "The saved checkout or its clone origin differs from the requested repository",
        ));
    }
    Ok(project.clone())
}
