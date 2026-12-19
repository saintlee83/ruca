use super::{Answer, BAD, Fault, INVALID, LARGE, MAX_BLOB, MAX_ROWS, current, head_id, oid};
use git2::{Delta, DiffFindOptions, DiffOptions, ErrorCode, FileMode, ObjectType, Oid, Repository};
use serde_json::{Value, json};

pub(super) fn entries(repo: &Repository, from: Option<Oid>, to: Oid) -> Result<Vec<Value>, Fault> {
    let tree = |id| repo.find_commit(id).and_then(|c| c.tree()).map_err(|_| BAD);
    let parent = from.map(tree).transpose()?;
    let tip = tree(to)?;
    let mut options = DiffOptions::new();
    options.include_typechange(true).max_size(MAX_BLOB as i64);
    let mut diff = repo
        .diff_tree_to_tree(parent.as_ref(), Some(&tip), Some(&mut options))
        .map_err(|_| BAD)?;
    if diff.deltas().len() > MAX_ROWS {
        return Err(LARGE);
    }
    let odb = repo.odb().map_err(|_| BAD)?;
    let mut total = 0usize;
    let mut large = std::collections::BTreeSet::new();
    for file in diff.deltas().flat_map(|d| [d.old_file(), d.new_file()]) {
        if file.id().is_zero() || file.mode() == FileMode::Commit {
            continue;
        }
        let (size, kind) = odb.read_header(file.id()).map_err(|_| BAD)?;
        if kind != ObjectType::Blob {
            return Err(BAD);
        }
        total = total.saturating_add(size);
        if size > MAX_BLOB {
            large.insert(file.id());
        }
    }
    let limited = total > 8 * 1024 * 1024;
    let mut find = DiffFindOptions::new();
    find.renames(true)
        .copies(true)
        .rename_limit(128)
        .exact_match_only(limited || !large.is_empty());
    diff.find_similar(Some(&mut find)).map_err(|_| BAD)?;
    let mut result = Vec::new();
    for (i, delta) in diff.deltas().enumerate() {
        let old = delta.old_file();
        let new = delta.new_file();
        let status = match delta.status() {
            Delta::Added => "added",
            Delta::Deleted => "deleted",
            Delta::Renamed => "renamed",
            Delta::Copied => "copied",
            _ => "modified",
        };
        let name = |file: &git2::DiffFile<'_>| {
            file.path()
                .and_then(|p| p.to_str())
                .map(str::to_owned)
                .ok_or(BAD)
        };
        let path = name(if delta.status() == Delta::Deleted {
            &old
        } else {
            &new
        })?;
        let mut row = json!({"path": path, "status":status});
        if matches!(delta.status(), Delta::Renamed | Delta::Copied) {
            row["oldPath"] = json!(name(&old)?);
        }
        if !limited
            && !large.contains(&old.id())
            && !large.contains(&new.id())
            && old.mode() != FileMode::Commit
            && new.mode() != FileMode::Commit
            && let Some(patch) = git2::Patch::from_diff(&diff, i).map_err(|_| BAD)?
            && !patch.delta().flags().contains(git2::DiffFlags::BINARY)
        {
            let (_, added, removed) = patch.line_stats().map_err(|_| BAD)?;
            row["added"] = json!(added);
            row["removed"] = json!(removed);
        }
        result.push(row);
    }
    Ok(result)
}

pub(super) fn commit(repo: &Repository, p: &Value) -> Answer {
    let input = p["commitId"].as_str().ok_or(INVALID)?;
    let id = oid(repo, input)?;
    let commit = match repo.find_commit(id) {
        Ok(c) => c,
        Err(e) if matches!(e.code(), ErrorCode::NotFound | ErrorCode::InvalidSpec) => {
            return Ok(
                json!({"summary":{"commitOid":"","parentOid":null,"compareRef":input,"baseRef":"parent","changedFiles":0,"status":"invalid-commit","errorMessage":"Commit could not be resolved in this repository."},"entries":[]}),
            );
        }
        Err(_) => return Err(BAD),
    };
    let parent = commit.parent_ids().next();
    let changes = entries(repo, parent, id)?;
    let id = id.to_string();
    let parent = parent.map(|id| id.to_string());
    Ok(
        json!({"summary":{"commitOid":id,"parentOid":parent,"baseRef":parent.as_deref().map(|s| &s[..7]).unwrap_or("empty tree"),"compareRef":&id[..7],"status":"ready","changedFiles":changes.len()},"entries":changes}),
    )
}

pub(super) fn resolve_base(repo: &Repository, name: &str) -> Result<Option<(String, Oid)>, Fault> {
    if name.is_empty() || name.len() > 1024 || name.starts_with('-') {
        return Err(INVALID);
    }
    if name == "HEAD" {
        let key = current(repo)?.map(|n| format!("refs/heads/{n}"));
        return Ok(head_id(repo)?.map(|id| (key.unwrap_or_else(|| id.to_string()), id)));
    }
    let mut names = Vec::new();
    if name.starts_with("refs/") {
        if !["refs/heads/", "refs/tags/", "refs/remotes/"]
            .iter()
            .any(|p| name.starts_with(p))
        {
            return Err(INVALID);
        }
        names.push(name.to_owned());
    } else {
        if name.contains('/') {
            names.push(format!("refs/remotes/{name}"));
        }
        names.push(format!("refs/heads/{name}"));
        names.push(format!("refs/tags/{name}"));
    }
    for candidate in names {
        if !git2::Reference::is_valid_name(&candidate) {
            return Err(INVALID);
        }
        match repo.find_reference(&candidate) {
            Ok(reference) => {
                return Ok(reference.peel_to_commit().ok().map(|c| (candidate, c.id())));
            }
            Err(e) if e.code() == ErrorCode::NotFound => (),
            Err(_) => return Err(BAD),
        }
    }
    Ok(oid(repo, name)
        .ok()
        .filter(|id| repo.find_commit(*id).is_ok())
        .map(|id| (id.to_string(), id)))
}

pub(super) fn branch(repo: &Repository, p: &Value) -> Answer {
    let name = p["baseRef"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 1024 && !s.starts_with('-'))
        .ok_or(INVALID)?;
    let base = resolve_base(repo, name)?.map(|(_, id)| id);
    let head = head_id(repo)?;
    let mut summary = json!({"baseRef":name, "baseOid":base.map(|id|id.to_string()), "headOid":head.map(|id|id.to_string()),
        "compareRef":current(repo)?.as_deref().unwrap_or("HEAD"), "mergeBase":null,"changedFiles":0,"status":"ready"});
    let mut changes = Vec::new();
    match (head, base) {
        (Some(head), Some(base)) => match repo.merge_base(head, base) {
            Ok(common) => {
                let (ahead, behind) = repo.graph_ahead_behind(head, base).map_err(|_| BAD)?;
                summary["mergeBase"] = json!(common.to_string());
                summary["commitsAhead"] = json!(ahead);
                summary["commitsBehind"] = json!(behind);
                if common != head {
                    changes = entries(repo, Some(common), head)?;
                }
                summary["changedFiles"] = json!(changes.len());
            }
            Err(e) if e.code() == ErrorCode::NotFound => {
                summary["status"] = "no-merge-base".into();
                summary["errorMessage"] = "These revisions have no common ancestor.".into();
            }
            Err(_) => return Err(BAD),
        },
        (None, Some(_)) => {
            summary["commitsAhead"] = json!(0);
            summary["commitsBehind"] = json!(0);
        }
        (None, None) => {
            summary["status"] = "unborn-head".into();
            summary["errorMessage"] = "This branch has no committed HEAD.".into();
        }
        (Some(_), None) => {
            summary["status"] = "invalid-base".into();
            summary["errorMessage"] = "Base ref could not be resolved in this repository.".into();
        }
    }
    Ok(json!({"summary":summary,"entries":changes}))
}
