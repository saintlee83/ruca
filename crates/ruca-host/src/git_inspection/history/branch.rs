use super::super::{BAD, Fault, LARGE, MAX_BLOB, MAX_REFS, MAX_ROWS, upstream};
use git2::{Commit, DiffFindOptions, FileMode, ObjectType, Oid, Repository};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) fn describe(full: &str, revision: Oid) -> Value {
    let names = [
        ("refs/heads/", "branches"),
        ("refs/remotes/", "remote branches"),
        ("refs/tags/", "tags"),
    ];
    let (name, category) = names
        .iter()
        .find_map(|(prefix, category)| full.strip_prefix(prefix).map(|name| (name, *category)))
        .unwrap_or((full, "commits"));
    json!({"id":full,"name":name,"category":category,"revision":revision.to_string()})
}

pub(super) fn is_current(repo: &Repository, base: &str, branch: &str) -> Result<bool, Fault> {
    if base.strip_prefix("refs/heads/") == Some(branch) {
        return Ok(true);
    }
    let Some(remote_branch) = base.strip_prefix("refs/remotes/") else {
        return Ok(false);
    };
    let remotes = repo.remotes().map_err(|_| BAD)?;
    if remotes.len() > MAX_REFS {
        return Err(LARGE);
    }
    let mut longest = None;
    for remote in remotes.iter() {
        let remote = remote.map_err(|_| BAD)?.ok_or(BAD)?;
        if remote_branch
            .strip_prefix(remote)
            .is_some_and(|s| s.starts_with('/'))
            && longest.is_none_or(|n: &str| n.len() < remote.len())
        {
            longest = Some(remote);
        }
    }
    Ok(longest.is_some_and(|n| &remote_branch[n.len() + 1..] == branch))
}

pub(super) struct Range {
    pub base: Oid,
    pub summary: Value,
    // No tracking tip means all branch commits are unpushed.
    pub unpushed: Option<BTreeSet<Oid>>,
}

pub(super) fn range(repo: &Repository, head: Oid, name: &str, base: Oid) -> Result<Range, Fault> {
    let (ahead, behind) = repo.graph_ahead_behind(head, base).map_err(|_| BAD)?;
    let mut unpushed = None;
    if let upstream::Tracking::Found(_, tip) = upstream::effective(repo)? {
        let mut walk = repo.revwalk().map_err(|_| BAD)?;
        walk.push(head).map_err(|_| BAD)?;
        walk.hide(base).map_err(|_| BAD)?;
        walk.hide(tip).map_err(|_| BAD)?;
        let mut ids = BTreeSet::new();
        for id in walk {
            if ids.len() == 10_000 {
                return Err(LARGE);
            }
            ids.insert(id.map_err(|_| BAD)?);
        }
        unpushed = Some(ids);
    }
    Ok(Range {
        base,
        summary: json!({"baseRef":describe(name,base),"ahead":ahead,"behind":behind,"unpushed":unpushed.as_ref().map_or(ahead, BTreeSet::len)}),
        unpushed,
    })
}

pub(super) fn statistics(
    repo: &Repository,
    commit: &Commit<'_>,
    budget: &mut usize,
) -> Result<Option<Value>, Fault> {
    if commit.parent_count() > 1 || *budget == 0 {
        return Ok(None);
    }
    let tree = commit.tree().map_err(|_| BAD)?;
    let parent = commit
        .parent_ids()
        .next()
        .map(|id| repo.find_commit(id).and_then(|c| c.tree()))
        .transpose()
        .map_err(|_| BAD)?;
    let mut diff = repo
        .diff_tree_to_tree(parent.as_ref(), Some(&tree), None)
        .map_err(|_| BAD)?;
    if diff.deltas().len() == 0 || diff.deltas().len() > MAX_ROWS {
        return Ok(None);
    }
    let odb = repo.odb().map_err(|_| BAD)?;
    let mut cost = 0usize;
    for file in diff
        .deltas()
        .flat_map(|entry| [entry.old_file(), entry.new_file()])
    {
        if file.id().is_zero() || file.mode() == FileMode::Commit {
            continue;
        }
        let (size, kind) = odb.read_header(file.id()).map_err(|_| BAD)?;
        if kind != ObjectType::Blob {
            return Err(BAD);
        }
        cost = cost.saturating_add(size);
        if size > MAX_BLOB || cost > *budget {
            return Ok(None);
        }
    }
    *budget -= cost;
    diff.find_similar(Some(DiffFindOptions::new().renames(true).rename_limit(128)))
        .map_err(|_| BAD)?;
    let stats = diff.stats().map_err(|_| BAD)?;
    Ok(Some(
        json!({"files":stats.files_changed(),"insertions":stats.insertions(),"deletions":stats.deletions()}),
    ))
}
