//! Read-only branch comparisons. Only fully qualified local and remote-tracking
//! branch names from the picker can become overrides. Resolve to immutable
//! object IDs before diffing so abbreviated names cannot select a same-named tag.
pub mod branch;
pub mod editor;
pub mod file;
pub mod filters;
pub mod history;
pub mod numstat;
pub mod picture;
pub mod pull_text;

use crate::{
    Changes,
    changes::{bounded_output, complete_patch},
    git, invalid,
};
use std::{
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Base {
    #[default]
    Primary,
    Upstream,
    Branch(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    #[default]
    WorkingTree,
    Committed,
    /// NUL-delimited numstat records, so a large first patch cannot hide later files.
    CommittedFiles,
}

fn root(worktree: &Path) -> io::Result<PathBuf> {
    let path = crate::canonical_path(worktree)?;
    if git::root(&path)?.as_ref() != Some(&path) {
        return Err(invalid("Choose a Git workspace to compare branches."));
    }
    Ok(path)
}

pub(crate) fn command(path: &Path) -> Command {
    quiet(git::git(path))
}

/// `cmd`, which then only reads and starts no file monitor.
pub(crate) fn quiet(mut cmd: Command) -> Command {
    cmd.env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "--no-pager",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.quotePath=false",
        ]);
    cmd
}

/// [`command`] for what reads files of the working tree.
pub(crate) fn files_command(path: &Path) -> io::Result<Command> {
    let mut cmd = command(path);
    cmd.args(filters::off(path, true)?.options);
    Ok(cmd)
}

pub(crate) fn current_head(path: &Path) -> io::Result<Option<String>> {
    let current = command(path)
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .output()?;
    if current.status.success() {
        let id = crate::git::git_line(&current.stdout)?;
        if history::valid_id(id) {
            return Ok(Some(id.into()));
        }
    } else {
        // Only a missing branch ref can mean "no commits". A broken HEAD
        // or missing object must not make every line look newly written.
        let branch = command(path)
            .args(["symbolic-ref", "--quiet", "HEAD"])
            .output()?;
        let name = crate::git::git_line(&branch.stdout)?;
        if branch.status.success()
            && name.starts_with("refs/heads/")
            && command(path)
                .args(["show-ref", "--quiet", "--verify", "--", name])
                .status()?
                .code()
                == Some(1)
        {
            return Ok(None);
        }
    }
    Err(invalid("Could not resolve the current Git commit."))
}

fn name(branch: &str) -> Option<&str> {
    let short = branch.strip_prefix("refs/heads/").or_else(|| {
        branch
            .strip_prefix("refs/remotes/")
            .filter(|s| s.contains('/') && !s.ends_with("/HEAD"))
    })?;
    (!short.is_empty() && !short.starts_with('-') && !short.chars().any(char::is_control))
        .then_some(short)
}

/// Same UTF-8 query limit as Orca's base-ref picker.
pub const SEARCH_QUERY_MAX_BYTES: usize = 2 * 1024;

/// Search already available branches, including those checked out by other
/// worktrees. Keep the query literal and out of Git's option and glob parser.
pub fn search(worktree: &Path, query: &str) -> io::Result<Vec<String>> {
    const LIMIT: usize = 20;
    if query.len() > SEARCH_QUERY_MAX_BYTES {
        return Err(invalid("Search text exceeds 2 KiB."));
    }
    let query = query.trim();
    if query.chars().count() < 2 {
        return Ok(vec![]);
    }
    let path = root(worktree)?;
    let folded = query.to_lowercase();
    let full = folded.starts_with("refs/heads/") || folded.starts_with("refs/remotes/");
    let mut child = command(&path)
        .args([
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname)%09%(symref)",
            "refs/heads/",
            "refs/remotes/",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let lines = BufReader::new(child.stdout.take().unwrap()).split(b'\n');
    let mut matches = vec![];
    let mut error = None;
    for line in lines {
        let line = match line {
            Ok(line) => line,
            Err(e) => {
                error = Some(e);
                break;
            }
        };
        let Ok(line) = std::str::from_utf8(&line) else {
            continue;
        };
        let Some(reference) = line.trim_end_matches('\r').strip_suffix('\t') else {
            continue;
        };
        let Some(short) = name(reference) else {
            continue;
        };
        let target = if full { reference } else { short };
        let candidate = target.to_lowercase();
        // Keep the limit without hiding an exact match behind earlier partial
        // matches, including a remote branch with a same-named local branch.
        let rank = if target == query {
            0
        } else if candidate == folded {
            1
        } else if candidate.starts_with(&folded) {
            2
        } else if !full && candidate.contains(&folded) {
            3
        } else {
            continue;
        };
        let at = matches.partition_point(|(other, _)| *other <= rank);
        if at < LIMIT {
            matches.insert(at, (rank, reference.to_owned()));
            matches.truncate(LIMIT);
        }
    }
    if error.is_some() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    if let Some(error) = error {
        return Err(error);
    }
    if !status.success() {
        return Err(io::Error::other("Could not list branches."));
    }
    Ok(matches.into_iter().map(|(_, name)| name).collect())
}

fn line(path: &Path, args: &[&str]) -> io::Result<String> {
    let bytes = git::checked(command(path).args(args).output()?)?;
    Ok(git::git_line(&bytes)?.trim_end_matches('\r').to_owned())
}

fn tip(path: &Path, reference: &str) -> io::Result<String> {
    let short = name(reference).ok_or_else(|| invalid("Select a local or remote branch."))?;
    line(path, &["show-ref", "--verify", "--hash", "--", reference]).map_err(|_| {
        invalid(format!(
            "Branch {short} is unavailable. Choose another base."
        ))
    })
}

pub(crate) fn resolve(path: &Path, base: &Base) -> io::Result<(String, String)> {
    if let Base::Branch(reference) = base {
        return Ok((reference.clone(), tip(path, reference)?));
    }
    let symbolic = |args: &[&str]| {
        let branch = line(path, args).ok()?;
        let oid = tip(path, &branch).ok()?;
        Some((branch, oid))
    };
    if *base == Base::Upstream
        && let Some(found) = symbolic(&["rev-parse", "--symbolic-full-name", "@{upstream}"])
    {
        return Ok(found);
    }
    symbolic(&["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"])
        .or_else(|| {
            [
                "refs/heads/main",
                "refs/heads/master",
                "refs/remotes/origin/main",
                "refs/remotes/origin/master",
            ]
            .into_iter()
            .find_map(|branch| tip(path, branch).ok().map(|oid| (branch.to_owned(), oid)))
        })
        .ok_or_else(|| invalid("No default base branch found. Choose a branch to compare."))
}

#[derive(Default)]
pub struct Defaults {
    pub reference: Option<String>,
    pub multiple_remotes: bool,
}

/// A repository can have several remotes even when no primary branch is known.
/// Reading their names uses only local configuration and never contacts them.
pub fn defaults(worktree: &Path, upstream: bool) -> io::Result<Defaults> {
    let path = root(worktree)?;
    let base = if upstream {
        Base::Upstream
    } else {
        Base::Primary
    };
    Ok(Defaults {
        reference: resolve(&path, &base).ok().map(|(name, _)| name),
        multiple_remotes: line(&path, &["remote"])
            .is_ok_and(|names| names.lines().nth(1).is_some()),
    })
}

/// Fixed endpoints attached to a branch comparison and its file tabs.
/// The branch can move or disappear between listing a file and opening it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Revision {
    pub reference: String,
    pub merge_base: String,
    pub head: String,
}

fn comparison(path: &Path, base: &Base) -> io::Result<Revision> {
    let (reference, tip) = resolve(path, base)?;
    let head = line(
        path,
        &["rev-parse", "--verify", "--end-of-options", "HEAD^{commit}"],
    )
    .map_err(|_| invalid("Commit a change before comparing branches."))?;
    let merge_base = line(path, &["merge-base", "--all", &tip, &head])
        .map_err(|_| invalid("These branches have no common base. Choose another branch."))?;
    if merge_base.lines().count() != 1 {
        return Err(invalid(
            "These branches have multiple merge bases. Choose another branch.",
        ));
    }
    Ok(Revision {
        reference,
        merge_base,
        head,
    })
}

/// Check the selected branch again when the user commits their selection.
pub fn validate(worktree: &Path, reference: &str) -> io::Result<()> {
    comparison(&root(worktree)?, &Base::Branch(reference.to_owned())).map(drop)
}

/// Return the effective branch name together with the exact patch for this read.
pub fn read(worktree: &Path, base: &Base, scope: Scope) -> io::Result<(String, Changes)> {
    snapshot(worktree, base, scope).map(|(revision, changes)| (revision.reference, changes))
}

/// `files` for a diff that reads files of the working tree.
const DIFF: [&str; 4] = ["diff", "--no-ext-diff", "--no-textconv", "--no-color"];

fn diff(path: &Path, files: bool) -> io::Result<Command> {
    let mut git = if files {
        files_command(path)?
    } else {
        command(path)
    };
    git.args(DIFF);
    Ok(git)
}

fn range(git: &mut Command, target: &Revision, scope: Scope) {
    if scope == Scope::CommittedFiles {
        git.args(["--numstat", "-z", "--find-renames"]);
    }
    git.arg(&target.merge_base);
    if scope != Scope::WorkingTree {
        git.arg(&target.head);
    }
}

pub fn snapshot(worktree: &Path, base: &Base, scope: Scope) -> io::Result<(Revision, Changes)> {
    let path = root(worktree)?;
    let target = comparison(&path, base)?;
    let mut git = diff(&path, scope == Scope::WorkingTree)?;
    range(&mut git, &target, scope);
    git.arg("--");
    Ok((target, bounded_output(git)?))
}

/// The Changes viewer retains checks only for identical sections. Include
/// complete blob IDs and stable file boundaries regardless of a user's
/// abbreviated IDs, display prefixes or submodule log format. The CLI and
/// commit-message generation keep their usual patch format.
pub fn review_patch(
    worktree: &Path,
    view: crate::ChangeView,
    base: &Base,
    scope: Scope,
) -> io::Result<(Option<Revision>, Changes)> {
    use crate::ChangeView;
    if view == ChangeView::Summary {
        return file::status(worktree).map(|changes| (None, changes));
    }
    if view == ChangeView::Branch && scope == Scope::CommittedFiles {
        return snapshot(worktree, base, scope).map(|(revision, list)| (Some(revision), list));
    }
    let path = root(worktree)?;
    let files = match view {
        ChangeView::Branch => scope == Scope::WorkingTree,
        view => view != ChangeView::Staged,
    };
    let mut git = diff(&path, files)?;
    git.args([
        "--full-index",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--submodule=short",
    ]);
    let revision = if view == ChangeView::Branch {
        let target = comparison(&path, base)?;
        range(&mut git, &target, scope);
        Some(target)
    } else {
        if view == ChangeView::Staged {
            git.arg("--cached");
        }
        None
    };
    git.arg("--");
    Ok((revision, complete_patch(git)?))
}
