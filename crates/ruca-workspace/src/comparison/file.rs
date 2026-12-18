//! Read one exact Git change. The stored target is untrusted on session restore.
//! Git's pathspec parser is disabled and the raw record must still name exactly
//! the requested file before its patch can be returned to the viewer.
use super::{Revision, command, name, root};
use crate::{Changes, changes::bounded_output, invalid};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read},
    path::Path,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    Staged,
    Unstaged,
    Untracked,
    Committed(Revision),
    /// One historical commit against its first parent, or the empty tree.
    Commit(String),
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
                        Source::Staged | Source::Committed(_) | Source::Commit(_)
                    )
            })
            && match &self.source {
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
        if self.source == Source::Untracked {
            return untracked(&path, &self.path);
        }
        let mut git = if let Source::Commit(id) = &self.source {
            super::history::file_patch(&path, id)?
        } else {
            let mut git = command(&path);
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
                "--find-renames",
                "--src-prefix=a/",
                "--dst-prefix=b/",
            ]);
            match &self.source {
                Source::Staged => {
                    git.arg("--cached");
                }
                Source::Committed(rev) => {
                    git.arg(&rev.merge_base).arg(&rev.head);
                }
                Source::Unstaged | Source::Untracked | Source::Commit(_) => {}
            }
            git.arg("--");
            git
        };
        git.arg(&self.path);
        if let Some(old) = &self.old_path {
            git.arg(old);
        }
        let result = bounded_output(git)?;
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
            .is_some_and(|s| s.starts_with('R'));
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
    let mut git = command(&root(worktree)?);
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
    // directories and is not restricted to a workspace. Open a regular file
    // relative to a capability and cap both input and displayed bytes.
    const LIMIT: usize = 256 * 1024;
    let dir = Dir::open_ambient_dir(worktree, cap_std::ambient_authority())?;
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    cap_std::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = dir.open_with(path, &options)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("Only regular untracked files can be compared."));
    }
    let mut bytes = vec![];
    file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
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
