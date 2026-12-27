//! The bytes of one side of a changed picture.
use super::{
    command,
    file::{regular, valid_path},
    history::valid_id,
    line, root,
};
use crate::{changes::bounded_bytes, invalid, spelling::AS_NAMED};
use std::{
    io::{self, Read},
    path::Path,
};

const LIMIT: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Side {
    /// The object a patch names.
    Blob(String),
    Commit(String),
    Index,
    Working,
    /// A pull request's file: at its head or, with `base`, where it left that commit's branch.
    Pull {
        base: Option<String>,
        head: String,
        path: String,
    },
}

/// Everything here comes from objects on this computer, also in a partial clone.
fn pull_object(repo: &Path, base: Option<&str>, head: &str, path: &str) -> io::Result<String> {
    if !valid_id(head) || !base.is_none_or(valid_id) || !valid_path(path) {
        return Err(invalid("Invalid Git object ID."));
    }
    let object = match base {
        // GitHub compares with the merge base, not with what the base branch is now.
        Some(base) => format!("{}:{path}", line(repo, &["merge-base", base, head])?),
        None => format!("{head}:{path}"),
    };
    line(repo, &["-c", AS_NAMED, "cat-file", "-t", &object])?;
    Ok(object)
}

/// `path` is relative to the workspace, also for a file in the submodule at `submodule`.
pub fn read(
    worktree: &Path,
    submodule: Option<&str>,
    side: &Side,
    path: &str,
) -> io::Result<Vec<u8>> {
    if !valid_path(path) {
        return Err(invalid("Invalid workspace file path."));
    }
    let top = root(worktree)?;
    let (bytes, truncated) = if *side == Side::Working {
        let mut bytes = vec![];
        regular(&top, path)?
            .take(LIMIT as u64 + 1)
            .read_to_end(&mut bytes)?;
        let truncated = bytes.len() > LIMIT;
        (bytes, truncated)
    } else {
        let (repo, path) = match submodule {
            None => (top, path),
            Some(sub) => {
                let inner = path.strip_prefix(sub).and_then(|p| p.strip_prefix('/'));
                let repo = root(&top.join(sub))?;
                let inner = inner.filter(|_| valid_path(sub) && repo.starts_with(&top));
                (
                    repo,
                    inner.ok_or_else(|| invalid("Invalid submodule path."))?,
                )
            }
        };
        let object = match side {
            Side::Blob(id) if valid_id(id) => id.clone(),
            Side::Commit(id) if valid_id(id) => format!("{id}:{path}"),
            Side::Index => format!(":0:{path}"),
            Side::Pull { base, head, path } => pull_object(&repo, base.as_deref(), head, path)
                .map_err(|_| {
                    invalid("This version is not on this computer. Fetch the pull request and its base branch with Git and refresh, or open its files on GitHub.")
                })?,
            _ => return Err(invalid("Invalid Git object ID.")),
        };
        let mut git = command(&repo);
        git.args(["-c", AS_NAMED, "cat-file", "blob", &object]);
        bounded_bytes(&mut git, LIMIT)?
    };
    if truncated {
        return Err(invalid("This file is over 16 MiB, too large to show."));
    }
    Ok(bytes)
}
