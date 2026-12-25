//! Read one exact Git change. The stored target is untrusted on session restore.
//! Git's pathspec parser is disabled and the raw record must still name exactly
//! the requested file before its patch can be returned to the viewer.
use super::{Revision, command, files_command, name, root};
use crate::{
    Changes,
    changes::{bounded_output, complete_patch},
    invalid,
};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read},
    path::Path,
    process::Command,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    Staged,
    Unstaged,
    Untracked,
    Committed(Revision),
    /// One historical commit against its first parent, or the empty tree.
    Commit(String),
    /// A single read-only change inside a tracked, initialized gitlink.
    Submodule {
        root: String,
        staged: bool,
        view: SubmoduleView,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubmoduleView {
    Index,
    Working,
    Untracked,
    Commits { from: String, to: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub path: String,
    pub old_path: Option<String>,
    pub source: Source,
}

pub fn valid_path(value: &str) -> bool {
    // Git's -z output has literal forward-slash-separated workspace paths on
    // every platform. Reject lossy names instead of opening a different file.
    !value.contains(['\0', '\r', '\n', '\u{fffd}'])
        && !value.split('/').any(|part| {
            part.is_empty() || matches!(part, "." | "..") || part.eq_ignore_ascii_case(".git")
        })
        && (!cfg!(windows) || !value.contains(['\\', ':']))
}

fn oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Target {
    pub fn valid(&self) -> bool {
        valid_path(&self.path)
            && self.old_path.as_ref().is_none_or(|old| {
                valid_path(old)
                    && old != &self.path
                    && matches!(
                        self.source,
                        Source::Staged
                            | Source::Committed(_)
                            | Source::Commit(_)
                            | Source::Submodule { .. }
                    )
            })
            && match &self.source {
                Source::Submodule { root, staged, view } => {
                    let child = |path: &str| {
                        path.strip_prefix(root.as_str())
                            .and_then(|p| p.strip_prefix('/'))
                            .is_some_and(valid_path)
                    };
                    valid_path(root)
                        && child(&self.path)
                        && self.old_path.as_deref().is_none_or(child)
                        && match view {
                            SubmoduleView::Commits { from, to } => {
                                oid(from) && oid(to) && from != to && from.len() == to.len()
                            }
                            SubmoduleView::Untracked => !*staged && self.old_path.is_none(),
                            _ => !*staged,
                        }
                }
                Source::Commit(id) => oid(id),
                Source::Committed(rev) => {
                    name(&rev.reference).is_some()
                        && oid(&rev.merge_base)
                        && oid(&rev.head)
                        && rev.merge_base.len() == rev.head.len()
                }
                _ => true,
            }
    }

    pub fn read(&self, worktree: &Path) -> io::Result<Changes> {
        if !self.valid() {
            return Err(invalid("Invalid file comparison target."));
        }
        let path = root(worktree)?;
        if let Source::Submodule { root, staged, .. } = &self.source {
            // Restored tabs and stale rows must pass the same ownership,
            // index and advertised-range checks as a freshly expanded row.
            let status = crate::index::submodule::expanded_status(&path, Path::new(root), *staged)?;
            if !status
                .entries
                .iter()
                .filter_map(|e| e.comparison(root, *staged))
                .any(|t| t == *self)
            {
                return Err(outdated());
            }
            let prefix = root.len() + 1;
            let child = Self {
                path: self.path[prefix..].to_owned(),
                old_path: self.old_path.as_ref().map(|p| p[prefix..].to_owned()),
                source: self.source.clone(),
            };
            return child.read_verified(&path.join(root));
        }
        self.read_verified(&path)
    }

    fn read_verified(&self, path: &Path) -> io::Result<Changes> {
        if matches!(
            self.source,
            Source::Untracked
                | Source::Submodule {
                    view: SubmoduleView::Untracked,
                    ..
                }
        ) {
            return untracked(path, &self.path);
        }
        let mut git = if let Source::Commit(id) = &self.source {
            super::history::file_patch(path, id)?
        } else {
            let mut git = match self.source {
                Source::Unstaged
                | Source::Submodule {
                    view: SubmoduleView::Working,
                    ..
                } => files_command(path)?,
                _ => command(path),
            };
            git.args([
                "--literal-pathspecs",
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                // The viewer expects a gitlink patch with a diff --git header,
                // even when the user's usual format is a submodule log or diff.
                "--submodule=short",
                "--raw",
                "--patch",
                "-z",
                "--full-index",
                "--find-renames",
                "--src-prefix=a/",
                "--dst-prefix=b/",
            ]);
            if matches!(self.source, Source::Submodule { .. }) && self.old_path.is_some() {
                // An edited copy source also produces an M record. Have Git
                // select only the pair before capping and validating output.
                git.args(["--find-copies", "--diff-filter=RC"]);
            }
            match &self.source {
                Source::Staged
                | Source::Submodule {
                    view: SubmoduleView::Index,
                    ..
                } => {
                    git.arg("--cached");
                }
                Source::Submodule {
                    view: SubmoduleView::Commits { from, to },
                    ..
                } => {
                    git.args([from, to]);
                }
                Source::Committed(rev) => {
                    git.arg(&rev.merge_base).arg(&rev.head);
                }
                Source::Unstaged
                | Source::Untracked
                | Source::Commit(_)
                | Source::Submodule { .. } => {}
            }
            git.arg("--");
            git
        };
        git.arg(&self.path);
        if let Some(old) = &self.old_path {
            git.arg(old);
        }
        let result = complete_patch(git)?;
        if result.text.is_empty() {
            return Ok(result);
        }
        let (raw, text) = result.text.split_once("\0\0").ok_or_else(outdated)?;
        // A literal directory still matches its descendants. A stale pair of
        // rename paths can now describe two independent changes.
        let (record, paths) = raw.split_once('\0').ok_or_else(outdated)?;
        let renamed = record
            .split_whitespace()
            .last()
            .is_some_and(|s| s.starts_with(['R', 'C']));
        let expected = match &self.old_path {
            Some(old) => format!("{old}\0{}", self.path),
            None => self.path.clone(),
        };
        if renamed != self.old_path.is_some()
            || paths != expected
            || !text.starts_with("diff --git ")
        {
            return Err(outdated());
        }
        Ok(Changes {
            text: text.to_owned(),
            truncated: result.truncated,
        })
    }
}

fn outdated() -> io::Error {
    invalid("This change no longer matches the selected file. Refresh Source Control.")
}

/// The UI needs literal path boundaries, including both sides of rename pairs.
/// Keep the public summary text used by existing CLI consumers unchanged.
pub fn status(worktree: &Path) -> io::Result<Changes> {
    read_status(files_command(&root(worktree)?)?)
}

/// [`status`] with the repository's own filters, as in a terminal: for just before Git starts
/// them anyway, to change the files as the user asked.
pub fn filtered_status(worktree: &Path) -> io::Result<Changes> {
    read_status(command(&root(worktree)?))
}

fn read_status(mut git: Command) -> io::Result<Changes> {
    git.args([
        "status",
        "--porcelain=v1",
        "-z",
        "--branch",
        "--renames",
        "--untracked-files=all",
    ]);
    bounded_output(git)
}

/// Opens a regular file relative to a capability: no link leads out of the workspace.
pub(super) fn regular(worktree: &Path, path: &str) -> io::Result<cap_std::fs::File> {
    let dir = Dir::open_ambient_dir(worktree, cap_std::ambient_authority())?;
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    cap_std::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = dir.open_with(path, &options)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("Only regular files can be compared."));
    }
    Ok(file)
}

fn untracked(worktree: &Path, path: &str) -> io::Result<Changes> {
    let mut git = command(worktree);
    git.args([
        "--literal-pathspecs",
        "ls-files",
        "--others",
        "--exclude-standard",
        "-z",
        "--",
        path,
    ]);
    let listed = bounded_output(git)?;
    if listed.truncated || listed.text != format!("{path}\0") {
        return Err(outdated());
    }
    // Never pass the path to git diff --no-index: that can recurse through
    // directories and is not restricted to a workspace. Cap both input and
    // displayed bytes.
    const LIMIT: usize = 256 * 1024;
    let mut bytes = vec![];
    regular(worktree, path)?
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    let mut text = format!("diff --git a/{path} b/{path}\nnew file\n");
    let mut truncated = bytes.len() > LIMIT;
    if bytes.contains(&0) {
        text.push_str(&format!("Binary files /dev/null and b/{path} differ\n"));
    } else if !bytes.is_empty() {
        let content = String::from_utf8_lossy(&bytes);
        let lines = content.split_inclusive('\n').count();
        text.push_str(&format!(
            "--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{lines} @@\n"
        ));
        for line in content.split_inclusive('\n') {
            text.push('+');
            text.push_str(line);
            if text.len() >= LIMIT {
                break;
            }
        }
        if !text.ends_with('\n') && !truncated {
            text.push_str("\n\\ No newline at end of file\n");
        }
        if text.len() >= LIMIT {
            text.truncate(text.floor_char_boundary(LIMIT));
            truncated = true;
        }
    }
    Ok(Changes { text, truncated })
}
