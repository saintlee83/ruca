use super::{Answer, BAD, INVALID, MAX_ROWS, identity, path};
use git2::Repository;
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
pub(super) use orca_workspace::index::status::conflict_operation;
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
    let blocked = nested
        .iter()
        .map(|p| identity(p))
        .collect::<Result<Vec<_>, _>>()?;
    orca_workspace::index::status::rows(repo, ignored, |name| {
        visible(root, name, nested, &blocked, protected)
    })
    .map_err(|_| BAD)
}

pub(super) struct FileScopes<'a> {
    pub grants: [&'a crate::shares::Shares; 2],
    pub search: &'a crate::files::SearchGrants,
}
pub(super) fn detailed(
    store: &orca_workspace::Store,
    pin: &super::Pinned,
    repo: &Repository,
    p: &Value,
    nested: &[PathBuf],
    scopes: FileScopes<'_>,
) -> Answer {
    use orca_workspace::index::status::lines;
    let FileScopes { grants, search } = scopes;
    let share = grants
        .iter()
        .flat_map(|g| &g.0)
        .find(|s| s.path == pin.share.path && search.allowed.contains(&s.id));
    let cache = pin.stats.get_or_init(Default::default);
    let _slot = cache.admit(p["admissionTier"].as_str()).map_err(|_| {
        (
            "git_busy",
            "The selected worktree's statistics queue is busy",
        )
    })?;
    let restricted = |paths: &[PathBuf]| {
        paths
            .iter()
            .map(|p| identity(p))
            .collect::<Result<Vec<_>, _>>()
    };
    let blocked = restricted(nested)?;
    if restricted(&pin.share.active(store)?.1)? != blocked {
        return Err(crate::shares::DENIED);
    }
    pin.repository()?;
    let allowed = |d: &cap_std::fs::Dir| {
        d.try_clone()
            .ok()
            .and_then(|d| Handle::from_file(d.into_std_file()).ok())
            .is_some_and(|id| !blocked.contains(&id) && !search.protected.contains(&id))
    };
    let can_see = |name: &str| visible(&pin.share.path, name, nested, &blocked, &search.protected);
    let read = |name: &str, remaining: usize| {
        if let Some(share) = share
            && can_see(name)
        {
            lines::working(&share.root, name, remaining, &allowed)
        } else {
            lines::Input::Unavailable
        }
    };
    if let Some(s) = share {
        s.active(store)?;
    }
    let result = lines::report(
        repo,
        lines::Options {
            ignored: p["includeIgnored"] == true,
            base: p["branchLineTotalMergeBase"].as_str(),
            reuse: p["reuseLineStats"] == true,
        },
        &can_see,
        &read,
        Some(cache),
    )
    .map_err(|_| BAD)?;
    if let Some(s) = share {
        s.active(store)?;
    }
    if restricted(&pin.share.active(store)?.1)? != blocked {
        return Err(crate::shares::DENIED);
    }
    Ok(result)
}
