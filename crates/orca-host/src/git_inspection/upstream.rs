//! Read the effective local tracking ref and push configuration without contacting a remote.
use super::{Answer, BAD, Fault, INVALID, MAX_BLOB, MAX_REFS, current, head_id};
use git2::{BranchType, ErrorCode, FileMode, ObjectType, Oid, Reference, Repository};
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn optional<T>(result: Result<T, git2::Error>) -> Result<Option<T>, Fault> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.code() == ErrorCode::NotFound => Ok(None),
        Err(_) => Err(BAD),
    }
}
fn valid_branch(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 1024
        && !s.starts_with('-')
        && !s.contains('\0')
        && s != "HEAD"
        && s != "@"
        && Reference::is_valid_name(&format!("refs/heads/{s}"))
}
fn valid_remote(s: &str) -> bool {
    s.len() <= 100
        && s.split('/').all(|part| {
            part.as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
}
fn valid_url(s: &str) -> bool {
    let Some(tail) = s
        .strip_prefix("https://github.com/")
        .or_else(|| s.strip_prefix("git@github.com:"))
        .and_then(|s| s.strip_suffix(".git"))
    else {
        return false;
    };
    let Some((owner, name)) = tail.split_once('/') else {
        return false;
    };
    [owner, name].iter().all(|s| {
        !s.is_empty()
            && !matches!(*s, "." | "..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    })
}
fn remote_ref(repo: &Repository, remote: &str, branch: &str) -> Result<Option<Oid>, Fault> {
    let name = format!("refs/remotes/{remote}/{branch}");
    if !Reference::is_valid_name(&name) {
        return Ok(None);
    }
    optional(repo.find_reference(&name))?
        .map(|r| r.peel_to_commit().map(|c| c.id()).map_err(|_| BAD))
        .transpose()
}

// Compare patch IDs only for small ordinary text histories. Omit the optional field when unsure.
fn patch_ids(
    repo: &Repository,
    head: Oid,
    exclude: Oid,
    budget: &mut usize,
) -> Option<BTreeSet<Oid>> {
    let mut walk = repo.revwalk().ok()?;
    walk.push(head).ok()?;
    walk.hide(exclude).ok()?;
    let odb = repo.odb().ok()?;
    let mut ids = BTreeSet::new();
    for oid in walk {
        let commit = repo.find_commit(oid.ok()?).ok()?;
        if commit.parent_count() > 1 {
            return None;
        }
        let tree = commit.tree().ok()?;
        let parent = if commit.parent_count() == 1 {
            Some(commit.parent(0).ok()?.tree().ok()?)
        } else {
            None
        };
        let diff = repo
            .diff_tree_to_tree(parent.as_ref(), Some(&tree), None)
            .ok()?;
        if !(1..=64).contains(&diff.deltas().len()) {
            return None;
        }
        for (i, delta) in diff.deltas().enumerate() {
            for file in [delta.old_file(), delta.new_file()] {
                if file.mode() == FileMode::Commit {
                    return None;
                }
                if !file.id().is_zero() {
                    let (size, kind) = odb.read_header(file.id()).ok()?;
                    if size > MAX_BLOB || kind != ObjectType::Blob {
                        return None;
                    }
                    *budget = budget.checked_sub(size)?;
                }
            }
            let patch = git2::Patch::from_diff(&diff, i).ok()??;
            if patch.delta().flags().contains(git2::DiffFlags::BINARY) {
                return None;
            }
        }
        ids.insert(diff.patchid(None).ok()?);
    }
    Some(ids)
}
/// Only count a rewritten branch as landed when all its bounded patch IDs occur in the base,
/// or its entire tree is identical. Network services are never consulted.
pub(super) fn landed(repo: &Repository, head: Oid, base: Oid) -> Result<bool, Fault> {
    let (ahead, behind) = repo.graph_ahead_behind(head, base).map_err(|_| BAD)?;
    if ahead == 0 {
        return Ok(true);
    }
    if repo.find_commit(head).map_err(|_| BAD)?.tree_id()
        == repo.find_commit(base).map_err(|_| BAD)?.tree_id()
    {
        return Ok(true);
    }
    if behind == 0 || ahead.saturating_add(behind) > 32 {
        return Ok(false);
    }
    let mut budget = 4 * 1024 * 1024;
    Ok(patch_ids(repo, head, base, &mut budget)
        .zip(patch_ids(repo, base, head, &mut budget))
        .is_some_and(|(left, right)| !left.is_empty() && left.is_subset(&right)))
}
fn counts(repo: &Repository, head: Option<Oid>, tip: Oid, name: &str) -> Answer {
    let head = head.ok_or(BAD)?;
    let (ahead, behind) = repo.graph_ahead_behind(head, tip).map_err(|_| BAD)?;
    let mut result = json!({"hasUpstream":true,"upstreamName":name,"ahead":ahead,"behind":behind});
    if ahead > 0 && behind > 0 && ahead.saturating_add(behind) <= 32 {
        let mut budget = 4 * 1024 * 1024;
        if let Some(left) = patch_ids(repo, head, tip, &mut budget)
            && let Some(right) = patch_ids(repo, tip, head, &mut budget)
        {
            result["behindCommitsArePatchEquivalent"] = right.is_subset(&left).into();
        }
    }
    Ok(result)
}
fn explicit(repo: &Repository, head: Option<Oid>, push: &Value) -> Answer {
    let remote = push["remoteName"]
        .as_str()
        .filter(|s| valid_remote(s))
        .ok_or(INVALID)?;
    let branch = push["branchName"]
        .as_str()
        .filter(|s| valid_branch(s))
        .ok_or(INVALID)?;
    if push
        .get("remoteUrl")
        .is_some_and(|v| v.as_str().is_none_or(|s| !valid_url(s)))
        || push.get("remoteCreated").is_some_and(|v| !v.is_boolean())
    {
        return Err(INVALID);
    }
    let name = format!("{remote}/{branch}");
    match remote_ref(repo, remote, branch)? {
        Some(tip) => counts(repo, head, tip, &name),
        None => Ok(
            json!({"hasUpstream":false,"upstreamName":name,"ahead":0,"behind":0,"hasConfiguredPushTarget":true}),
        ),
    }
}
fn base_matches(base: Option<&str>, remote: &str, branch: &str) -> bool {
    let Some(base) = base else { return false };
    base.strip_prefix("refs/heads/") == Some(branch)
        || base == branch
        || base
            .strip_prefix("refs/remotes/")
            .or_else(|| base.strip_prefix("remotes/"))
            .unwrap_or(base)
            == format!("{remote}/{branch}")
}
fn url_valued(remote: &str) -> bool {
    remote.contains("://") || remote.contains('@') && remote.contains(':')
}
fn resolve_remote(repo: &Repository, config: &git2::Config, remote: &str) -> Result<String, Fault> {
    if url_valued(remote) {
        let remotes = repo.remotes().map_err(|_| BAD)?;
        if remotes.len() > MAX_REFS {
            return Err(super::LARGE);
        }
        for entry in remotes.iter() {
            let name = entry.map_err(|_| BAD)?.ok_or(BAD)?;
            if optional(config.get_string(&format!("remote.{name}.url")))?.as_deref()
                == Some(remote)
            {
                return Ok(name.to_owned());
            }
        }
    }
    Ok(remote.to_owned())
}
pub(super) enum Tracking {
    Found(String, Oid),
    Configured,
    Absent,
}

pub(super) fn effective(repo: &Repository) -> Result<Tracking, Fault> {
    let Some(branch) = current(repo)? else {
        return Ok(Tracking::Absent);
    };
    let config = repo
        .config()
        .map_err(|_| BAD)?
        .snapshot()
        .map_err(|_| BAD)?;
    let get = |key: &str| optional(config.get_string(key)).map(|v| v.filter(|s| !s.is_empty()));
    let prefix = format!("branch.{branch}.");
    let configured_remote = get(&format!("{prefix}remote"))?;
    let remote = configured_remote
        .as_deref()
        .map(|s| resolve_remote(repo, &config, s))
        .transpose()?;
    let merge = get(&format!("{prefix}merge"))?;
    let merge = merge
        .as_deref()
        .and_then(|s| s.strip_prefix("refs/heads/"))
        .filter(|s| valid_branch(s));
    if !configured_remote.as_deref().is_some_and(url_valued)
        && let Some(local) = optional(repo.find_branch(&branch, BranchType::Local))?
        && let Some(up) = optional(local.upstream())?
    {
        let reference = up.get();
        let full = reference.name().map_err(|_| BAD)?;
        // Older worktrees tracked origin/main while publishing origin/<current branch>.
        if remote.as_deref() == Some("origin")
            && merge != Some(branch.as_str())
            && let Some(tip) = remote_ref(repo, "origin", &branch)?
        {
            return Ok(Tracking::Found(format!("origin/{branch}"), tip));
        }
        let short = reference.shorthand().map_err(|_| BAD)?;
        // Git lengthens an ambiguous shorthand when a tag or another branch has the same name.
        let mut name = short;
        for prefix in ["refs/heads/", "refs/tags/", "refs/remotes/"] {
            let other = format!("{prefix}{short}");
            if full != other && optional(repo.find_reference(&other))?.is_some() {
                name = full.strip_prefix("refs/").unwrap_or(full);
                break;
            }
        }
        return Ok(Tracking::Found(
            name.to_owned(),
            reference.peel_to_commit().map_err(|_| BAD)?.id(),
        ));
    }
    let base = get(&format!("{prefix}base"))?;
    if let (Some(remote), Some(merge)) = (remote.as_deref(), merge)
        && remote != "."
        && valid_remote(remote)
        && !base_matches(base.as_deref(), remote, merge)
        && let Some(tip) = remote_ref(repo, remote, merge)?
    {
        return Ok(Tracking::Found(format!("{remote}/{merge}"), tip));
    }
    if let Some(tip) = remote_ref(repo, "origin", &branch)? {
        return Ok(Tracking::Found(format!("origin/{branch}"), tip));
    }
    let preferred = get(&format!("{prefix}pushRemote"))?.or(get("remote.pushDefault")?);
    let push = preferred
        .map(|s| resolve_remote(repo, &config, &s))
        .transpose()?
        .or_else(|| remote.clone());
    if let (Some(push), Some(merge)) = (push.as_deref(), merge)
        && push != "."
        && !base_matches(base.as_deref(), push, merge)
        && (merge == branch || (push != "origin" && remote.as_deref() == Some(push)))
    {
        return Ok(Tracking::Configured);
    }
    Ok(Tracking::Absent)
}

pub(super) fn status(repo: &Repository, push: Option<&Value>) -> Answer {
    let head = head_id(repo)?;
    if let Some(push) = push {
        return explicit(repo, head, push);
    }
    match effective(repo)? {
        Tracking::Found(name, tip) => counts(repo, head, tip, &name),
        Tracking::Configured => {
            Ok(json!({"hasUpstream":false,"ahead":0,"behind":0,"hasConfiguredPushTarget":true}))
        }
        Tracking::Absent => Ok(json!({"hasUpstream":false,"ahead":0,"behind":0})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unborn_head_and_optional_push_metadata_are_read_only() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let repo = Repository::init(temp.path())?;
        assert_eq!(
            status(&repo, None),
            Ok(json!({"hasUpstream":false,"ahead":0,"behind":0}))
        );
        let mut t = json!({"remoteName":"parent/fork","branchName":"feature","remoteUrl":"git@github.com:owner/repo.git","remoteCreated":true});
        let published = json!({"hasUpstream":false,"ahead":0,"behind":0,"upstreamName":"parent/fork/feature","hasConfiguredPushTarget":true});
        assert_eq!(status(&repo, Some(&t)), Ok(published));
        assert!(repo.remotes()?.is_empty());
        for url in [
            "file:///elsewhere",
            "https://github.com.evil/owner/repo.git",
            "https://github.com/owner/../repo.git",
        ] {
            t["remoteUrl"] = url.into();
            assert_eq!(status(&repo, Some(&t)), Err(INVALID));
        }
        t["remoteUrl"] = "https://github.com/owner/repo.git".into();
        t["remoteCreated"] = "yes".into();
        assert_eq!(status(&repo, Some(&t)), Err(INVALID));
        Ok(())
    }
}
