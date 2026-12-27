//! Whole-worktree staging preserves unresolved entries and configured untracked shared links.
use super::{activity, checkout};
use crate::{Project, ProjectKind, Store, git, invalid, repo_hooks::read_single_config, spelling};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use std::{
    collections::BTreeSet,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub(crate) fn normalized(value: &str) -> Option<String> {
    let value = value.trim().replace('\\', "/");
    let value = value
        .strip_prefix("./")
        .unwrap_or(&value)
        .trim_end_matches('/');
    (value.len() <= 4096
        && !value.contains(':')
        && !value.chars().any(char::is_control)
        && !value
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == ".." || s.eq_ignore_ascii_case(".git")))
    .then(|| value.to_owned())
}

pub(crate) fn root(path: &Path) -> io::Result<Dir> {
    let volume = path
        .ancestors()
        .last()
        .ok_or_else(|| invalid("Missing worktree volume"))?;
    let mut dir = Dir::open_ambient_dir(volume, cap_std::ambient_authority())?;
    for name in path.strip_prefix(volume).map_err(io::Error::other)?.iter() {
        dir = dir.open_dir_nofollow(name)?;
        #[cfg(windows)]
        if cap_std::fs::MetadataExt::file_attributes(&dir.dir_metadata()?) & 0x400 != 0 {
            return Err(invalid("Refuse a redirected worktree directory"));
        }
    }
    Ok(dir)
}

impl Store {
    /// Exact owner paths plus orca.yaml worktree.sharedDirectories from the registered primary.
    pub fn shared_link_paths(&self, project: &Project) -> io::Result<BTreeSet<String>> {
        let mut paths: BTreeSet<_> = self
            .repo_settings(&project.path)?
            .symlink_paths
            .into_iter()
            .collect();
        let Some(text) = read_single_config(&root(&project.path)?, "orca.yaml", 256 * 1024)? else {
            return Ok(paths);
        };
        if !text.trim().is_empty() {
            // Other keys, including command text, do not participate in a Git transaction.
            let doc: serde_yaml_ng::Value =
                serde_yaml_ng::from_str(&text).map_err(io::Error::other)?;
            if let Some(rows) = doc["worktree"]["sharedDirectories"].as_sequence() {
                paths.extend(
                    rows.iter()
                        .take(100)
                        .filter_map(|v| v.as_str().and_then(normalized)),
                );
            }
        }
        Ok(paths)
    }

    pub fn set_shared_links(
        &self,
        path: &Path,
        raw: &[String],
    ) -> io::Result<crate::repo_settings::Settings> {
        if raw.len() > 100 {
            return Err(invalid("At most 100 shared link paths are supported"));
        }
        let paths = raw
            .iter()
            .map(|v| normalized(v).ok_or_else(|| invalid("Expected a relative shared link path")))
            .collect::<io::Result<BTreeSet<_>>>()?;
        self.change_catalog(|c| {
            let p = &c.projects[crate::project_index(&c.projects, path)?];
            if p.kind != ProjectKind::Git {
                return Err(invalid("Select a registered Git project"));
            }
            let row = &mut c.repo_settings.entry(p.path.clone()).or_default().settings;
            row.symlink_paths = paths.into_iter().collect();
            Ok(row.clone())
        })
    }
}

/// Tests the directory entry itself, without following either the link or redirected parents.
pub fn is_shared_link(root: &Dir, relative: &str) -> io::Result<bool> {
    let mut dir = root.try_clone()?;
    let mut parts = relative.split('/').peekable();
    while let Some(name) = parts.next() {
        if name.is_empty() || name == "." || name == ".." || name.eq_ignore_ascii_case(".git") {
            return Err(invalid("Invalid shared link path"));
        }
        if parts.peek().is_none() {
            return match dir.symlink_metadata(name) {
                Ok(m) => Ok(m.is_symlink()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(e),
            };
        }
        dir = match dir.open_dir_nofollow(name) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        #[cfg(windows)]
        if cap_std::fs::MetadataExt::file_attributes(&dir.dir_metadata()?) & 0x400 != 0 {
            return Err(invalid("Refuse a linked parent"));
        }
    }
    Ok(false)
}

fn listed(mut cmd: Command, args: &[&str]) -> io::Result<BTreeSet<Vec<u8>>> {
    const MAX: u64 = 32 * 1024 * 1024;
    let mut child = cmd
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut data = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(MAX + 1)
        .read_to_end(&mut data);
    if read.is_err() || data.len() as u64 > MAX {
        let _ = child.kill();
        let _ = child.wait();
        read?;
        return Err(invalid("Too many Git paths for a scoped stage"));
    }
    if !child.wait()?.success() {
        return Err(io::Error::other("Could not enumerate worktree changes"));
    }
    Ok(data
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(<[u8]>::to_vec)
        .collect())
}

/// Stages the tracked changes, with `all` the untracked files too, and of these those in `only`.
pub fn stage(
    worktree: &Path,
    all: bool,
    configured: &BTreeSet<String>,
    only: Option<&[PathBuf]>,
) -> io::Result<()> {
    let mut add = checkout(worktree)?;
    let _activity = activity::begin(worktree)?;
    let conflicts = listed(
        git::git(worktree),
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--relative",
            "--no-renames",
            "--name-only",
            "-z",
            "--diff-filter=U",
        ],
    )?;
    let mut paths = listed(
        git::git(worktree),
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--relative",
            "--no-renames",
            "--name-only",
            "-z",
        ],
    )?;
    if all {
        let dir = root(&crate::canonical_path(worktree)?)?;
        let new = listed(
            git::git(worktree),
            &["ls-files", "--others", "--exclude-standard", "-z"],
        )?;
        let texts = new.iter().filter_map(|name| std::str::from_utf8(name).ok());
        let doubles = spelling::doubles(worktree, texts)?;
        // The link can be written in one way, and named by Git in the other.
        let configured: BTreeSet<_> = configured.iter().map(|l| spelling::composed(l)).collect();
        for name in &new {
            if let Ok(text) = std::str::from_utf8(name)
                && (doubles.contains(text)
                    || configured.contains(&spelling::composed(text))
                        && is_shared_link(&dir, text)?)
            {
                continue;
            }
            paths.insert(name.clone());
        }
    }
    paths.retain(|p| !conflicts.contains(p));
    if let Some(only) = only {
        let only: BTreeSet<_> = only
            .iter()
            .map(|p| p.as_os_str().as_encoded_bytes())
            .collect();
        paths.retain(|p| only.contains(p.as_slice()));
    }
    if paths.is_empty() {
        return Ok(());
    }
    // NUL-separated literal names preserve punctuation and non-UTF-8 filenames. Git publishes one
    // index transaction, even when the worktree has both tracked and untracked changes.
    let mut input = tempfile::tempfile()?;
    for path in paths {
        input.write_all(&path)?;
        input.write_all(&[0])?;
    }
    input.rewind()?;
    git::checked(
        add.args([
            "--literal-pathspecs",
            "add",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ])
        .stdin(input)
        .output()?,
    )?;
    Ok(())
}
