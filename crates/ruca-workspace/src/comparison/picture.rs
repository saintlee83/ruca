//! The bytes of one side of a changed picture.
use super::{
    command,
    file::{regular, valid_path},
    history::valid_id,
    line, root,
};
use crate::{changes::bounded_bytes, invalid, spelling::AS_NAMED};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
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

/// The first line of the text that Git LFS keeps in Git in the place of a file.
pub const LFS_POINTER: &str = "version https://git-lfs.github.com/spec/v1";

/// The SHA-256 and the size of the file that `bytes` stand for.
fn lfs_pointer(bytes: &[u8]) -> Option<(&str, u64)> {
    if bytes.len() > 1024 {
        return None;
    }
    let mut lines = std::str::from_utf8(bytes).ok()?.lines();
    let ours = lines.next()? == LFS_POINTER;
    let id = lines.next()?.strip_prefix("oid sha256:")?;
    let size = lines.next()?.strip_prefix("size ")?.parse().ok()?;
    let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    (ours && id.len() == 64 && id.bytes().all(hex) && lines.next().is_none()).then_some((id, size))
}

/// The file from Git LFS's own folder on this computer. Nothing is fetched, no program of a filter
/// starts, and the bytes have to be those that the commit names.
fn lfs_file(repo: &Path, id: &str, size: u64) -> io::Result<(Vec<u8>, bool)> {
    if size > LIMIT as u64 {
        return Ok((vec![], true));
    }
    let common = repo.join(line(repo, &["rev-parse", "--git-common-dir"])?);
    let kept = line(repo, &["config", "--type=path", "--get", "lfs.storage"]);
    let folder = common
        .join(kept.unwrap_or_else(|_| "lfs".into()))
        .join("objects")
        .join(&id[..2])
        .join(&id[2..4]);
    let mut bytes = vec![];
    regular(&folder, id)
        .and_then(|file| file.take(size + 1).read_to_end(&mut bytes))
        .ok()
        .filter(|_| bytes.len() as u64 == size && format!("{:x}", Sha256::digest(&bytes)) == id)
        .ok_or_else(|| invalid("Git LFS has this version, and it is not on this computer. Get it with git lfs pull, or with git lfs fetch and the commit, and refresh."))?;
    Ok((bytes, false))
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
    let place = || -> io::Result<(PathBuf, &str)> {
        let Some(sub) = submodule else {
            return Ok((top.clone(), path));
        };
        let inner = path.strip_prefix(sub).and_then(|p| p.strip_prefix('/'));
        let repo = root(&top.join(sub))?;
        let inner = inner.filter(|_| valid_path(sub) && repo.starts_with(&top));
        Ok((
            repo,
            inner.ok_or_else(|| invalid("Invalid submodule path."))?,
        ))
    };
    let (mut bytes, mut truncated) = if *side == Side::Working {
        let mut bytes = vec![];
        regular(&top, path)?
            .take(LIMIT as u64 + 1)
            .read_to_end(&mut bytes)?;
        let truncated = bytes.len() > LIMIT;
        (bytes, truncated)
    } else {
        let (repo, path) = place()?;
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
    if let Some((id, size)) = lfs_pointer(&bytes) {
        (bytes, truncated) = lfs_file(&place()?.0, id, size)?;
    }
    if truncated {
        return Err(invalid("This file is over 16 MiB, too large to show."));
    }
    Ok(bytes)
}
