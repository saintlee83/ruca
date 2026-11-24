//! Read a selected Git index and working tree without an index refresh or external helper.
use git2::{BranchType, ErrorCode, Oid, Repository, RepositoryState, Status, StatusOptions};
use serde_json::{Value, json};
use std::path::Path;
pub mod gitlinks;
pub mod lines;
pub const MAX_ROWS: usize = 2000;
pub fn rows(
    repo: &Repository,
    ignored: bool,
    visible: impl Fn(&str) -> bool,
) -> Result<Value, git2::Error> {
    let mut opts = StatusOptions::new();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .include_ignored(ignored)
        .recurse_ignored_dirs(false)
        .exclude_submodules(true)
        .renames_head_to_index(true)
        .renames_index_to_workdir(false)
        .update_index(false);
    let changes = repo.statuses(Some(&mut opts));
    let mut read_error = changes
        .as_ref()
        .err()
        .map(|_| "Git could not read this worktree's index or status.");
    let mut entries = Vec::new();
    let mut ignored_paths = Vec::new();
    let mut count = 0usize;
    let mut hit = false;
    'scan: for e in changes.as_ref().into_iter().flat_map(|v| v.iter()) {
        if entries.len() + ignored_paths.len() >= MAX_ROWS {
            hit = true;
            break;
        }
        let flags = e.status();
        let name = match e.path() {
            Ok(p) => p,
            Err(_) if !visible(&String::from_utf8_lossy(e.path_bytes())) => continue,
            Err(_) => {
                read_error = Some("A visible Git status path cannot be represented as UTF-8.");
                break;
            }
        };
        if !visible(name) {
            continue;
        }
        if flags.is_ignored() {
            if ignored {
                ignored_paths.push(name.to_owned());
            }
            continue;
        }
        if flags.is_conflicted() {
            match conflict_entry(repo, name) {
                Ok(Some(row)) => entries.push(row),
                _ => {
                    read_error = Some("Git could not read the stages of a visible conflict.");
                    break;
                }
            }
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
            if let Some(d) = &delta {
                for raw in [d.old_file().path_bytes(), d.new_file().path_bytes()]
                    .into_iter()
                    .flatten()
                {
                    if std::str::from_utf8(raw).is_err() {
                        if visible(&String::from_utf8_lossy(raw)) {
                            read_error =
                                Some("A visible Git status path cannot be represented as UTF-8.");
                            break 'scan;
                        }
                        continue 'scan;
                    }
                }
            }
            let new = delta
                .as_ref()
                .and_then(|d| d.new_file().path())
                .and_then(Path::to_str)
                .unwrap_or(name);
            if !visible(new) {
                continue;
            }
            let mut row = json!({"path":new,"area":area,"status":kind});
            if kind == "renamed"
                && let Some(old) = delta
                    .as_ref()
                    .and_then(|d| d.old_file().path())
                    .and_then(Path::to_str)
                && visible(old)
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
    let head = head_id(repo)
        .inspect_err(|_| {
            read_error.get_or_insert("Git could not read the selected HEAD.");
        })
        .ok()
        .flatten();
    let branch = current(repo)
        .inspect_err(|_| {
            read_error.get_or_insert("Git could not read the selected branch.");
        })
        .ok()
        .flatten();
    let mut result = json!({"entries":entries,"conflictOperation":conflict_operation(repo)});
    if read_error.is_none() {
        match upstream(repo, branch.as_deref(), head) {
            Ok(u) => result["upstreamStatus"] = u,
            Err(_) => read_error = Some("Git could not read local upstream metadata."),
        }
    }
    if let Some(error) = read_error {
        result["readError"] = error.into();
    } else {
        result["didHitLimit"] = hit.into();
        result["statusLength"] = (count + usize::from(hit)).into();
    }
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

pub fn conflict_entry(repo: &Repository, name: &str) -> Result<Option<Value>, git2::Error> {
    let c = match repo.index()?.conflict_get(Path::new(name)) {
        Ok(c) => c,
        Err(e) if e.code() == ErrorCode::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let kind = match (c.ancestor.is_some(), c.our.is_some(), c.their.is_some()) {
        (true, true, true) => "both_modified",
        (false, true, true) => "both_added",
        (true, false, false) => "both_deleted",
        (false, true, false) => "added_by_us",
        (false, false, true) => "added_by_them",
        (true, true, false) => "deleted_by_them",
        (true, false, true) => "deleted_by_us",
        _ => return Err(git2::Error::from_str("Invalid Git conflict stages")),
    };
    Ok(Some(
        json!({"path":name,"status":"modified","area":"unstaged","conflictKind":kind,"conflictStatus":"unresolved","conflictStatusSource":"git"}),
    ))
}
pub fn conflict_operation(repo: &Repository) -> &'static str {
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
pub fn current(repo: &Repository) -> Result<Option<String>, git2::Error> {
    let head = repo.find_reference("HEAD")?;
    Ok(head
        .symbolic_target()?
        .and_then(|s| s.strip_prefix("refs/heads/"))
        .map(str::to_owned))
}
pub fn head_id(repo: &Repository) -> Result<Option<Oid>, git2::Error> {
    match repo.head() {
        Ok(h) => Ok(Some(h.peel_to_commit()?.id())),
        Err(e) if e.code() == ErrorCode::UnbornBranch => Ok(None),
        Err(e) => Err(e),
    }
}
fn upstream(
    repo: &Repository,
    branch: Option<&str>,
    head: Option<Oid>,
) -> Result<Value, git2::Error> {
    if let (Some(branch), Some(head)) = (branch, head)
        && let Ok(local) = repo.find_branch(branch, BranchType::Local)
        && let Ok(tracking) = local.upstream()
        && let Some(tip) = tracking.get().target()
    {
        let (ahead, behind) = repo.graph_ahead_behind(head, tip)?;
        return Ok(
            json!({"hasUpstream":true,"upstreamName":tracking.name()?.unwrap_or(""),"ahead":ahead,"behind":behind}),
        );
    }
    Ok(json!({"hasUpstream":false,"ahead":0,"behind":0}))
}
