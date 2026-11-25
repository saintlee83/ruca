mod branch;

use super::{
    Answer, BAD, Fault, INVALID, LARGE, MAX_BLOB, MAX_REFS, compare::resolve_base, current,
    head_id, oid,
};
use git2::{BranchType, ErrorCode, Oid, Repository, Sort};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, VecDeque},
    sync::Mutex,
};

fn explicit_ref(repo: &Repository, s: &str) -> Result<Oid, Fault> {
    if s == "HEAD" {
        return head_id(repo)?.ok_or(BAD);
    }
    if let Ok(id) = oid(repo, s) {
        return Ok(repo.find_commit(id).map_err(|_| BAD)?.id());
    }
    let full = if s.starts_with("refs/") {
        s.to_owned()
    } else {
        format!("refs/heads/{s}")
    };
    if s.is_empty()
        || s.len() > 1024
        || s.starts_with('-')
        || !(full.starts_with("refs/heads/")
            || full.starts_with("refs/remotes/")
            || full.starts_with("refs/tags/"))
        || !git2::Reference::is_valid_name(&full)
    {
        return Err(INVALID);
    }
    Ok(repo
        .find_reference(&full)
        .and_then(|r| r.peel_to_commit())
        .map_err(|_| BAD)?
        .id())
}
pub(super) struct Snapshot {
    token: String,
    selection: [u8; 32],
    tips: BTreeSet<Oid>,
}
pub(super) fn history(
    repo: &Repository,
    p: &Value,
    snapshots: &Mutex<VecDeque<Snapshot>>,
) -> Answer {
    let limit = p
        .get("limit")
        .map(|v| v.as_u64().filter(|n| (1..=200).contains(n)).ok_or(INVALID))
        .transpose()?
        .unwrap_or(50) as usize;
    let skip = p
        .get("skip")
        .map(|v| v.as_u64().filter(|n| *n <= 10_000).ok_or(INVALID))
        .transpose()?
        .unwrap_or(0) as usize;
    let branch_only = p
        .get("branchOnly")
        .map(|v| v.as_bool().ok_or(INVALID))
        .transpose()?
        .unwrap_or(false);
    let base = match p.get("baseRef") {
        None | Some(Value::Null) => None,
        Some(value) => resolve_base(repo, value.as_str().ok_or(INVALID)?.trim())?,
    };
    let refs = if branch_only {
        json!("head")
    } else {
        p.get("refs").cloned().unwrap_or(json!("head"))
    };
    let mut tips = BTreeSet::new();
    let head = head_id(repo)?;
    let current = current(repo)?;
    let range = if branch_only
        && let (Some(head), Some((name, id))) = (head, &base)
        && match &current {
            Some(branch) => !branch::is_current(repo, name, branch)?,
            None => name != &head.to_string(),
        } {
        Some(branch::range(repo, head, name, *id)?)
    } else {
        None
    };
    let selection = libsodium_rs::crypto_hash::sha256::hash(refs.to_string().as_bytes());
    let token;
    let mut stale = false;
    if branch_only {
        tips.extend(head);
        token = String::new();
    } else if let Some(requested) = p.get("historyToken") {
        let requested = requested
            .as_str()
            .filter(|v| v.len() <= 100)
            .ok_or(INVALID)?;
        token = requested.to_owned();
        let cache = snapshots.lock().map_err(|_| BAD)?;
        if let Some(snapshot) = cache
            .iter()
            .find(|s| s.token == requested && s.selection == selection)
        {
            tips = snapshot.tips.clone();
        } else {
            stale = true;
        }
    } else {
        if refs == "head" {
            tips.extend(head);
        } else if refs == "all" {
            for (i, r) in repo.references().map_err(|_| BAD)?.enumerate() {
                if i >= MAX_REFS {
                    return Err(LARGE);
                }
                let r = r.map_err(|_| BAD)?;
                if r.name().is_ok_and(|s| {
                    s.starts_with("refs/heads/")
                        || s.starts_with("refs/tags/")
                        || s.starts_with("refs/remotes/")
                }) && let Ok(c) = r.peel_to_commit()
                {
                    tips.insert(c.id());
                }
            }
            tips.extend(head);
        } else if let Some(refs) = refs.as_array() {
            if refs.is_empty() || refs.len() > 128 {
                return Err(INVALID);
            }
            for name in refs {
                tips.insert(explicit_ref(repo, name.as_str().ok_or(INVALID)?)?);
            }
        } else {
            return Err(INVALID);
        }
        let ids: Vec<_> = tips.iter().map(ToString::to_string).collect();
        let digest =
            libsodium_rs::crypto_hash::sha256::hash(json!([refs, ids]).to_string().as_bytes());
        token = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, digest);
        let mut cache = snapshots.lock().map_err(|_| BAD)?;
        if !cache.iter().any(|s| s.token == token) {
            if cache.len() >= 32 {
                cache.pop_front();
            }
            cache.push_back(Snapshot {
                token: token.clone(),
                selection,
                tips: tips.clone(),
            });
        }
    }
    let mut statistics_budget = 8 * 1024 * 1024;
    let mut items = Vec::new();
    let mut more = false;
    let mut size = 0usize;
    if !stale {
        let mut walk = repo.revwalk().map_err(|_| BAD)?;
        walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)
            .map_err(|_| BAD)?;
        for tip in tips {
            walk.push(tip).map_err(|_| BAD)?;
        }
        if let Some(range) = &range {
            walk.hide(range.base).map_err(|_| BAD)?;
        }
        for item in walk.skip(skip).take(limit + 1) {
            if items.len() == limit {
                more = true;
                break;
            }
            let id = item.map_err(|_| BAD)?;
            if repo
                .odb()
                .and_then(|o| o.read_header(id))
                .map_err(|_| BAD)?
                .0
                > MAX_BLOB
            {
                return Err(LARGE);
            }
            let c = repo.find_commit(id).map_err(|_| BAD)?;
            size += c.message_bytes().len() + c.raw_header_bytes().len();
            if size > MAX_BLOB {
                return Err(LARGE);
            }
            let author = c.author();
            let id = id.to_string();
            let parents: Vec<_> = c.parent_ids().map(|oid| oid.to_string()).collect();
            let mut item = json!({"id":id,"displayId":&id[..7],"parentIds":parents,"subject":c.summary().ok().flatten().unwrap_or(""),"message":String::from_utf8_lossy(c.message_bytes()).trim_end(),"author":author.name().unwrap_or(""),"authorEmail":author.email().unwrap_or(""),"timestamp":author.when().seconds().saturating_mul(1000)});
            if let Some(range) = &range {
                item["pushed"] = json!(
                    range
                        .unpushed
                        .as_ref()
                        .is_some_and(|ids| !ids.contains(&c.id()))
                );
                if let Some(stats) = branch::statistics(repo, &c, &mut statistics_budget)? {
                    item["statistics"] = stats;
                }
            }
            items.push(item);
        }
    }
    let mut result = json!({"items":items,"refs":refs,"hasIncomingChanges":false,"hasOutgoingChanges":false,"hasMore":more,"limit":limit,"skip":skip});
    if let Some(names) = refs.as_array() {
        let mut ids = BTreeSet::new();
        for n in names {
            let n = n.as_str().ok_or(INVALID)?;
            ids.insert(
                if n == "HEAD" || n.starts_with("refs/") || oid(repo, n).is_ok() {
                    n.to_owned()
                } else {
                    format!("refs/heads/{n}")
                },
            );
        }
        result["resolvedRefs"] = json!(ids);
    }
    if stale {
        result["historyChanged"] = true.into();
    }
    if !branch_only {
        result["historyToken"] = token.into();
    }
    if let Some(range) = range {
        result["branch"] = range.summary;
    }
    if let Some(id) = head {
        let name = current
            .as_ref()
            .map(|s| format!("refs/heads/{s}"))
            .unwrap_or_else(|| id.to_string());
        result["currentRef"] = branch::describe(&name, id);
        if current.is_none() {
            result["currentRef"]["name"] = json!(&id.to_string()[..7]);
        }
        if let Some(branch) = current.as_deref()
            && let Ok(tracking) = repo
                .find_branch(branch, BranchType::Local)
                .and_then(|b| b.upstream())
        {
            let tip = tracking.get().peel_to_commit().map_err(|_| BAD)?.id();
            result["remoteRef"] = branch::describe(tracking.get().name().map_err(|_| BAD)?, tip);
            if tip != id {
                match repo.merge_base(id, tip) {
                    Ok(common) => {
                        result["mergeBase"] = common.to_string().into();
                        result["hasIncomingChanges"] = (common != tip).into();
                        result["hasOutgoingChanges"] = (common != id).into();
                    }
                    Err(e) if e.code() == ErrorCode::NotFound => (),
                    Err(_) => return Err(BAD),
                }
            }
        }
    }
    if let Some((name, id)) = base
        && result["currentRef"]["id"] != name
        && result["remoteRef"]["id"] != name
    {
        result["baseRef"] = branch::describe(&name, id);
    }
    Ok(result)
}

pub(super) fn refs(repo: &Repository, p: &Value) -> Answer {
    let query = p
        .get("query")
        .map(|v| {
            v.as_str()
                .filter(|s| s.encode_utf16().count() <= 1000)
                .ok_or(INVALID)
        })
        .transpose()?
        .unwrap_or("")
        .to_lowercase();
    let mut rows = Vec::new();
    for (i, reference) in repo.references().map_err(|_| BAD)?.enumerate() {
        if i >= MAX_REFS {
            return Err(LARGE);
        }
        let reference = reference.map_err(|_| BAD)?;
        let id = reference.name().map_err(|_| BAD)?;
        if reference.symbolic_target_bytes().is_some() || !id.to_lowercase().contains(&query) {
            continue;
        }
        let Some((name, category)) = [
            ("refs/heads/", "branches"),
            ("refs/remotes/", "remote branches"),
            ("refs/tags/", "tags"),
        ]
        .iter()
        .find_map(|(prefix, group)| id.strip_prefix(prefix).map(|name| (name, group))) else {
            continue;
        };
        if let Ok(commit) = reference.peel_to_commit() {
            rows.push((id.to_owned(), json!({"id":id, "name":name, "category":category, "revision":commit.id().to_string()})));
        }
    }
    rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(Value::Array(rows.into_iter().map(|(_, row)| row).collect()))
}
