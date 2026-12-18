//! Read-only branch comparisons. Only fully qualified local and remote-tracking
//! branch names from the picker can become overrides. Resolve to immutable
//! object IDs before diffing so abbreviated names cannot select a same-named tag.
use crate::{Changes, changes::bounded_output, git, invalid};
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
}

fn root(worktree: &Path) -> io::Result<PathBuf> {
    let path = crate::canonical_path(worktree)?;
    if git::root(&path)?.as_ref() != Some(&path) {
        return Err(invalid("Choose a Git workspace to compare branches."));
    }
    Ok(path)
}

fn command(path: &Path) -> Command {
    let mut cmd = git::git(path);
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

fn name(branch: &str) -> Option<&str> {
    let short = branch.strip_prefix("refs/heads/").or_else(|| {
        branch
            .strip_prefix("refs/remotes/")
            .filter(|s| s.contains('/') && !s.ends_with("/HEAD"))
    })?;
    (!short.is_empty() && !short.starts_with('-') && !short.chars().any(char::is_control))
        .then_some(short)
}

/// Search already available branches, including those checked out by other
/// worktrees. Keep the query literal and out of Git's option and glob parser.
pub fn search(worktree: &Path, query: &str) -> io::Result<Vec<String>> {
    const LIMIT: usize = 20;
    let path = root(worktree)?;
    let query = query.trim().to_lowercase();
    if query.chars().count() < 2 {
        return Ok(vec![]);
    }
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
        let target = if query.starts_with("refs/") {
            reference
        } else {
            short
        };
        if target.to_lowercase().contains(&query) {
            matches.push(reference.to_owned());
            if matches.len() == LIMIT {
                break;
            }
        }
    }
    if matches.len() == LIMIT || error.is_some() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    if let Some(error) = error {
        return Err(error);
    }
    if matches.len() < LIMIT && !status.success() {
        return Err(io::Error::other("Could not list branches."));
    }
    Ok(matches)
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

fn resolve(path: &Path, base: &Base) -> io::Result<(String, String)> {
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

/// The default branch named in the picker, even before a comparison is opened.
pub fn default_ref(worktree: &Path, upstream: bool) -> io::Result<String> {
    resolve(
        &root(worktree)?,
        &if upstream {
            Base::Upstream
        } else {
            Base::Primary
        },
    )
    .map(|(name, _)| name)
}

struct Comparison {
    reference: String,
    merge_base: String,
    head: String,
}

fn comparison(path: &Path, base: &Base) -> io::Result<Comparison> {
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
    Ok(Comparison {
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
    let path = root(worktree)?;
    let target = comparison(&path, base)?;
    let mut git = command(&path);
    git.args(["diff", "--no-ext-diff", "--no-textconv", "--no-color"])
        .arg(target.merge_base);
    if scope == Scope::Committed {
        git.arg(target.head);
    }
    git.arg("--");
    Ok((target.reference, bounded_output(git)?))
}
