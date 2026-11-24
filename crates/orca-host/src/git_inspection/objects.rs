use super::{Answer, BAD, Fault, INVALID, MAX_BLOB, MAX_ROWS, head_id, oid, path};
use git2::{ErrorCode, ObjectType, Oid, Repository};
use serde_json::{Value, json};
use std::{collections::HashMap, path::Path};

enum Side {
    Missing,
    Text(String),
    Binary,
    Large,
}
impl Side {
    fn content(&self) -> &str {
        if let Self::Text(s) = self { s } else { "" }
    }
    fn binary(&self) -> bool {
        matches!(self, Self::Large | Self::Binary)
    }
}
fn blob(repo: &Repository, commit: Oid, name: &Path) -> Result<Side, Fault> {
    let tree = repo
        .find_commit(commit)
        .and_then(|c| c.tree())
        .map_err(|_| BAD)?;
    let entry = match tree.get_path(name) {
        Err(e) if e.code() == ErrorCode::NotFound => return Ok(Side::Missing),
        v => v.map_err(|_| BAD)?,
    };
    if !matches!(entry.filemode(), 0o100644 | 0o100755) {
        return Err(BAD);
    }
    let id = entry.id();
    let (size, kind) = repo
        .odb()
        .and_then(|o| o.read_header(id))
        .map_err(|_| BAD)?;
    if kind != ObjectType::Blob {
        return Err(BAD);
    }
    if size > MAX_BLOB {
        return Ok(Side::Large);
    }
    let b = repo.find_blob(id).map_err(|_| BAD)?;
    if b.is_binary() {
        return Ok(Side::Binary);
    }
    Ok(std::str::from_utf8(b.content())
        .map(|s| Side::Text(s.to_owned()))
        .unwrap_or(Side::Binary))
}
pub(super) fn commit_diff(repo: &Repository, p: &Value) -> Answer {
    let commit = oid(p["commitOid"].as_str().ok_or(INVALID)?)?;
    let parent = p
        .get("parentOid")
        .filter(|v| !v.is_null())
        .map(|v| oid(v.as_str().ok_or(INVALID)?))
        .transpose()?;
    if let Some(parent) = parent
        && !repo
            .find_commit(commit)
            .map_err(|_| BAD)?
            .parent_ids()
            .any(|id| id == parent)
    {
        return Err(INVALID);
    }
    file_diff(repo, p, parent, commit)
}

pub(super) fn branch_diff(repo: &Repository, p: &Value) -> Answer {
    let pair = &p["compare"];
    let base = oid(pair["mergeBase"].as_str().ok_or(INVALID)?)?;
    let head = oid(pair["headOid"].as_str().ok_or(INVALID)?)?;
    if base != head && !repo.graph_descendant_of(head, base).map_err(|_| BAD)? {
        return Err(INVALID);
    }
    file_diff(repo, p, Some(base), head)
}

fn file_diff(repo: &Repository, p: &Value, base: Option<Oid>, head: Oid) -> Answer {
    let file = path(p["filePath"].as_str().ok_or(INVALID)?)?;
    let old = p
        .get("oldPath")
        .map(|v| path(v.as_str().ok_or(INVALID)?))
        .transpose()?
        .unwrap_or(file);
    let right = blob(repo, head, file)?;
    let left = match base {
        Some(id) => blob(repo, id, old)?,
        None => Side::Missing,
    };
    let mut result = json!({"kind":if left.binary()||right.binary(){"binary"}else{"text"},"originalContent":left.content(),"modifiedContent":right.content(),"originalIsBinary":left.binary(),"modifiedIsBinary":right.binary()});
    if matches!(left, Side::Large) || matches!(right, Side::Large) {
        result["tooLarge"] = true.into();
    }
    if left.binary() && matches!(right, Side::Missing) {
        result["modifiedDeleted"] = true.into();
    }
    Ok(result)
}
pub(super) fn blame(repo: &Repository, p: &Value) -> Answer {
    let file = path(p["filePath"].as_str().ok_or(INVALID)?)?;
    let Some(head) = head_id(repo)? else {
        return Ok(json!({"kind":"untracked"}));
    };
    let baseline = format!("{head}{}", if repo.is_shallow() { "+shallow" } else { "" });
    if let Some(v) = p.get("knownHeadOid") {
        let s = v.as_str().filter(|s| s.len() <= 80).ok_or(INVALID)?;
        oid(s.strip_suffix("+shallow").unwrap_or(s))?;
        if s == baseline {
            return Ok(json!({"kind":"unchanged"}));
        }
    }
    let content = match blob(repo, head, file) {
        Ok(Side::Text(text)) => text,
        Ok(Side::Missing) => return Ok(json!({"kind":"untracked"})),
        Ok(Side::Large) => return Ok(json!({"kind":"too-large"})),
        _ => return Ok(json!({"kind":"unavailable"})),
    };
    let mut opts = git2::BlameOptions::new();
    opts.newest_commit(head);
    let hunks = repo.blame_file(file, Some(&mut opts)).map_err(|_| BAD)?;
    let mut commits = Vec::new();
    let mut seen = HashMap::new();
    let mut ranges = Vec::new();
    for h in hunks.iter() {
        if ranges.len() >= MAX_ROWS * 3 {
            return Ok(json!({"kind":"too-large"}));
        }
        let id = h.final_commit_id();
        let index = if let Some(index) = seen.get(&id) {
            *index
        } else {
            let c = repo.find_commit(id).map_err(|_| BAD)?;
            let sig = c.author();
            let idx = commits.len();
            commits.push(json!({"oid":id.to_string(),"author":sig.name().unwrap_or(""),"authorEmail":sig.email().unwrap_or(""),"authorTime":sig.when().seconds().saturating_mul(1000),"summary":c.summary().ok().flatten().unwrap_or("")}));
            seen.insert(id, idx);
            idx
        };
        ranges.extend([h.final_start_line(), h.lines_in_hunk(), index]);
    }
    Ok(
        json!({"kind":"ready","headOid":baseline,"headText":content,"commits":commits,"ranges":ranges}),
    )
}
