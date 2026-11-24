//! Read an initialized submodule without fetching or initializing it.
use super::{check_oid, checkout, local_files::components, remote::lines};
use crate::{canonical_path, git, invalid};
use serde::Serialize;
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    path: String,
    status: &'static str,
    area: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    old_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    conflict_kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    conflict_status: Option<&'static str>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub entries: Vec<Entry>,
    conflict_operation: &'static str,
    did_hit_limit: bool,
    status_length: usize,
}
fn row(path: &str, code: u8, area: &'static str, old: Option<&str>) -> Entry {
    let status = match code {
        b'A' => "added",
        b'D' => "deleted",
        b'R' => "renamed",
        b'C' => "copied",
        b'?' => "untracked",
        _ => "modified",
    };
    Entry {
        path: path.into(),
        status,
        area,
        old_path: old.map(str::to_owned),
        conflict_kind: None,
        conflict_status: None,
    }
}
fn listing(path: &Path, args: &[&str]) -> io::Result<(String, bool)> {
    let mut cmd = git::git(path);
    cmd.env("GIT_OPTIONAL_LOCKS", "0")
        .args(["-c", "core.fsmonitor=false", "--literal-pathspecs"])
        .args(args);
    let out = crate::changes::bounded_output(cmd)?;
    if out.text.contains('\u{fffd}') {
        return Err(invalid("Submodule status contains non-UTF-8 names"));
    }
    Ok((out.text, out.truncated))
}
fn admin(path: &Path, what: &str) -> io::Result<PathBuf> {
    canonical_path(&path.join(lines(path, &["rev-parse", what])?))
}
fn pointer(parent: &Path, p: &str, index: bool) -> io::Result<Option<String>> {
    let cmd = if index {
        vec!["--literal-pathspecs", "ls-files", "--stage", "-z", "--", p]
    } else {
        vec!["--literal-pathspecs", "ls-tree", "-z", "HEAD", "--", p]
    };
    if !index && lines(parent, &["rev-parse", "--verify", "HEAD^{commit}"]).is_err() {
        return Ok(None);
    }
    let listing = lines(parent, &cmd)?;
    for record in listing.split_terminator('\0') {
        let Some((entry, path)) = record.split_once('\t') else {
            continue;
        };
        let fields = entry.split_whitespace().collect::<Vec<_>>();
        if path == p && fields.len() == 3 && fields[0] == "160000" && (!index || fields[2] == "0") {
            let oid = fields[if index { 1 } else { 2 }];
            check_oid(oid)?;
            return Ok(Some(oid.into()));
        }
    }
    Ok(None)
}
pub fn status(worktree: &Path, relative: &Path, staged: bool) -> io::Result<Status> {
    checkout(worktree)?;
    let parts = components(relative)?;
    let name = parts.join("/");
    let cached = pointer(worktree, &name, true)?;
    let committed = pointer(worktree, &name, false)?;
    if cached.is_none() && committed.is_none() {
        return Err(invalid("Choose a tracked submodule path"));
    }
    // Each component must be a real directory inside this worktree.
    use cap_fs_ext::DirExt;
    let mut root = cap_std::fs::Dir::open_ambient_dir(worktree, cap_std::ambient_authority())?;
    for part in &parts {
        root = root.open_dir_nofollow(part)?;
        if super::local_files::link(&root.dir_metadata()?) {
            return Err(invalid("Submodule path redirects outside its worktree"));
        }
    }
    let sub = canonical_path(&worktree.join(relative))?;
    checkout(&sub)?;
    let own = admin(&sub, "--git-dir")?;
    let common = admin(worktree, "--git-common-dir")?.join("modules");
    let parent = admin(worktree, "--git-dir")?.join("modules");
    if own != sub.join(".git") && !own.starts_with(common) && !own.starts_with(parent) {
        return Err(invalid(
            "Submodule metadata is outside the parent repository",
        ));
    }
    let head = lines(&sub, &["rev-parse", "--verify", "HEAD^{commit}"]).ok();
    let (from, to) = if staged {
        (committed, cached)
    } else {
        (cached.or(committed), head)
    };
    let mut entries = Vec::new();
    let mut truncated = false;
    if let (Some(a), Some(b)) = (from, to)
        && a != b
    {
        let (list, cut) = listing(
            &sub,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--find-renames",
                "--name-status",
                "-z",
                &a,
                &b,
                "--",
            ],
        )?;
        truncated |= cut;
        let mut fields = list.split_terminator('\0');
        while let Some(code) = fields.next().and_then(|s| s.as_bytes().first().copied()) {
            let Some(first) = fields.next() else { break };
            let (path, old) = if matches!(code, b'R' | b'C') {
                let Some(second) = fields.next() else { break };
                (second, Some(first))
            } else {
                (first, None)
            };
            entries.push(row(path, code, "unstaged", old));
        }
    }
    if !staged {
        let range = entries
            .iter()
            .map(|r| r.path.clone())
            .collect::<HashSet<_>>();
        let (list, cut) = listing(
            &sub,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=normal",
                "--renames",
                "--ignore-submodules=all",
            ],
        )?;
        truncated |= cut;
        let mut fields = list.split_terminator('\0');
        while let Some(record) = fields.next() {
            let bytes = record.as_bytes();
            if bytes.len() < 4 || bytes[2] != b' ' {
                continue;
            }
            let (x, y) = (bytes[0], bytes[1]);
            let path = &record[3..];
            let old = if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
                fields.next()
            } else {
                None
            };
            if range.contains(path) {
                continue;
            }
            let conflict = match (x, y) {
                (b'D', b'D') => Some("both_deleted"),
                (b'A', b'U') => Some("added_by_us"),
                (b'U', b'D') => Some("deleted_by_them"),
                (b'U', b'A') => Some("added_by_them"),
                (b'D', b'U') => Some("deleted_by_us"),
                (b'A', b'A') => Some("both_added"),
                (b'U', b'U') => Some("both_modified"),
                _ => None,
            };
            if let Some(kind) = conflict {
                let mut r = row(path, b'M', "unstaged", None);
                r.conflict_kind = Some(kind);
                r.conflict_status = Some("unresolved");
                entries.push(r);
            } else if x == b'?' {
                entries.push(row(path, x, "untracked", None));
            } else {
                if x != b' ' {
                    entries.push(row(path, x, "staged", old));
                }
                if y != b' ' {
                    entries.push(row(path, y, "unstaged", old));
                }
            }
        }
    }
    let operation = if staged {
        "unknown"
    } else if own.join("MERGE_HEAD").exists() {
        "merge"
    } else if own.join("rebase-merge").exists() || own.join("rebase-apply").exists() {
        "rebase"
    } else if own.join("CHERRY_PICK_HEAD").exists() {
        "cherry-pick"
    } else if own.join("REVERT_HEAD").exists() {
        "revert"
    } else {
        "unknown"
    };
    let count = entries.len() + usize::from(truncated);
    truncated |= entries.len() > 2000;
    entries.truncate(2000);
    Ok(Status {
        entries,
        conflict_operation: operation,
        did_hit_limit: truncated,
        status_length: count,
    })
}
impl Entry {
    pub fn path(&self) -> &str {
        &self.path
    }
}
