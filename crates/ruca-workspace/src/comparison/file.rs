//! Read one exact Git change. The stored target is untrusted on session restore.
//! Its paths reach Git as literal ones, and the raw record must still name exactly
//! the requested file before its patch can be returned to the viewer.
use super::{Revision, command, files_command, line, name, root};
use crate::{
    Changes,
    changes::{bounded_output, complete_patch, output_up_to},
    invalid,
    spelling::{self, AS_NAMED},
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
            part.is_empty() || matches!(part, "." | "..") || spelling::is_git(part.as_ref())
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
                            | Source::Unstaged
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
        let git = if let Source::Commit(id) = &self.source {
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
            git.args(PATCH);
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
        verified(git, &self.path, self.old_path.as_deref(), complete_patch)
    }
}

/// The patch of one file, after the record that says which file it is.
const PATCH: [&str; 15] = [
    "--no-literal-pathspecs",
    "-c",
    AS_NAMED,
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
];

/// Runs a command that still lacks its paths, and takes only the patch of exactly these.
fn verified(
    mut git: Command,
    path: &str,
    old_path: Option<&str>,
    read: fn(Command) -> io::Result<Changes>,
) -> io::Result<Changes> {
    let names = || [Some(path), old_path].into_iter().flatten();
    for name in names() {
        git.arg(format!(":(literal){name}"));
        let folder = format!("{name}/");
        // Of a file that became a folder, or was one, only its own change.
        if !names().any(|other| other.starts_with(&folder)) {
            let mut inside = String::new();
            for c in folder.chars() {
                match c {
                    // Git for Windows would take a backslash in front for a separator.
                    '*' | '?' | '[' => inside.extend(['[', c, ']']),
                    '\\' => inside.push_str(r"[\\]"),
                    c => inside.push(c),
                }
            }
            git.arg(format!(":(exclude,glob){inside}**"));
        }
    }
    let result = read(git)?;
    if result.text.is_empty() {
        return Ok(result);
    }
    let (raw, text) = result.text.split_once("\0\0").ok_or_else(outdated)?;
    // A stale pair of rename paths can now describe two independent changes.
    let (record, paths) = raw.split_once('\0').ok_or_else(outdated)?;
    let renamed = record
        .split_whitespace()
        .last()
        .is_some_and(|s| s.starts_with(['R', 'C']));
    let expected = match old_path {
        Some(old) => format!("{old}\0{path}"),
        None => path.to_owned(),
    };
    if renamed != old_path.is_some() || paths != expected || !text.starts_with("diff --git ") {
        return Err(outdated());
    }
    Ok(Changes {
        text: text.to_owned(),
        truncated: result.truncated,
    })
}

/// A tracked file as it is now against `commit`, a full ID.
pub(super) fn since(
    worktree: &Path,
    commit: &str,
    path: &str,
    old_path: Option<&str>,
) -> io::Result<Changes> {
    let mut git = files_command(worktree)?;
    git.args(PATCH).args([commit, "--"]);
    verified(git, path, old_path, complete_patch)
}

/// `git` with what GitHub shows around a change whatever the user's own Git is set to. It takes
/// comments on these lines only.
pub(crate) fn around(git: &mut Command) -> &mut Command {
    // The variable counts for more than the options.
    git.env_remove("GIT_DIFF_OPTS").args([
        "--unified=3",
        "--inter-hunk-context=0",
        "--diff-algorithm=default",
        "--indent-heuristic",
    ])
}

/// One file of a pull request, from commits that are on this computer.
pub(crate) fn pull(
    worktree: &Path,
    [base, head]: [&str; 2],
    path: &str,
    old_path: Option<&str>,
) -> io::Result<Changes> {
    if ![Some(path), old_path].into_iter().flatten().all(valid_path) {
        return Err(invalid("Invalid workspace file path."));
    }
    let root = root(worktree)?;
    if line(&root, &["rev-parse", "--is-shallow-repository"])? == "true" {
        // Without the whole history Git can take an older commit for the merge base.
        return Err(invalid("Only a part of the history is on this computer."));
    }
    // GitHub does not know what `git replace` puts in the place of an object here.
    const AS_COMMITTED: &str = "--no-replace-objects";
    // GitHub compares with the merge base, not with what the base branch is now.
    let base = line(&root, &[AS_COMMITTED, "merge-base", base, head])?;
    let mut git = command(&root);
    git.arg(AS_COMMITTED).args(PATCH);
    around(&mut git).args([&base, head, "--"]);
    verified(git, path, old_path, bounded_output)
}

/// A file with conflicts against both of its sides.
pub(super) fn conflict(worktree: &Path, path: &str) -> io::Result<Changes> {
    let mut git = files_command(worktree)?;
    git.args(["--literal-pathspecs", "-c", AS_NAMED]);
    git.args(super::DIFF).args(["--full-index", "--", path]);
    let result = complete_patch(git)?;
    // Git prints no record before such a patch, so the index has to say whose it is.
    let mut git = command(worktree);
    git.args([
        "--literal-pathspecs",
        "-c",
        AS_NAMED,
        "ls-files",
        "--unmerged",
        "-z",
        "--",
        path,
    ]);
    let stages = bounded_output(git)?.text;
    let mut stages = stages.split_terminator('\0').peekable();
    let same = |stage: &str| stage.split_once('\t').is_some_and(|(_, name)| name == path);
    if stages.peek().is_none() || !stages.all(same) {
        return Err(outdated());
    }
    // Where one side deleted the file there are no lines to combine, and Git only says so.
    let headed = result.text.starts_with("diff --");
    let header = if headed {
        String::new()
    } else {
        format!("diff --cc {path}\n")
    };
    Ok(Changes {
        text: header + &result.text,
        truncated: result.truncated,
    })
}

fn outdated() -> io::Error {
    invalid("This change no longer matches the selected file. Refresh Source Control.")
}

/// The UI needs literal path boundaries, including both sides of rename pairs.
/// Keep the public summary text used by existing CLI consumers unchanged.
pub fn status(worktree: &Path) -> io::Result<Changes> {
    let root = root(worktree)?;
    read_status(&root, files_command(&root)?)
}

/// [`status`] with the repository's own filters, as in a terminal: for just before Git starts
/// them anyway, to change the files as the user asked.
pub fn filtered_status(worktree: &Path) -> io::Result<Changes> {
    let root = root(worktree)?;
    read_status(&root, command(&root))
}

fn read_status(worktree: &Path, mut git: Command) -> io::Result<Changes> {
    git.args([
        "status",
        "--porcelain=v1",
        "-z",
        "--branch",
        "--renames",
        "--untracked-files=all",
    ]);
    // Some twenty thousand files, about as many as a view of all changes lists.
    let mut status = output_up_to(&mut git, 1024 * 1024)?;
    let new = |field: &&str| field.starts_with("?? ");
    let doubles = spelling::doubles(
        worktree,
        status
            .text
            .split_terminator('\0')
            .filter(new)
            .map(|field| &field[3..]),
    )?;
    if !doubles.is_empty() {
        let mut fields = status.text.split_inclusive('\0');
        let mut text = String::new();
        while let Some(field) = fields.next() {
            let name = field.strip_prefix("?? ").map(|n| n.trim_end_matches('\0'));
            if name.is_none_or(|name| !doubles.contains(name)) {
                text.push_str(field);
            }
            // A rename or copy names its source after it.
            if field.get(..2).is_some_and(|code| code.contains(['R', 'C'])) {
                text.push_str(fields.next().unwrap_or_default());
            }
        }
        status.text = text;
    }
    Ok(status)
}

/// Whether Git takes a file for a binary one. It looks no further for a zero byte.
pub(super) fn binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8000)].contains(&0)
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
    let dir = Dir::open_ambient_dir(worktree, cap_std::ambient_authority())?;
    let (mut bytes, mut mode) = (vec![], "");
    if dir.symlink_metadata(path)?.is_symlink() {
        // What a link names is its content to Git. Nobody follows it.
        bytes = (dir.read_link_contents(path)?.into_os_string()).into_encoded_bytes();
        mode = " mode 120000";
    } else {
        regular(worktree, path)?
            .take(LIMIT as u64 + 1)
            .read_to_end(&mut bytes)?;
    }
    let mut text = format!("diff --git a/{path} b/{path}\nnew file{mode}\n");
    let mut truncated = bytes.len() > LIMIT;
    if binary(&bytes) {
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
