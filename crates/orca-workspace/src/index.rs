use super::{canonical_path, git, invalid};
use std::{
    io::{self, Write},
    path::{Component, Path, PathBuf},
    process::Command,
};

fn checkout(path: &Path) -> io::Result<Command> {
    let root = canonical_path(path)?;
    if git::root(&root)?.as_deref() != Some(&root) {
        return Err(invalid("Select the root of a Git worktree"));
    }
    Ok(git::git(&root))
}

fn literal_path(path: &Path) -> bool {
    !path.as_os_str().is_empty() && path.components().all(|c| matches!(c, Component::Normal(_)))
}

pub enum GitInspect<'a> {
    Branches,
    History {
        limit: u16,
        skip: u32,
        path: Option<&'a Path>,
    },
    CommitDiff {
        commit: &'a str,
        path: Option<&'a Path>,
    },
    Blame {
        path: &'a Path,
        lines: Option<(u32, u32)>,
    },
}

pub fn inspect_git(worktree: &Path, view: GitInspect<'_>) -> io::Result<crate::Changes> {
    let mut cmd = checkout(worktree)?;
    cmd.env("GIT_OPTIONAL_LOCKS", "0").args([
        "--literal-pathspecs",
        "--no-pager",
        "-c",
        "color.ui=false",
    ]);
    let path = match view {
        GitInspect::Branches => {
            cmd.args(["branch", "--list", "--verbose", "--no-abbrev"]);
            None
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
            if !matches!(commit.len(), 40 | 64) || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(invalid("Supply the full hexadecimal commit ID"));
            }
            cmd.args([
                "show",
                "--no-ext-diff",
                "--no-textconv",
                "--no-show-signature",
                "--format=fuller",
                "--patch",
            ])
            .arg(format!("{commit}^{{commit}}"));
            path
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
        cmd.arg(path);
    }
    crate::changes::bounded_output(cmd)
}

pub fn stage_paths(worktree: &Path, paths: &[PathBuf], stage: bool) -> io::Result<()> {
    if paths.is_empty() || paths.iter().any(|p| !literal_path(p)) {
        return Err(invalid(
            "Specify one or more paths relative to this worktree",
        ));
    }
    let mut cmd = checkout(worktree)?;
    cmd.arg("--literal-pathspecs");
    if stage {
        cmd.arg("add");
    } else {
        cmd.args(["reset", "-q"]);
    }
    git::checked(cmd.arg("--").args(paths).output()?)?;
    Ok(())
}

pub fn commit_staged(worktree: &Path, message: &str) -> io::Result<String> {
    if message.trim().is_empty() || message.len() > 65536 || message.contains('\0') {
        return Err(invalid(
            "Commit message must contain 1 to 65536 bytes of text",
        ));
    }
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(message.as_bytes())?;
    let out = git::checked(
        checkout(worktree)?
            .args(["commit", "--file"])
            .arg(file.path())
            .output()?,
    )?;
    Ok(String::from_utf8_lossy(&out).trim_end().to_owned())
}
