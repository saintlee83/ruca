use super::{Answer, BAD, INVALID, MAX_ROWS, current, head_id, identity, path, upstream};
use git2::{Repository, RepositoryState, Status, StatusOptions};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) fn visible(
    root: &Path,
    name: &str,
    nested: &[PathBuf],
    blocked: &[Handle],
    protected: &[Handle],
) -> bool {
    let Ok(relative) = path(name.trim_end_matches('/')) else {
        return false;
    };
    let absolute = root.join(relative);
    if nested.iter().any(|n| absolute.starts_with(n)) {
        return false;
    }
    // A directory may also have a short name or a differently cased alias.
    let mut parent = root.to_owned();
    for part in relative.components() {
        parent.push(part);
        match fs::symlink_metadata(&parent) {
            Ok(m) if m.is_dir() => {
                if !blocked.is_empty() || !protected.is_empty() {
                    let Ok(id) = identity(&parent) else {
                        return false;
                    };
                    if blocked.contains(&id) || protected.contains(&id) {
                        return false;
                    }
                }
                match fs::symlink_metadata(parent.join(".git")) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    _ => return false,
                }
            }
            Ok(m) if m.is_symlink() && parent != absolute => return false,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) => return false,
            _ => (),
        }
    }
    true
}
pub(super) fn check_ignored(
    repo: &Repository,
    p: &Value,
    root: &Path,
    nested: &[PathBuf],
) -> Answer {
    let paths = p["paths"].as_array().ok_or(INVALID)?;
    if paths.len() > MAX_ROWS {
        return Err(INVALID);
    }
    let blocked = nested
        .iter()
        .map(|p| identity(p))
        .collect::<Result<Vec<_>, _>>()?;
    let index = repo.index().map_err(|_| BAD)?;
    let mut visited = std::collections::HashSet::new();
    let mut ignored = Vec::new();
    for value in paths {
        let raw = value.as_str().ok_or(INVALID)?;
        let name = raw.strip_suffix('/').unwrap_or(raw);
        let relative = path(name)?;
        if !visited.insert(raw) || !visible(root, name, nested, &blocked, &[]) {
            continue;
        }
        // check-ignore omits tracked entries (including unresolved stages), tracked directories
        // and the contents of gitlinks, even when the submodule has not been checked out.
        if (0..=3).any(|stage| index.get_path(relative, stage).is_some())
            || relative
                .ancestors()
                .skip(1)
                .filter(|s| !s.as_os_str().is_empty())
                .any(|parent| {
                    index
                        .get_path(parent, 0)
                        .is_some_and(|e| e.mode == 0o160000)
                })
        {
            continue;
        }
        match index.find_prefix(format!("{name}/")) {
            Ok(_) => continue,
            Err(e) if e.code() == git2::ErrorCode::NotFound => (),
            Err(_) => return Err(BAD),
        }
        if repo.status_should_ignore(Path::new(raw)).map_err(|_| BAD)? {
            ignored.push(raw);
        }
    }
    Ok(json!(ignored))
}
pub(super) fn status(
    repo: &Repository,
    p: &Value,
    root: &Path,
    nested: &[PathBuf],
    protected: &[Handle],
) -> Answer {
    let ignored = p
        .get("includeIgnored")
        .map(|v| v.as_bool().ok_or(INVALID))
        .transpose()?
        .unwrap_or(false);
    if p.get("includeLineStats").is_some_and(|v| v != false)
        || p.get("branchLineTotalMergeBase").is_some()
    {
        return Err(INVALID);
    }
    let mut opts = StatusOptions::new();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .include_ignored(ignored)
        .recurse_ignored_dirs(false)
        .exclude_submodules(true)
        .renames_head_to_index(true)
        .renames_index_to_workdir(false)
        .update_index(false);
    let blocked = nested
        .iter()
        .map(|p| identity(p))
        .collect::<Result<Vec<_>, _>>()?;
    let changes = repo.statuses(Some(&mut opts)).map_err(|_| BAD)?;
    let mut entries = Vec::new();
    let mut ignored_paths = Vec::new();
    let mut count = 0usize;
    let mut hit = false;
    for e in changes.iter() {
        if entries.len() + ignored_paths.len() >= MAX_ROWS {
            hit = true;
            break;
        }
        let flags = e.status();
        let name = e.path().map_err(|_| BAD)?;
        if !visible(root, name, nested, &blocked, protected) {
            continue;
        }
        if flags.is_ignored() {
            if ignored {
                ignored_paths.push(name.to_owned());
            }
            continue;
        }
        if flags.is_conflicted() {
            let c = repo
                .index()
                .and_then(|i| i.conflict_get(Path::new(name)))
                .map_err(|_| BAD)?;
            let kind = match (c.ancestor.is_some(), c.our.is_some(), c.their.is_some()) {
                (true, true, true) => "both_modified",
                (false, true, true) => "both_added",
                (true, false, false) => "both_deleted",
                (false, true, false) => "added_by_us",
                (false, false, true) => "added_by_them",
                (true, true, false) => "deleted_by_them",
                (true, false, true) => "deleted_by_us",
                _ => return Err(BAD),
            };
            entries.push(json!({"path":name,"status":"modified","area":"unstaged","conflictKind":kind,"conflictStatus":"unresolved","conflictStatusSource":"git"}));
            count += 1;
            continue;
        }
        for (area, delta, kind) in [
            (
                "staged",
                e.head_to_index(),
                if flags.is_index_new() {
                    Some("added")
                } else if flags.is_index_deleted() {
                    Some("deleted")
                } else if flags.is_index_renamed() {
                    Some("renamed")
                } else if flags.intersects(Status::INDEX_MODIFIED | Status::INDEX_TYPECHANGE) {
                    Some("modified")
                } else {
                    None
                },
            ),
            (
                if flags.is_wt_new() {
                    "untracked"
                } else {
                    "unstaged"
                },
                e.index_to_workdir(),
                if flags.is_wt_new() {
                    Some("untracked")
                } else if flags.is_wt_deleted() {
                    Some("deleted")
                } else if flags.intersects(Status::WT_MODIFIED | Status::WT_TYPECHANGE) {
                    Some("modified")
                } else {
                    None
                },
            ),
        ] {
            let Some(kind) = kind else {
                continue;
            };
            let new = delta
                .as_ref()
                .and_then(|d| d.new_file().path())
                .and_then(Path::to_str)
                .unwrap_or(name);
            if !visible(root, new, nested, &blocked, protected) {
                continue;
            }
            let mut row = json!({"path":new,"area":area,"status":kind});
            if kind == "renamed"
                && let Some(old) = delta
                    .as_ref()
                    .and_then(|d| d.old_file().path())
                    .and_then(Path::to_str)
                && visible(root, old, nested, &blocked, protected)
            {
                row["oldPath"] = old.into();
            }
            if entries.len() + ignored_paths.len() == MAX_ROWS {
                hit = true;
                break;
            }
            entries.push(row);
            count += 1;
        }
    }
    let head = head_id(repo)?;
    let branch = current(repo)?;
    let conflict = conflict_operation(repo);
    let mut result = json!({"entries":entries,"conflictOperation":conflict,"upstreamStatus":upstream(repo,branch.as_deref(),head)?,"didHitLimit":hit,"statusLength":count+usize::from(hit)});
    if let Some(id) = head {
        result["head"] = id.to_string().into();
    }
    if let Some(name) = branch {
        result["branch"] = name.into();
    }
    if ignored {
        result["ignoredPaths"] = json!(ignored_paths);
    }
    Ok(result)
}

pub(super) fn conflict_operation(repo: &Repository) -> &'static str {
    match repo.state() {
        RepositoryState::Merge => "merge",
        RepositoryState::Revert | RepositoryState::RevertSequence => "revert",
        RepositoryState::CherryPick | RepositoryState::CherryPickSequence => "cherry-pick",
        RepositoryState::Rebase
        | RepositoryState::RebaseInteractive
        | RepositoryState::RebaseMerge => "rebase",
        _ => "unknown",
    }
}
