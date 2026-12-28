pub mod activity;
mod commit_output;
#[cfg(feature = "git-inspection")]
pub mod committed;
pub mod conflict;
pub mod hosted;
mod keep;
pub mod local_files;
pub mod online;
pub mod paused;
pub mod remote;
pub mod scoped;
pub mod stack;
#[cfg(feature = "git-inspection")]
pub mod status;
pub mod stopping;
pub mod submodule;
use online::Online;
use stopping::{Doing, watched};

use super::{
    canonical_path, git, invalid,
    spelling::{self, AS_NAMED},
};
use std::{
    io::{self, Seek, Write},
    path::{Component, Path, PathBuf},
    process::Command,
};

fn checkout_root(path: &Path) -> io::Result<PathBuf> {
    let root = canonical_path(path)?;
    if git::root(&root)?.as_deref() != Some(&root) {
        return Err(invalid("Select the root of a Git worktree"));
    }
    Ok(root)
}

fn checkout(path: &Path) -> io::Result<Command> {
    checkout_root(path).map(|root| git::git(&root))
}

/// Whether `path` is a [`checkout`] or a bare repository, for what touches refs and no files.
fn repository(path: &Path) -> io::Result<()> {
    if git::is_bare(&canonical_path(path)?) {
        return Ok(());
    }
    checkout_root(path).map(drop)
}

/// [`checkout`] for reading what the user did not ask for: the repository's configuration names
/// no program for it.
fn reader(path: &Path) -> io::Result<Command> {
    checkout_root(path).map(|root| crate::comparison::command(&root))
}

fn literal_path(path: &Path) -> bool {
    !path.as_os_str().is_empty() && path.components().all(|c| matches!(c, Component::Normal(_)))
}

pub enum GitInspect<'a> {
    /// The local branches and the remote ones, a line for each: `*` if it is checked out here,
    /// `+` if in any worktree, its commit, its ref, and what that points at if it is symbolic.
    AllBranches,
    Branches,
    /// The names of the remotes.
    Remotes,
    History {
        limit: u16,
        skip: u32,
        path: Option<&'a Path>,
    },
    /// A merge is compared with its first parent.
    CommitDiff {
        commit: &'a str,
        path: Option<&'a Path>,
    },
    Blame {
        path: &'a Path,
        lines: Option<(u32, u32)>,
    },
    /// One line's blame in Git's porcelain form: the commit, its author, mail, time and zone,
    /// and its summary.
    BlameLine {
        path: &'a Path,
        line: u32,
    },
}

pub fn inspect_git(worktree: &Path, view: GitInspect<'_>) -> io::Result<crate::Changes> {
    let mut cmd = checkout(worktree)?;
    cmd.env("GIT_OPTIONAL_LOCKS", "0").args([
        "--literal-pathspecs",
        "--no-pager",
        "-c",
        "color.ui=false",
        "-c",
        "core.quotePath=false",
        "-c",
        "core.fsmonitor=false",
        "-c",
        AS_NAMED,
    ]);
    if !matches!(
        view,
        GitInspect::CommitDiff { .. }
            | GitInspect::Blame { .. }
            | GitInspect::History { path: Some(_), .. }
    ) {
        // Asked by the window itself, as the line's blame that follows the cursor. A partial
        // clone fetches nothing for that.
        cmd.env("GIT_NO_LAZY_FETCH", "1");
    }
    let blame = matches!(
        view,
        GitInspect::Blame { .. } | GitInspect::BlameLine { .. }
    );
    if blame {
        cmd.args(crate::comparison::filters::off(worktree, false)?.options);
    }
    let path = match view {
        GitInspect::Branches | GitInspect::AllBranches | GitInspect::Remotes => {
            cmd.args(match view {
                GitInspect::Branches => &["branch", "--list", "--verbose", "--no-abbrev"][..],
                // Without --verbose, which compares every branch with its upstream.
                GitInspect::AllBranches => &[
                    "branch",
                    "--list",
                    "--all",
                    "--no-column",
                    "--format=%(HEAD)%(if)%(worktreepath)%(then)+%(else)-%(end)%(objectname) %(refname) %(symref)",
                ],
                _ => &["remote"],
            });
            // Each of them can be the one that is looked for, so none is cut off.
            let text = git::checked(cmd.output()?)?;
            return Ok(crate::Changes {
                text: String::from_utf8_lossy(&text).into_owned(),
                truncated: false,
            });
        }
        GitInspect::History { limit, skip, path } => {
            if !(1..=1000).contains(&limit) {
                return Err(invalid("Choose a history limit of 1 to 1000 commits"));
            }
            cmd.args(["log", "--no-show-signature", "--format=%H %aI %an %s"])
                .arg(format!("--max-count={limit}"))
                .arg(format!("--skip={skip}"));
            path
        }
        GitInspect::CommitDiff { commit, path } => {
            let commit = pinned_commit(worktree, commit)?;
            cmd.args([
                // The user's own settings must not hide what a merge or a first commit brought.
                "-c",
                "log.diffMerges=separate",
                "show",
                "--root",
                "--no-ext-diff",
                "--no-textconv",
                "--no-show-signature",
                "--format=fuller",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                // A merge without conflicts would show nothing: compare it with its first parent.
                "-m",
                "--first-parent",
                "--patch",
                "--full-index",
            ])
            .arg(format!("{commit}^{{commit}}"));
            path
        }
        GitInspect::BlameLine { path, line } => {
            if line == 0 {
                return Err(invalid("Blame requires a positive line"));
            }
            cmd.args(["blame", "--no-textconv", "--porcelain", "-L"])
                .arg(format!("{line},{line}"));
            Some(path)
        }
        GitInspect::Blame { path, lines } => {
            cmd.args(["blame", "--no-textconv", "-l", "--date=iso-strict"]);
            if let Some((start, end)) = lines {
                if start == 0 || end < start {
                    return Err(invalid("Blame requires a positive inclusive line range"));
                }
                cmd.args(["-L", &format!("{start},{end}")]);
            }
            Some(path)
        }
    };
    cmd.arg("--");
    if let Some(path) = path {
        if !literal_path(path) {
            return Err(invalid("Specify a path relative to this worktree"));
        }
        let names = spelling::names(worktree, &[path])?;
        // A blame is of one file.
        cmd.args(&names[if blame { names.len() - 1 } else { 0 }..]);
    }
    crate::changes::bounded_output(cmd)
}

/// Takes the paths from [`listed`] ones: thousands are too long for a command line.
const LISTED: [&str; 2] = ["--pathspec-from-file=-", "--pathspec-file-nul"];

/// The names for a command's standard input. Its zero bytes keep all that a name can hold.
fn listed<'a>(names: impl IntoIterator<Item = &'a [u8]>) -> io::Result<std::fs::File> {
    let mut input = tempfile::tempfile()?;
    for name in names {
        input.write_all(name)?;
        input.write_all(&[0])?;
    }
    input.rewind()?;
    Ok(input)
}

pub fn stage_paths(worktree: &Path, paths: &[PathBuf], stage: bool) -> io::Result<()> {
    if paths.is_empty() || paths.iter().any(|p| !literal_path(p)) {
        return Err(invalid(
            "Specify one or more paths relative to this worktree",
        ));
    }
    let root = checkout_root(worktree)?;
    let git = |options: &[&str], paths: &[PathBuf]| {
        let mut cmd = git::git(&root);
        cmd.arg("--literal-pathspecs").args(options);
        let names = paths.iter().map(|path| path.as_os_str().as_encoded_bytes());
        git::checked(cmd.args(LISTED).stdin(listed(names)?).output()?).map(drop)
    };
    let _mutation = activity::begin(worktree)?;
    if !stage {
        let names = spelling::names(&root, paths)?;
        return git(&["-c", AS_NAMED, "reset", "-q"], &names);
    }
    // Git composes the names of new files on macOS, but not the name that it has in parts.
    let (mut composed, mut in_parts) = (vec![], vec![]);
    for (path, found) in paths.iter().zip(spelling::in_index(&root, paths)?) {
        match found {
            Some(name) if spelling::in_parts(&name) => in_parts.push(name),
            found => composed.push(found.unwrap_or_else(|| path.clone())),
        }
    }
    // Git would take a conflict for settled with its markers still in the file.
    for (path, unmerged) in conflict::unmerged(&root)? {
        let mut named = composed.iter().chain(&in_parts);
        // Both without the bytes that are no text.
        if named.any(|name| Path::new(&path).starts_with(&*name.to_string_lossy()))
            && let Some(left) = conflict::markers::left(&root, &path, &unmerged)?
        {
            return Err(io::Error::other(left));
        }
    }
    if !composed.is_empty() {
        git(&["add"], &composed)?;
    }
    if !in_parts.is_empty() {
        git(&["-c", AS_NAMED, "add"], &in_parts)?;
    }
    Ok(())
}

/// Stage the worktree's tracked changes and its untracked, unignored paths, or those of them in
/// `only`, but not the links its project shares between worktrees.
pub fn stage_worktree(
    store: &crate::Store,
    worktree: &Path,
    only: Option<&[PathBuf]>,
) -> io::Result<()> {
    let primary = git::primary_root(canonical_path(worktree)?).ok();
    let project = (store.list()?.into_iter()).find(|p| Some(&p.path) == primary.as_ref());
    let links = match project {
        Some(project) => store.shared_link_paths(&project).map_err(|e| {
            io::Error::other(format!(
                "Nothing was staged. Could not read the project's shared links from its orca.yaml: {e}"
            ))
        })?,
        None => Default::default(),
    };
    scoped::stage(worktree, true, &links, only)
}

pub fn validate_commit_message(message: &str) -> io::Result<()> {
    if message.trim().is_empty() || message.len() > 65536 || message.contains('\0') {
        return Err(invalid(
            "Commit message must contain 1 to 65536 bytes of text",
        ));
    }
    Ok(())
}

/// Every staged change with the full IDs of its contents, to tell whether it is still the same.
/// Takes no lock.
pub fn staged_changes(worktree: &Path) -> io::Result<Vec<u8>> {
    let raw = ["diff", "--cached", "--raw", "-z", "--no-abbrev"];
    let whole = ["--no-renames", "--ignore-submodules=none", "--"];
    git::checked(checkout(worktree)?.args(raw).args(whole).output()?)
}

pub fn commit_staged(worktree: &Path, message: &str) -> io::Result<String> {
    commit_staged_online(worktree, message, None)
}

/// [`commit_staged`] that `online` can stop: the error is then of the kind `Interrupted`, and a
/// [`stopping::Stopped`] says how things are.
pub fn commit_staged_online(
    worktree: &Path,
    message: &str,
    online: Option<&Online>,
) -> io::Result<String> {
    validate_commit_message(message)?;
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(message.as_bytes())?;
    let mut cmd = checkout(worktree)?;
    let _mutation = activity::begin(worktree)?;
    // Git would take it, without the author and message of the patch.
    activity::no_am(worktree, "committing")?;
    cmd.args(["commit", "--file"]).arg(file.path());
    watched(worktree, online, Doing::Commit(message), || {
        // It ends a merge, and brings back what that set aside. The commit is made all the same.
        let (said, kept) = keep::aside(worktree, || commit_output::run(cmd, online));
        Ok(match kept {
            Some(kept) => format!("{}\nGit made the commit, but {kept}", said?),
            None => said?,
        })
    })
}

fn check_oid(id: &str) -> io::Result<()> {
    if !matches!(id.len(), 40 | 64) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("Supply the full hexadecimal commit ID"));
    }
    Ok(())
}

fn pinned_commit(worktree: &Path, input: &str) -> io::Result<String> {
    pinned_object(worktree, input, "commit")
}

fn pinned_object(worktree: &Path, input: &str, kind: &str) -> io::Result<String> {
    check_oid(input)?;
    let output = git::checked(
        git::git(worktree)
            .args([
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{input}^{{{kind}}}"),
            ])
            .output()?,
    )?;
    let resolved = git::git_line(&output)?;
    if !resolved.eq_ignore_ascii_case(input) {
        return Err(invalid(
            "Supply the complete object ID of a commit in this repository",
        ));
    }
    Ok(resolved.to_owned())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SequenceOperation {
    CherryPick,
    Revert,
    Merge,
    Rebase,
    Am,
}

pub enum BranchAction<'a> {
    Create {
        name: &'a str,
        start: &'a str,
    },
    /// A new branch the checkout moves to. Git makes none when it refuses the move.
    CreateAndSwitch {
        name: &'a str,
        start: &'a str,
    },
    Switch {
        name: &'a str,
    },
    Detach {
        commit: &'a str,
    },
    FastForward {
        commit: &'a str,
    },
    CherryPick {
        commit: &'a str,
    },
    Revert {
        commit: &'a str,
    },
    Merge {
        commit: &'a str,
    },
    Rebase {
        base: &'a str,
    },
    /// Goes on, and first does again a step that Git could not do.
    Continue(SequenceOperation),
    /// Leaves the step out that it stopped at.
    Skip(SequenceOperation),
    Abort(SequenceOperation),
}

/// The Git command that continues or aborts a stopped operation, keeping Git's prepared message.
pub fn sequence_command(
    worktree: &Path,
    kind: SequenceOperation,
    abort: bool,
) -> io::Result<Command> {
    step_command(worktree, kind, if abort { "--abort" } else { "--continue" })
}

fn step_command(worktree: &Path, kind: SequenceOperation, step: &str) -> io::Result<Command> {
    let (operation, name) = match kind {
        SequenceOperation::CherryPick => ("cherry-pick", "cherry-pick"),
        SequenceOperation::Revert => ("revert", "revert"),
        SequenceOperation::Merge => ("merge", "merge"),
        SequenceOperation::Rebase => ("rebase", "rebase"),
        SequenceOperation::Am => ("am", "git am"),
    };
    let mut cmd = checkout(worktree)?;
    // Git itself refuses a rebase that there is not.
    if name != "rebase" && activity::conflict_operation(worktree)? != name {
        return Err(invalid(format!(
            "No conflicted {operation} to resume or abort"
        )));
    }
    cmd.env("GIT_EDITOR", "true").args([operation, step]);
    Ok(cmd)
}

/// Operate on a registered checkout. Git owns its ref locks, hooks and conflict recovery.
pub fn change_branch(worktree: &Path, action: BranchAction<'_>) -> io::Result<String> {
    change_branch_online(worktree, action, None)
}

/// [`change_branch`] that `online` can stop, as [`commit_staged_online`] says.
pub fn change_branch_online(
    worktree: &Path,
    action: BranchAction<'_>,
    online: Option<&Online>,
) -> io::Result<String> {
    let mut cmd = checkout(worktree)?;
    let mut result_ref = String::from("HEAD");
    if let BranchAction::FastForward { .. }
    | BranchAction::CherryPick { .. }
    | BranchAction::Revert { .. }
    | BranchAction::Merge { .. } = action
    {
        // Git would do these, and then an abort could not take the patches off the branch again.
        activity::no_am(worktree, "adding other commits")?;
    }
    match action {
        BranchAction::Create { name, start } | BranchAction::CreateAndSwitch { name, start } => {
            git::check_branch(worktree, name)?;
            if name == "@" || name.contains(char::is_whitespace) {
                return Err(invalid("Expected a valid new branch name"));
            }
            let start = pinned_object(worktree, start, "object")?;
            let start = format!("{start}^{{commit}}");
            if matches!(action, BranchAction::CreateAndSwitch { .. }) {
                cmd.args(["switch", "--no-track", "--create", name, &start]);
            } else {
                cmd.args(["branch", "--no-track", "--", name, &start]);
            }
            result_ref = format!("refs/heads/{name}");
        }
        BranchAction::Switch { name } => {
            git::check_branch(worktree, name)?;
            git::checked(
                git::git(worktree)
                    .args(["show-ref", "--verify", &format!("refs/heads/{name}")])
                    .output()?,
            )?;
            cmd.args(["switch", "--no-guess", "--", name]);
        }
        BranchAction::Detach { commit } => {
            let commit = pinned_commit(worktree, commit)?;
            cmd.args(["switch", "--detach", &commit]);
        }
        BranchAction::FastForward { commit } => {
            let commit = pinned_commit(worktree, commit)?;
            keep::from_merge(worktree, &commit)?;
            cmd.args(["merge", "--ff-only", "--no-edit", &commit]);
        }
        BranchAction::CherryPick { commit } => {
            let commit = pinned_commit(worktree, commit)?;
            cmd.args(["cherry-pick", &commit]);
        }
        BranchAction::Revert { commit } => {
            let commit = pinned_commit(worktree, commit)?;
            cmd.args(["revert", "--no-edit", &commit]);
        }
        BranchAction::Merge { commit } => {
            let commit = pinned_commit(worktree, commit)?;
            keep::from_merge(worktree, &commit)?;
            cmd.args(["merge", "--no-edit", &commit]);
        }
        BranchAction::Rebase { base } => {
            let base = pinned_commit(worktree, base)?;
            // Git would do it, and forget a merge that is not finished.
            activity::nothing_stopped(worktree)?;
            keep::from_rebase(worktree, &base)?;
            // Git keeps the messages it prepares, as when a rebase is continued.
            cmd.env("GIT_EDITOR", "true").args(["rebase", &base]);
        }
        BranchAction::Continue(kind) => cmd = step_command(worktree, kind, "--continue")?,
        BranchAction::Skip(kind) => cmd = step_command(worktree, kind, "--skip")?,
        BranchAction::Abort(kind) => {
            cmd = step_command(worktree, kind, "--abort")?;
            if kind == SequenceOperation::Rebase {
                paused::check_abort(worktree)?;
            }
        }
    }
    let _mutation = activity::begin(worktree)?;
    let doing = match action {
        BranchAction::Create { .. }
        | BranchAction::CreateAndSwitch { .. }
        | BranchAction::Switch { .. }
        | BranchAction::Detach { .. } => Doing::Switch,
        BranchAction::FastForward { .. } | BranchAction::Merge { .. } => {
            Doing::Bring("merge", "merged")
        }
        BranchAction::CherryPick { .. } => Doing::Bring("cherry-pick", "cherry-picked"),
        BranchAction::Revert { .. } => Doing::Bring("revert", "reverted"),
        BranchAction::Rebase { .. } => Doing::Bring("rebase", "rebased"),
        BranchAction::Continue(_) | BranchAction::Skip(_) | BranchAction::Abort(_) => Doing::GoOn,
    };
    watched(worktree, online, doing, || {
        if let BranchAction::Continue(kind) = action {
            paused::again(worktree, kind, online)?;
        }
        // A merge that stops at a conflict names it on standard output alone.
        keep::uncommitted(worktree, || commit_output::run(cmd, online))
    })?;
    let result = git::checked(
        git::git(worktree)
            .args(["rev-parse", "--verify", &result_ref])
            .output()?,
    )?;
    let id = std::str::from_utf8(&result)
        .map_err(io::Error::other)?
        .trim_end();
    check_oid(id)?;
    Ok(id.into())
}
