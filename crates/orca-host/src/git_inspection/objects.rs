use super::{Answer, BAD, Fault, INVALID, MAX_BLOB, MAX_ROWS, head_id, oid, path};
use git2::{ErrorCode, ObjectType, Oid, Repository};
use serde_json::{Value, json};
use std::{collections::HashMap, path::Path};

enum Side {
    Missing,
    Unmerged,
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
    blob_id(repo, entry.id())
}

fn blob_id(repo: &Repository, id: Oid) -> Result<Side, Fault> {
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
    let commit = oid(repo, p["commitOid"].as_str().ok_or(INVALID)?)?;
    let parent = p
        .get("parentOid")
        .filter(|v| !v.is_null())
        .map(|v| oid(repo, v.as_str().ok_or(INVALID)?))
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

/// A staged row compares HEAD with stage zero at the new name. An unstaged
/// row falls back to HEAD only when the index has no entry for that path.
pub(super) fn working_diff(
    repo: &Repository,
    p: &Value,
    working_file: impl FnOnce(&str) -> Result<Option<Vec<u8>>, Fault>,
) -> Answer {
    let name = p["filePath"].as_str().ok_or(INVALID)?;
    let file = path(name)?;
    let old = p
        .get("oldPath")
        .map(|v| path(v.as_str().ok_or(INVALID)?))
        .transpose()?
        .unwrap_or(file);
    let staged = p["staged"].as_bool().ok_or(INVALID)?;
    let compare_head = p
        .get("compareAgainstHead")
        .map(|v| v.as_bool().ok_or(INVALID))
        .transpose()?
        .unwrap_or(false);
    let from_head = |path: &Path| match head_id(repo)? {
        Some(head) => blob(repo, head, path),
        None => Ok(Side::Missing),
    };
    let index = repo.index().map_err(|_| BAD)?;
    // A gitlink represents another repository even when the submodule is uninitialized.
    if file
        .ancestors()
        .skip(1)
        .take_while(|p| !p.as_os_str().is_empty())
        .any(|p| index.get_path(p, 0).is_some_and(|e| e.mode == 0o160000))
    {
        return Err(BAD);
    }
    let from_index = || match index.get_path(file, 0) {
        Some(e) if matches!(e.mode, 0o100644 | 0o100755) => blob_id(repo, e.id),
        Some(_) => Err(BAD),
        None if (1..=3).any(|stage| index.get_path(file, stage).is_some()) => Ok(Side::Unmerged),
        None => Ok(Side::Missing),
    };
    if staged {
        return working_result(from_head(old)?, from_index()?);
    }
    let right = match working_file(name)? {
        None => Side::Missing,
        Some(bytes) if bytes.len() > MAX_BLOB => Side::Large,
        Some(bytes)
            if bytes.contains(&0)
                || crate::files::binary_extension(name.rsplit('/').next().unwrap_or(name)) =>
        {
            Side::Binary
        }
        Some(bytes) => String::from_utf8(bytes)
            .map(Side::Text)
            .unwrap_or(Side::Binary),
    };
    let left = if compare_head {
        from_head(file)?
    } else {
        match from_index()? {
            Side::Missing => from_head(file)?,
            side => side,
        }
    };
    working_result(left, right)
}

fn working_result(left: Side, right: Side) -> Answer {
    const LINES: usize = 120_000;
    let line_count = |s: &str| {
        usize::from(!s.is_empty()) + s.bytes().filter(|b| *b == b'\n').take(LINES).count()
    };
    if !left.binary() && !right.binary() {
        let old = line_count(left.content());
        let new = line_count(right.content());
        if old > LINES || new > LINES {
            let chars =
                left.content().encode_utf16().count() + right.content().encode_utf16().count();
            return Ok(json!({
                "kind":"text", "originalContent":"", "modifiedContent":"",
                "originalIsBinary":false, "modifiedIsBinary":false,
                "largeDiffRenderLimit":{
                    "limited": true, "reason": "line-count", "characterCount": chars,
                    "lineCounts": {"original":old, "modified":new},
                    "lineCountsAreMinimum": {"original": old > LINES, "modified": new > LINES},
                    "limits": {"maxLinesPerSide":LINES,"maxCombinedCharacters":6_000_000}
                }
            }));
        }
    }
    diff_result(left, right)
}

pub(super) fn branch_diff(repo: &Repository, p: &Value) -> Answer {
    let pair = &p["compare"];
    let base = oid(repo, pair["mergeBase"].as_str().ok_or(INVALID)?)?;
    let head = oid(repo, pair["headOid"].as_str().ok_or(INVALID)?)?;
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
    diff_result(left, right)
}

fn diff_result(left: Side, right: Side) -> Answer {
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
        oid(repo, s.strip_suffix("+shallow").unwrap_or(s))?;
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
